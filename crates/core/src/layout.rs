use std::collections::VecDeque;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::fmt;

/// A node's top-left corner in graph space (unzoomed, unpanned).
pub type Pos = (f32, f32);

/// Node size and gaps used by [`layout`], in graph units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spacing {
    pub node_width: f32,
    pub node_height: f32,
    /// Between neighbours in a layer, and between rows of the unlinked grid.
    pub gap_x: f32,
    /// Between layers.
    pub gap_y: f32,
}

impl Default for Spacing {
    fn default() -> Self {
        Self {
            node_width: 140.,
            node_height: 36.,
            gap_x: 30.,
            gap_y: 70.,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    /// An edge names a node index that is `>= node_count`.
    EdgeOutOfRange { from: usize, to: usize },
    /// The links contain a cycle, so there is no layering.
    Cycle,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EdgeOutOfRange { from, to } => {
                write!(
                    f,
                    "link {from} -> {to} refers to a node that does not exist"
                )
            }
            Self::Cycle => write!(f, "the requires-links contain a cycle"),
        }
    }
}

impl std::error::Error for LayoutError {}

const SWEEPS: usize = 8;
/// Columns of the grid of unlinked nodes when it sits beside the tree.
const GRID_COLUMNS: usize = 2;
/// Up to this many unlinked nodes sit beside the tree in a narrow grid; more
/// go in a wide grid below it, or the map would be hundreds of rows tall.
const BESIDE_LIMIT: usize = 20;
/// A layer (or the grid below the tree) never wraps narrower than this many
/// nodes, so small maps keep their layers on one row.
const MIN_ROW_WIDTH: usize = 20;

/// How many nodes a row holds before it wraps: wide enough that all
/// `node_count` nodes make a picture about twice as wide as it is tall, and
/// at least `MIN_ROW_WIDTH`.
fn row_width(node_count: usize, spacing: &Spacing) -> usize {
    let step_x = (spacing.node_width + spacing.gap_x).max(f32::EPSILON);
    let step_y = spacing.node_height + spacing.gap_x;
    let wide = (node_count as f32 * step_y / step_x * 2.).sqrt().ceil() as usize;
    wide.max(MIN_ROW_WIDTH)
}

/// Lays out `node_count` nodes. `edges` are `(prerequisite, dependent)` pairs
/// of node indices; duplicates are allowed. Returns one position per node, in
/// index order. Deterministic: the same input always gives the same output.
///
/// A layer with more nodes than `row_width` wraps into several rows (close
/// together; the next layer starts below the last of them). Up to
/// `BESIDE_LIMIT` unlinked nodes sit right of the tree in two columns; more
/// make a grid below it, as wide as a row.
pub fn layout(
    node_count: usize,
    edges: &[(usize, usize)],
    spacing: &Spacing,
) -> Result<Vec<Pos>, LayoutError> {
    let Layers { layers, unlinked } = layered(node_count, edges)?;

    let step_x = spacing.node_width + spacing.gap_x;
    let wrap = row_width(node_count, spacing);
    let widest = layers.iter().map(Vec::len).max().unwrap_or(0).min(wrap);
    let mut positions = vec![(0., 0.); node_count];
    // Every layer below the last one has a node (a node on layer d has a
    // prerequisite on layer d - 1), so no layer is empty.
    let mut y = 0.;
    for layer in &layers {
        let rows = layer.len().div_ceil(wrap);
        for (r, row) in layer.chunks(wrap).enumerate() {
            let indent = (widest - row.len()) as f32 * step_x / 2.;
            for (k, &n) in row.iter().enumerate() {
                positions[n] = (indent + k as f32 * step_x, y);
            }
            // Rows of one wrapped layer sit closer than two layers do.
            let gap = if r + 1 == rows {
                spacing.gap_y
            } else {
                spacing.gap_x
            };
            y += spacing.node_height + gap;
        }
    }
    // `y` is now the top of the row that would come next: below the tree.
    let beside = if widest == 0 {
        0.
    } else {
        widest as f32 * step_x + 2. * spacing.gap_x
    };
    place_unlinked(&mut positions, &unlinked, beside, y, wrap, spacing);
    Ok(positions)
}

/// The nodes of a map sorted into layers, for the arrangements to place.
struct Layers {
    /// Layer = the length of the node's longest prerequisite chain; each
    /// layer is ordered to keep links short. No layer is empty.
    layers: Vec<Vec<usize>>,
    /// Nodes with no links at all, in index order.
    unlinked: Vec<usize>,
}

/// Checks the links, finds the layers and orders each one.
fn layered(node_count: usize, edges: &[(usize, usize)]) -> Result<Layers, LayoutError> {
    let mut prereqs = vec![Vec::new(); node_count];
    let mut dependents = vec![Vec::new(); node_count];
    for &(from, to) in edges {
        if from >= node_count || to >= node_count {
            return Err(LayoutError::EdgeOutOfRange { from, to });
        }
        prereqs[to].push(from);
        dependents[from].push(to);
    }

    let depth = longest_chain_depths(&prereqs, &dependents)?;

    let mut layers: Vec<Vec<usize>> = Vec::new();
    let mut unlinked = Vec::new();
    for (i, &d) in depth.iter().enumerate() {
        if prereqs[i].is_empty() && dependents[i].is_empty() {
            unlinked.push(i);
            continue;
        }
        if layers.len() <= d {
            layers.resize(d + 1, Vec::new());
        }
        layers[d].push(i);
    }

    order_layers(&mut layers, &prereqs, &dependents);
    Ok(Layers { layers, unlinked })
}

/// Puts the unlinked nodes in a grid: up to `BESIDE_LIMIT` in two columns
/// starting at `beside_x` (top at 0), more in a grid `wrap` wide with its top
/// at `below_y`.
fn place_unlinked(
    positions: &mut [Pos],
    unlinked: &[usize],
    beside_x: f32,
    below_y: f32,
    wrap: usize,
    spacing: &Spacing,
) {
    let step_x = spacing.node_width + spacing.gap_x;
    let (columns, grid_x, grid_y) = if unlinked.len() <= BESIDE_LIMIT {
        (GRID_COLUMNS, beside_x, 0.)
    } else {
        (wrap, 0., below_y)
    };
    for (k, &n) in unlinked.iter().enumerate() {
        positions[n] = (
            grid_x + (k % columns) as f32 * step_x,
            grid_y + (k / columns) as f32 * (spacing.node_height + spacing.gap_x),
        );
    }
}

/// The ways Auto-layout can arrange a map. All of them fail on a cycle. All
/// but `Outline` put every prerequisite before its dependents (above, below,
/// left of, inside or earlier in reading order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrangement {
    /// Prerequisites on top, layer by layer: [`layout`].
    TopDown,
    /// [`Arrangement::TopDown`] upside down: the tree grows upwards.
    BottomUp,
    /// Prerequisites on the left; layers are columns.
    LeftToRight,
    /// A tidy tree: each concept hangs under its deepest prerequisite (the
    /// first one if several are as deep), siblings side by side, a parent
    /// centred over its children and subtrees packed close together. Many
    /// roots wrap into bands, one below the other, like a wide layer.
    Tree,
    /// A list, one concept per row, each indented under its parent as in
    /// [`Arrangement::Tree`], in columns if it is long. Unlinked concepts
    /// come last. Only a concept's parent is sure to come before it.
    Outline,
    /// Layers are rings around the first layer, which is in the middle; a
    /// wide layer fills several rings, so the picture stays small. The rings
    /// are flattened to the shape of a concept (wide and short), so the
    /// picture is a wide oval and the concepts sit closer than on circles.
    Radial,
    /// Like [`Arrangement::Radial`] but every layer is exactly one ring,
    /// however wide, and the rings are circles: easy to read, and very large
    /// for a wide layer.
    RadialSpread,
    /// One lane (column) per group of concepts, the layers of
    /// [`Arrangement::TopDown`] inside each lane, so concepts of a kind sit
    /// together. The groups come from [`arrange_grouped`]; the app uses the
    /// color labels, the skill-tree states or the schedule. With no groups
    /// there is one lane.
    ByGroup,
    /// Each connected group of concepts (linked by prerequisites or related
    /// links, directly or through others) is laid out as in
    /// [`Arrangement::TopDown`] (only prerequisites make layers) and the
    /// groups are packed side by side, the biggest first, with a wider gap
    /// between groups than inside one. Concepts with no link go last.
    Clusters,
    /// All concepts in reading order (prerequisites first) along a spiral
    /// that starts in the middle: compact, with no gaps for layers.
    Spiral,
    /// All concepts in reading order (prerequisites first) in a block about
    /// twice as wide as tall, with no gaps for layers.
    Grid,
}

impl Arrangement {
    /// Every arrangement, in the order a menu lists them.
    pub const ALL: [Arrangement; 11] = [
        Arrangement::TopDown,
        Arrangement::BottomUp,
        Arrangement::LeftToRight,
        Arrangement::Tree,
        Arrangement::Outline,
        Arrangement::Radial,
        Arrangement::RadialSpread,
        Arrangement::ByGroup,
        Arrangement::Clusters,
        Arrangement::Spiral,
        Arrangement::Grid,
    ];
}

/// Like [`layout`], for any [`Arrangement`]. For `BottomUp` the whole picture
/// is mirrored, so unlinked concepts end up at the bottom or the top where
/// `TopDown` has them at the top or the bottom; for `LeftToRight` it is
/// turned, so the unlinked ones sit below the tree.
pub fn arrange(
    arrangement: Arrangement,
    node_count: usize,
    edges: &[(usize, usize)],
    spacing: &Spacing,
) -> Result<Vec<Pos>, LayoutError> {
    arrange_grouped(arrangement, node_count, edges, &[], &[], spacing)
}

/// Like [`arrange`], with the related links (pairs of node indices, either
/// way round) and a group number for each node (`groups[i]` for node `i`; a
/// missing entry is group 0). Only `Clusters` looks at the related links: they
/// join concepts into one group. Only `ByGroup` looks at the group numbers: it
/// makes a lane for each number that is used, in increasing order.
pub fn arrange_grouped(
    arrangement: Arrangement,
    node_count: usize,
    edges: &[(usize, usize)],
    related: &[(usize, usize)],
    groups: &[usize],
    spacing: &Spacing,
) -> Result<Vec<Pos>, LayoutError> {
    match arrangement {
        Arrangement::TopDown => layout(node_count, edges, spacing),
        Arrangement::BottomUp => {
            let mut positions = layout(node_count, edges, spacing)?;
            let bottom = positions.iter().map(|p| p.1).fold(0., f32::max);
            for p in &mut positions {
                p.1 = bottom - p.1;
            }
            Ok(positions)
        }
        Arrangement::LeftToRight => {
            // Lay out the turned nodes (wide becomes tall) top-down, then swap
            // the axes. Layers keep `gap_y` between them, rows `gap_x`.
            let turned = Spacing {
                node_width: spacing.node_height,
                node_height: spacing.node_width,
                ..*spacing
            };
            let positions = layout(node_count, edges, &turned)?;
            Ok(positions.into_iter().map(|(x, y)| (y, x)).collect())
        }
        Arrangement::Tree => tree(node_count, edges, spacing),
        Arrangement::Outline => outline(node_count, edges, spacing),
        Arrangement::Radial => radial(node_count, edges, spacing, false),
        Arrangement::RadialSpread => radial(node_count, edges, spacing, true),
        Arrangement::ByGroup => lanes(node_count, edges, groups, spacing),
        Arrangement::Clusters => clusters(node_count, edges, related, spacing),
        Arrangement::Spiral => spiral(node_count, edges, spacing),
        Arrangement::Grid => grid(node_count, edges, spacing),
    }
}

/// How many nodes fit on a ring of this radius with their centres at least
/// `step` apart; at the very middle, one.
fn ring_capacity(radius: f32, step: f32) -> usize {
    if radius * 2. < step {
        1
    } else {
        // The margin keeps a ring that fits exactly (six at one step) from
        // being rounded down.
        (PI / (step / (2. * radius)).asin() + 1e-3) as usize
    }
}

/// The radius at which `n` nodes a `step` apart fill one ring.
fn ring_radius(n: usize, step: f32) -> f32 {
    if n < 2 {
        0.
    } else {
        step / (2. * (PI / n as f32).sin())
    }
}

/// How much shorter than wide the rings of a compact radial layout are. The
/// rings are circles of the usual size drawn this many times as tall (1 for a
/// circle). Seen so, a concept is a rectangle that fits inside a circle of one
/// step, so nodes a step apart do not overlap, and the vertical step is no
/// shorter than a box and its gap. (With a gap of a few units or less the
/// rectangle is too wide for that, and the rings stay circles, as they were.)
fn ring_squash(spacing: &Spacing) -> f32 {
    let step = spacing.node_width + spacing.gap_x;
    let share = spacing.node_width / step;
    let floor = if share < 1. {
        spacing.node_height / (1. - share * share).sqrt()
    } else {
        f32::INFINITY
    };
    ((spacing.node_height + spacing.gap_x).max(floor) / step).min(1.)
}

/// Rings: each layer starts on a ring one step outside the last and takes as
/// many nodes as fit a step apart; the rest go on rings a step further out. The
/// first layer starts in the middle with one node. The rings are circles with
/// `spread`, which makes a layer one ring, as big as it needs to be; without
/// it they are flattened by [`ring_squash`]. Unlinked nodes are placed as in
/// [`layout`].
fn radial(
    node_count: usize,
    edges: &[(usize, usize)],
    spacing: &Spacing,
    spread: bool,
) -> Result<Vec<Pos>, LayoutError> {
    let Layers { layers, unlinked } = layered(node_count, edges)?;
    // Centres of two nodes are at least this far apart, which keeps two
    // boxes of the default size from touching whatever the direction.
    let step = spacing.node_width + spacing.gap_x;
    let squash = if spread { 1. } else { ring_squash(spacing) };
    let mut positions = vec![(0., 0.); node_count];
    // Radius of the outermost ring so far.
    let mut outer = 0.;
    for (d, layer) in layers.iter().enumerate() {
        let mut radius = if d == 0 { 0. } else { outer + step };
        if spread {
            radius = radius.max(ring_radius(layer.len(), step));
        }
        let mut rest = layer.as_slice();
        // A layer too wide for one ring fills several, a step apart: a ring
        // as long as the layer would make the map huge.
        while !rest.is_empty() {
            let room = if spread {
                rest.len()
            } else {
                ring_capacity(radius, step).min(rest.len())
            };
            let (ring, after) = rest.split_at(room);
            for (k, &node) in ring.iter().enumerate() {
                // From straight below the middle, so a chain runs downwards
                // as it does in `TopDown`.
                let angle = TAU * k as f32 / ring.len() as f32 + FRAC_PI_2;
                positions[node] = (
                    radius * angle.cos() - spacing.node_width / 2.,
                    radius * angle.sin() * squash - spacing.node_height / 2.,
                );
            }
            outer = radius;
            radius += step;
            rest = after;
        }
    }
    // Move the tree so its top-left is at the origin.
    let linked = || layers.iter().flatten().copied();
    let min_x = linked().map(|n| positions[n].0).fold(f32::MAX, f32::min);
    let min_y = linked().map(|n| positions[n].1).fold(f32::MAX, f32::min);
    for n in linked() {
        positions[n].0 -= min_x;
        positions[n].1 -= min_y;
    }
    let (right, bottom) = linked().fold((0., 0.), |(x, y), n| {
        (
            f32::max(x, positions[n].0 + spacing.node_width),
            f32::max(y, positions[n].1 + spacing.node_height),
        )
    });
    let beside = if layers.is_empty() {
        0.
    } else {
        right + 2. * spacing.gap_x
    };
    let wrap = row_width(node_count, spacing);
    place_unlinked(
        &mut positions,
        &unlinked,
        beside,
        bottom + spacing.gap_y,
        wrap,
        spacing,
    );
    Ok(positions)
}

/// Puts the subtrees of `kids` side by side, each as close to the one before
/// as their outlines allow, and returns their x positions (the first at 0)
/// and the outline of them all together. An outline has one `(left, right)`
/// extent per layer, starting at the layer of the kids; a layer with no node
/// has `(INFINITY, NEG_INFINITY)`. The kids' own outlines (`contours`) are
/// used up.
fn place_subtrees(
    kids: &[usize],
    contours: &mut [Vec<(f32, f32)>],
    step: f32,
) -> (Vec<f32>, Vec<(f32, f32)>) {
    let mut xs: Vec<f32> = Vec::with_capacity(kids.len());
    let mut merged: Vec<(f32, f32)> = Vec::new();
    for &kid in kids {
        let contour = std::mem::take(&mut contours[kid]);
        // Never left of the sibling before, and a step right of everything
        // already placed on any layer both reach.
        let mut x = xs.last().copied().unwrap_or(0.);
        for (&(left, _), &(_, right)) in contour.iter().zip(&merged) {
            x = x.max(right + step - left);
        }
        if merged.len() < contour.len() {
            merged.resize(contour.len(), (f32::INFINITY, f32::NEG_INFINITY));
        }
        for (m, &(left, right)) in merged.iter_mut().zip(&contour) {
            m.0 = m.0.min(x + left);
            m.1 = m.1.max(x + right);
        }
        xs.push(x);
    }
    (xs, merged)
}

/// Each node's layer, from `Layers::layers`; 0 for an unlinked node.
fn layer_of(layers: &[Vec<usize>], node_count: usize) -> Vec<usize> {
    let mut depth = vec![0; node_count];
    for (d, layer) in layers.iter().enumerate() {
        for &n in layer {
            depth[n] = d;
        }
    }
    depth
}

/// The children of each node in the tree arrangements, in index order. A
/// node's parent is its deepest prerequisite (the first if several are as
/// deep), which is always on the layer just above, so a link from a parent
/// never skips a layer.
fn tree_children(node_count: usize, edges: &[(usize, usize)], depth: &[usize]) -> Vec<Vec<usize>> {
    let mut parent: Vec<Option<usize>> = vec![None; node_count];
    for &(a, b) in edges {
        let better = match parent[b] {
            None => true,
            Some(p) => depth[a] > depth[p] || (depth[a] == depth[p] && a < p),
        };
        if better {
            parent[b] = Some(a);
        }
    }
    let mut children = vec![Vec::new(); node_count];
    for (n, p) in parent.iter().enumerate() {
        if let Some(p) = p {
            children[*p].push(n);
        }
    }
    children
}

/// A tidy tree (see [`Arrangement::Tree`]). Nodes are handled deepest layer
/// first, with loops instead of recursion, so a long chain can't overflow
/// the stack; the cost is the number of nodes times the depth of the tree.
/// A node's layer is the same as in [`layout`], so prerequisites are always
/// above their dependents. The roots' trees go side by side in bands about as
/// wide as a wrapped layer of [`layout`]. Unlinked nodes are placed as in
/// [`layout`].
fn tree(
    node_count: usize,
    edges: &[(usize, usize)],
    spacing: &Spacing,
) -> Result<Vec<Pos>, LayoutError> {
    let Layers { layers, unlinked } = layered(node_count, edges)?;
    let depth = layer_of(&layers, node_count);
    let children = tree_children(node_count, edges, &depth);
    let mut roots = layers.first().cloned().unwrap_or_default();
    roots.sort_unstable();
    // Deepest first, so every node comes after all its children.
    let order: Vec<usize> = layers.iter().rev().flatten().copied().collect();

    let step = spacing.node_width + spacing.gap_x;
    let mut contours: Vec<Vec<(f32, f32)>> = vec![Vec::new(); node_count];
    // Where a node sits across from its parent.
    let mut across = vec![0f32; node_count];
    for &n in &order {
        let (xs, merged) = place_subtrees(&children[n], &mut contours, step);
        let mut contour = vec![(0., 0.)];
        if let (Some(&first), Some(&last)) = (xs.first(), xs.last()) {
            let centre = (first + last) / 2.;
            for (&child, &x) in children[n].iter().zip(&xs) {
                across[child] = x - centre;
            }
            contour.extend(merged.iter().map(|&(l, r)| (l - centre, r - centre)));
        }
        contours[n] = contour;
    }
    // The whole trees of the roots go in bands, each about as wide as a
    // wrapped layer of `layout`, one band below the other; a map with many
    // roots would otherwise be one very long row. A band is cut by the sum of
    // the trees' widths, which is at least as wide as they end up packed.
    let band_width = row_width(node_count, spacing) as f32 * step;
    let mut x = vec![0f32; node_count];
    // The layer a node's band starts at.
    let mut band_top = vec![0usize; node_count];
    let mut top = 0;
    let mut first = 0;
    while first < roots.len() {
        let mut end = first;
        let mut width = 0.;
        while end < roots.len() {
            let w = contour_width(&contours[roots[end]]) + step;
            if end > first && width + w > band_width {
                break;
            }
            width += w;
            end += 1;
        }
        let band = &roots[first..end];
        let height = band.iter().map(|&r| contours[r].len()).max().unwrap_or(0);
        let (xs, merged) = place_subtrees(band, &mut contours, step);
        let left = merged.iter().map(|m| m.0).fold(f32::MAX, f32::min);
        for (&root, &root_x) in band.iter().zip(&xs) {
            x[root] = root_x - left;
            band_top[root] = top;
        }
        top += height;
        first = end;
    }
    for &n in order.iter().rev() {
        for &child in &children[n] {
            x[child] = x[n] + across[child];
            band_top[child] = band_top[n];
        }
    }

    let min_x = order.iter().map(|&n| x[n]).fold(f32::MAX, f32::min);
    let step_y = spacing.node_height + spacing.gap_y;
    let mut positions = vec![(0., 0.); node_count];
    for &n in &order {
        positions[n] = (x[n] - min_x, (band_top[n] + depth[n]) as f32 * step_y);
    }
    let right = order
        .iter()
        .map(|&n| positions[n].0 + spacing.node_width)
        .fold(0., f32::max);
    let beside = if layers.is_empty() {
        0.
    } else {
        right + 2. * spacing.gap_x
    };
    let below = top as f32 * step_y;
    let wrap = row_width(node_count, spacing);
    place_unlinked(&mut positions, &unlinked, beside, below, wrap, spacing);
    Ok(positions)
}

/// How far apart the outermost nodes of a subtree are across (0 for one node).
fn contour_width(contour: &[(f32, f32)]) -> f32 {
    let left = contour.iter().map(|c| c.0).fold(f32::MAX, f32::min);
    let right = contour.iter().map(|c| c.1).fold(f32::MIN, f32::max);
    right - left
}

/// The root of `n`'s set in `parent`, a union-find forest; shortens the paths
/// it walks.
fn find_root(parent: &mut [usize], mut n: usize) -> usize {
    while parent[n] != n {
        parent[n] = parent[parent[n]];
        n = parent[n];
    }
    n
}

/// Connected groups (see [`Arrangement::Clusters`]). A related link joins
/// two nodes into one group but is no layer's business: each group is laid out
/// by [`layout`] on its own with its prerequisite links, so prerequisites are
/// above their dependents (a node with only related links sits in the group's
/// grid of unlinked nodes), and the groups are packed in rows (shelves) as
/// wide as a wrapped layer, the biggest first (the first in map order on a
/// tie). Nodes with no link at all are placed as in [`layout`].
fn clusters(
    node_count: usize,
    edges: &[(usize, usize)],
    related: &[(usize, usize)],
    spacing: &Spacing,
) -> Result<Vec<Pos>, LayoutError> {
    // Checks the prerequisite links, and then the related ones.
    layered(node_count, edges)?;
    if let Some(&(from, to)) = related.iter().find(|&&(a, b)| a.max(b) >= node_count) {
        return Err(LayoutError::EdgeOutOfRange { from, to });
    }
    let mut parent: Vec<usize> = (0..node_count).collect();
    let mut linked = vec![false; node_count];
    for &(a, b) in edges.iter().chain(related) {
        linked[a] = true;
        linked[b] = true;
        let (ra, rb) = (find_root(&mut parent, a), find_root(&mut parent, b));
        // The smaller index becomes the root, so a group is named by its
        // first node.
        parent[ra.max(rb)] = ra.min(rb);
    }
    let unlinked: Vec<usize> = (0..node_count).filter(|&n| !linked[n]).collect();
    let mut by_root: Vec<Vec<usize>> = vec![Vec::new(); node_count];
    for n in (0..node_count).filter(|&n| linked[n]) {
        let root = find_root(&mut parent, n);
        by_root[root].push(n);
    }
    let mut groups: Vec<Vec<usize>> = by_root.into_iter().filter(|g| !g.is_empty()).collect();
    // A stable sort keeps map order among groups of one size.
    groups.sort_by_key(|g| std::cmp::Reverse(g.len()));

    // Which group a node is in and where in it, then each group's own links.
    let mut slot = vec![(0, 0); node_count];
    for (g, members) in groups.iter().enumerate() {
        for (k, &n) in members.iter().enumerate() {
            slot[n] = (g, k);
        }
    }
    let mut group_edges: Vec<Vec<(usize, usize)>> = vec![Vec::new(); groups.len()];
    for &(a, b) in edges {
        group_edges[slot[a].0].push((slot[a].1, slot[b].1));
    }

    let step_x = spacing.node_width + spacing.gap_x;
    let wrap = row_width(node_count, spacing);
    let limit = wrap as f32 * step_x;
    let gap = 2. * spacing.gap_x;
    let mut positions = vec![(0., 0.); node_count];
    let (mut x, mut y, mut row_height, mut right) = (0f32, 0f32, 0f32, 0f32);
    for (members, links) in groups.iter().zip(&group_edges) {
        let local = layout(members.len(), links, spacing)?;
        let width = local.iter().map(|p| p.0).fold(0., f32::max) + spacing.node_width;
        let height = local.iter().map(|p| p.1).fold(0., f32::max) + spacing.node_height;
        if x > 0. && x + width > limit {
            y += row_height + gap;
            x = 0.;
            row_height = 0.;
        }
        for (&n, &(px, py)) in members.iter().zip(&local) {
            positions[n] = (x + px, y + py);
        }
        right = right.max(x + width);
        x += width + gap;
        row_height = row_height.max(height);
    }
    let (beside, below) = if groups.is_empty() {
        (0., 0.)
    } else {
        (right + 2. * spacing.gap_x, y + row_height + gap)
    };
    place_unlinked(&mut positions, &unlinked, beside, below, wrap, spacing);
    Ok(positions)
}

/// A column of a long outline holds at least this many rows.
const MIN_COLUMN_ROWS: usize = 25;

/// An outline (see [`Arrangement::Outline`]): the nodes in depth-first order
/// of the tree of [`tree_children`], one per row, each indented by its layer.
/// Rows past what fits in about a screen-shaped picture (twice as wide as
/// tall, at least `MIN_COLUMN_ROWS` rows) continue in the next column.
fn outline(
    node_count: usize,
    edges: &[(usize, usize)],
    spacing: &Spacing,
) -> Result<Vec<Pos>, LayoutError> {
    let Layers { layers, unlinked } = layered(node_count, edges)?;
    let depth = layer_of(&layers, node_count);
    let children = tree_children(node_count, edges, &depth);
    let mut roots = layers.first().cloned().unwrap_or_default();
    roots.sort_unstable();
    roots.extend(unlinked);

    // Depth first, children in index order: stack the roots and children
    // backwards so the first comes off first.
    let mut order = Vec::with_capacity(node_count);
    let mut stack: Vec<usize> = roots.into_iter().rev().collect();
    while let Some(n) = stack.pop() {
        order.push(n);
        stack.extend(children[n].iter().rev());
    }

    let indent = spacing.node_width / 4.;
    let row_step = spacing.node_height + spacing.gap_x / 2.;
    let deepest = depth.iter().copied().max().unwrap_or(0);
    let column_width =
        (deepest as f32 * indent + spacing.node_width + 2. * spacing.gap_x).max(f32::EPSILON);
    let columns = ((2. * node_count as f32 * row_step / column_width)
        .sqrt()
        .ceil() as usize)
        .max(1);
    let rows = node_count.div_ceil(columns).max(MIN_COLUMN_ROWS);
    let mut positions = vec![(0., 0.); node_count];
    for (k, &n) in order.iter().enumerate() {
        positions[n] = (
            (k / rows) as f32 * column_width + depth[n] as f32 * indent,
            (k % rows) as f32 * row_step,
        );
    }
    Ok(positions)
}

/// One group's nodes in the lanes arrangement.
struct Lane {
    /// The lane's nodes on each layer (some layers may be empty here).
    layers: Vec<Vec<usize>>,
    /// The lane's nodes with no links.
    unlinked: Vec<usize>,
    /// How many nodes a row of a layer holds before it wraps.
    wrap: usize,
    /// How many columns of nodes the lane is wide.
    columns: usize,
    /// How many columns the grid of unlinked nodes has.
    unlinked_columns: usize,
}

/// Lanes (see [`Arrangement::ByGroup`]). Layers are shared by all lanes, so a
/// prerequisite is above its dependents even when they are in other lanes: a
/// layer is as many rows high as its widest lane needs, and each lane wraps
/// a wide layer as [`layout`] does. A lane's unlinked nodes are a grid under
/// all the layers.
fn lanes(
    node_count: usize,
    edges: &[(usize, usize)],
    groups: &[usize],
    spacing: &Spacing,
) -> Result<Vec<Pos>, LayoutError> {
    let Layers { layers, unlinked } = layered(node_count, edges)?;
    let group = |n: usize| groups.get(n).copied().unwrap_or(0);
    let mut keys: Vec<usize> = (0..node_count).map(group).collect();
    keys.sort_unstable();
    keys.dedup();
    let lane_of = |n: usize| keys.binary_search(&group(n)).unwrap_or(0);

    let mut all: Vec<Lane> = keys
        .iter()
        .map(|_| Lane {
            layers: vec![Vec::new(); layers.len()],
            unlinked: Vec::new(),
            wrap: 1,
            columns: 0,
            unlinked_columns: 0,
        })
        .collect();
    for (d, layer) in layers.iter().enumerate() {
        for &n in layer {
            all[lane_of(n)].layers[d].push(n);
        }
    }
    for &n in &unlinked {
        all[lane_of(n)].unlinked.push(n);
    }
    for lane in &mut all {
        let count = lane.layers.iter().map(Vec::len).sum::<usize>() + lane.unlinked.len();
        lane.wrap = row_width(count, spacing);
        let widest = lane
            .layers
            .iter()
            .map(|l| l.len().min(lane.wrap))
            .max()
            .unwrap_or(0);
        lane.unlinked_columns = lane.unlinked.len().min(widest.max(GRID_COLUMNS));
        lane.columns = widest.max(lane.unlinked_columns);
    }

    let step_x = spacing.node_width + spacing.gap_x;
    // Rows of one wrapped layer sit closer than two layers do, as in `layout`.
    let row_step = spacing.node_height + spacing.gap_x;
    let mut layer_top = Vec::with_capacity(layers.len());
    let mut y = 0.;
    for d in 0..layers.len() {
        layer_top.push(y);
        let rows = all
            .iter()
            .map(|lane| lane.layers[d].len().div_ceil(lane.wrap))
            .max()
            .unwrap_or(1)
            .max(1);
        y += (rows - 1) as f32 * row_step + spacing.node_height + spacing.gap_y;
    }

    let mut positions = vec![(0., 0.); node_count];
    let mut left = 0.;
    for lane in &all {
        for (top, layer) in layer_top.iter().zip(&lane.layers) {
            for (r, row) in layer.chunks(lane.wrap).enumerate() {
                let indent = (lane.columns - row.len()) as f32 * step_x / 2.;
                for (k, &n) in row.iter().enumerate() {
                    positions[n] = (left + indent + k as f32 * step_x, top + r as f32 * row_step);
                }
            }
        }
        for (k, &n) in lane.unlinked.iter().enumerate() {
            positions[n] = (
                left + (k % lane.unlinked_columns) as f32 * step_x,
                y + (k / lane.unlinked_columns) as f32 * row_step,
            );
        }
        left += lane.columns as f32 * step_x + 2. * spacing.gap_x;
    }
    Ok(positions)
}

/// How far apart the turns of the spiral are, in steps (centre distances at
/// which two boxes never touch). Tried for 2 to 400, 1,000 and 3,000 nodes.
const SPIRAL_TURN: f32 = 1.25;

/// Reading order (as in [`grid`]) along an Archimedean spiral: the first node
/// in the middle, each next one the first point of the spiral at least a step
/// away from the one before.
fn spiral(
    node_count: usize,
    edges: &[(usize, usize)],
    spacing: &Spacing,
) -> Result<Vec<Pos>, LayoutError> {
    let Layers { layers, unlinked } = layered(node_count, edges)?;
    let step = spacing.node_width + spacing.gap_x;
    let growth = SPIRAL_TURN * step / TAU;
    // The point of the spiral at angle `theta`: the radius grows with it.
    let point = |theta: f32| (growth * theta * theta.cos(), growth * theta * theta.sin());
    let mut positions = vec![(0., 0.); node_count];
    let mut theta = 0f32;
    for (k, n) in layers.into_iter().flatten().chain(unlinked).enumerate() {
        if k > 0 {
            // About a step along the curve; a little more until the straight
            // distance is a step too.
            let here = point(theta);
            let mut turn = step / (growth * theta).max(step);
            while turn < TAU {
                let there = point(theta + turn);
                if (there.0 - here.0).hypot(there.1 - here.1) >= step {
                    break;
                }
                turn *= 1.05;
            }
            theta += turn;
        }
        let (x, y) = point(theta);
        positions[n] = (x - spacing.node_width / 2., y - spacing.node_height / 2.);
    }
    // Move the picture so its top-left is at the origin.
    let min_x = positions.iter().map(|p| p.0).fold(f32::MAX, f32::min);
    let min_y = positions.iter().map(|p| p.1).fold(f32::MAX, f32::min);
    for p in &mut positions {
        *p = (p.0 - min_x, p.1 - min_y);
    }
    Ok(positions)
}

/// Reading order: layer by layer, then the unlinked nodes, filled into rows.
/// A concept never comes before one of its prerequisites.
fn grid(
    node_count: usize,
    edges: &[(usize, usize)],
    spacing: &Spacing,
) -> Result<Vec<Pos>, LayoutError> {
    let Layers { layers, unlinked } = layered(node_count, edges)?;
    let step_x = (spacing.node_width + spacing.gap_x).max(f32::EPSILON);
    let step_y = spacing.node_height + spacing.gap_x;
    let columns = ((node_count as f32 * step_y / step_x * 2.).sqrt().ceil() as usize).max(1);
    let mut positions = vec![(0., 0.); node_count];
    for (k, n) in layers.into_iter().flatten().chain(unlinked).enumerate() {
        positions[n] = ((k % columns) as f32 * step_x, (k / columns) as f32 * step_y);
    }
    Ok(positions)
}

/// Each node's layer: the length of its longest prerequisite chain.
/// Kahn's topological sort, not recursion, so long chains can't overflow the
/// stack; nodes it never reaches are on (or behind) a cycle.
fn longest_chain_depths(
    prereqs: &[Vec<usize>],
    dependents: &[Vec<usize>],
) -> Result<Vec<usize>, LayoutError> {
    let n = prereqs.len();
    let mut waiting: Vec<usize> = prereqs.iter().map(Vec::len).collect();
    let mut ready: VecDeque<usize> = (0..n).filter(|&i| waiting[i] == 0).collect();
    let mut depth = vec![0; n];
    let mut visited = 0;
    while let Some(i) = ready.pop_front() {
        visited += 1;
        for &d in &dependents[i] {
            depth[d] = depth[d].max(depth[i] + 1);
            waiting[d] -= 1;
            if waiting[d] == 0 {
                ready.push_back(d);
            }
        }
    }
    if visited < n {
        Err(LayoutError::Cycle)
    } else {
        Ok(depth)
    }
}

/// Barycenter sweeps: sort each layer by the mean position of its neighbours
/// in the layers already placed, alternating downwards and upwards.
fn order_layers(layers: &mut [Vec<usize>], prereqs: &[Vec<usize>], dependents: &[Vec<usize>]) {
    let mut index_in_layer = vec![0f32; prereqs.len()];
    for layer in layers.iter() {
        reindex(layer, &mut index_in_layer);
    }
    for sweep in 0..SWEEPS {
        let downwards = sweep % 2 == 0;
        let order: Vec<usize> = if downwards {
            (1..layers.len()).collect()
        } else {
            (0..layers.len().saturating_sub(1)).rev().collect()
        };
        let neighbours = if downwards { prereqs } else { dependents };
        for l in order {
            let key = |n: usize| {
                let ns = &neighbours[n];
                if ns.is_empty() {
                    index_in_layer[n]
                } else {
                    ns.iter().map(|&m| index_in_layer[m]).sum::<f32>() / ns.len() as f32
                }
            };
            let mut keyed: Vec<(f32, usize)> = layers[l].iter().map(|&n| (key(n), n)).collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
            layers[l] = keyed.into_iter().map(|(_, n)| n).collect();
            reindex(&layers[l], &mut index_in_layer);
        }
    }
}

fn reindex(layer: &[usize], index_in_layer: &mut [f32]) {
    for (k, &n) in layer.iter().enumerate() {
        index_in_layer[n] = k as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deterministic random DAG: links go from a lower to a higher index,
    /// and the last `unlinked` nodes get none.
    fn sample_dag(node_count: usize, unlinked: usize) -> Vec<(usize, usize)> {
        let mut seed: u64 = 0x5eed;
        let mut next = move |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n
        };
        let mut edges = Vec::new();
        for i in 3..node_count - unlinked {
            for _ in 0..1 + next(2) {
                let j = i - 1 - next(i.min(8));
                if !edges.contains(&(j, i)) {
                    edges.push((j, i));
                }
            }
        }
        edges
    }

    #[test]
    fn empty_graph_gives_no_positions() {
        assert_eq!(layout(0, &[], &Spacing::default()), Ok(vec![]));
    }

    #[test]
    fn prerequisites_sit_above_dependents() {
        let edges = sample_dag(50, 6);
        let pos = layout(50, &edges, &Spacing::default()).unwrap();
        for &(a, b) in &edges {
            assert!(pos[a].1 < pos[b].1, "{a} should be above {b}: {pos:?}");
        }
    }

    fn assert_no_overlap(pos: &[Pos], s: &Spacing) {
        for i in 0..pos.len() {
            for j in i + 1..pos.len() {
                let (a, b) = (pos[i], pos[j]);
                let overlap = a.0 < b.0 + s.node_width
                    && b.0 < a.0 + s.node_width
                    && a.1 < b.1 + s.node_height
                    && b.1 < a.1 + s.node_height;
                assert!(!overlap, "nodes {i} and {j} overlap at {a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn nodes_do_not_overlap() {
        let s = Spacing::default();
        let edges = sample_dag(50, 6);
        let pos = layout(50, &edges, &s).unwrap();
        assert_no_overlap(&pos, &s);
    }

    #[test]
    fn a_wide_layer_wraps_into_rows() {
        let s = Spacing::default();
        // 200 roots, each with one dependent: one row of roots would be
        // 200 nodes wide.
        let edges: Vec<_> = (0..200).map(|i| (i, 200 + i)).collect();
        let pos = layout(400, &edges, &s).unwrap();
        let limit = row_width(400, &s) as f32 * (s.node_width + s.gap_x);
        for (n, p) in pos.iter().enumerate() {
            assert!(
                p.0 + s.node_width <= limit,
                "node {n} at {p:?} is too far right"
            );
        }
        for &(a, b) in &edges {
            assert!(pos[a].1 < pos[b].1, "{a} should be above {b}");
        }
        assert_no_overlap(&pos, &s);
    }

    #[test]
    fn a_layer_that_fits_stays_on_one_row() {
        let s = Spacing::default();
        // Ten roots and one dependent of them all: no wrapping.
        let edges: Vec<_> = (0..10).map(|i| (i, 10)).collect();
        let pos = layout(11, &edges, &s).unwrap();
        assert!(pos[..10].iter().all(|p| p.1 == 0.));
        assert_eq!(pos[10].1, s.node_height + s.gap_y);
    }

    #[test]
    fn many_unlinked_nodes_form_a_grid_below_the_tree() {
        let s = Spacing::default();
        let n = 3 + 100; // a chain of three and 100 unlinked nodes
        let pos = layout(n, &[(0, 1), (1, 2)], &s).unwrap();
        let tree_bottom = pos[2].1 + s.node_height;
        let limit = row_width(n, &s) as f32 * (s.node_width + s.gap_x);
        for (k, p) in pos.iter().enumerate().skip(3) {
            assert!(
                p.1 > tree_bottom,
                "unlinked node {k} at {p:?} is not below the tree"
            );
            assert!(
                p.0 + s.node_width <= limit,
                "unlinked node {k} at {p:?} is too far right"
            );
        }
        assert_no_overlap(&pos, &s);
    }

    #[test]
    fn unlinked_nodes_go_right_of_the_tree() {
        let s = Spacing::default();
        let edges = sample_dag(50, 6);
        let pos = layout(50, &edges, &s).unwrap();
        let linked = |n: usize| edges.iter().any(|&(a, b)| a == n || b == n);
        let tree_right = (0..50)
            .filter(|&n| linked(n))
            .map(|n| pos[n].0 + s.node_width)
            .fold(f32::MIN, f32::max);
        for n in (0..50).filter(|&n| !linked(n)) {
            assert!(pos[n].0 > tree_right, "unlinked node {n} at {:?}", pos[n]);
        }
    }

    #[test]
    fn only_unlinked_nodes_start_at_the_origin() {
        let s = Spacing::default();
        let step_x = s.node_width + s.gap_x;
        let step_y = s.node_height + s.gap_x;
        assert_eq!(
            layout(3, &[], &s),
            Ok(vec![(0., 0.), (step_x, 0.), (0., step_y)])
        );
    }

    #[test]
    fn same_input_gives_same_output() {
        let edges = sample_dag(50, 6);
        let s = Spacing::default();
        assert_eq!(layout(50, &edges, &s), layout(50, &edges, &s));
    }

    #[test]
    fn duplicate_edges_are_harmless() {
        let pos = layout(2, &[(0, 1), (0, 1)], &Spacing::default()).unwrap();
        assert!(pos[0].1 < pos[1].1);
    }

    #[test]
    fn cycle_is_an_error() {
        let edges = [(0, 1), (1, 2), (2, 0), (3, 0)];
        assert_eq!(
            layout(4, &edges, &Spacing::default()),
            Err(LayoutError::Cycle)
        );
    }

    #[test]
    fn self_link_is_a_cycle() {
        assert_eq!(
            layout(1, &[(0, 0)], &Spacing::default()),
            Err(LayoutError::Cycle)
        );
    }

    #[test]
    fn edge_to_missing_node_is_an_error() {
        assert_eq!(
            layout(2, &[(0, 5)], &Spacing::default()),
            Err(LayoutError::EdgeOutOfRange { from: 0, to: 5 })
        );
    }

    #[test]
    fn long_chain_does_not_overflow_the_stack() {
        let n = 100_000;
        let edges: Vec<_> = (1..n).map(|i| (i - 1, i)).collect();
        let pos = layout(n, &edges, &Spacing::default()).unwrap();
        assert!(pos[0].1 < pos[n - 1].1);
    }

    #[test]
    fn top_down_is_the_plain_layout() {
        let edges = sample_dag(50, 6);
        let s = Spacing::default();
        assert_eq!(
            arrange(Arrangement::TopDown, 50, &edges, &s),
            layout(50, &edges, &s)
        );
    }

    #[test]
    fn every_arrangement_keeps_nodes_apart() {
        let s = Spacing::default();
        for (count, unlinked) in [(50, 6), (200, 10), (120, 60)] {
            let edges = sample_dag(count, unlinked);
            for arrangement in Arrangement::ALL {
                let pos = arrange(arrangement, count, &edges, &s).unwrap();
                assert_eq!(pos.len(), count);
                assert_no_overlap(&pos, &s);
            }
        }
    }

    #[test]
    fn every_arrangement_is_deterministic_and_starts_at_the_origin() {
        let s = Spacing::default();
        let edges = sample_dag(50, 6);
        for arrangement in Arrangement::ALL {
            let pos = arrange(arrangement, 50, &edges, &s).unwrap();
            assert_eq!(Ok(pos.clone()), arrange(arrangement, 50, &edges, &s));
            let min_x = pos.iter().map(|p| p.0).fold(f32::MAX, f32::min);
            let min_y = pos.iter().map(|p| p.1).fold(f32::MAX, f32::min);
            assert!(
                min_x.abs() < 0.01 && min_y.abs() < 0.01,
                "{arrangement:?} starts at ({min_x}, {min_y})"
            );
        }
    }

    #[test]
    fn every_arrangement_rejects_a_cycle_and_a_bad_link() {
        let s = Spacing::default();
        for arrangement in Arrangement::ALL {
            assert_eq!(
                arrange(arrangement, 3, &[(0, 1), (1, 2), (2, 0)], &s),
                Err(LayoutError::Cycle),
                "{arrangement:?}"
            );
            assert_eq!(
                arrange(arrangement, 2, &[(0, 5)], &s),
                Err(LayoutError::EdgeOutOfRange { from: 0, to: 5 }),
                "{arrangement:?}"
            );
            assert_eq!(arrange(arrangement, 0, &[], &s), Ok(vec![]));
        }
    }

    #[test]
    fn bottom_up_puts_prerequisites_below_dependents() {
        let edges = sample_dag(50, 6);
        let s = Spacing::default();
        let pos = arrange(Arrangement::BottomUp, 50, &edges, &s).unwrap();
        for &(a, b) in &edges {
            assert!(pos[a].1 > pos[b].1, "{a} should be below {b}");
        }
    }

    #[test]
    fn left_to_right_puts_prerequisites_left_of_dependents() {
        let edges = sample_dag(50, 6);
        let s = Spacing::default();
        let pos = arrange(Arrangement::LeftToRight, 50, &edges, &s).unwrap();
        for &(a, b) in &edges {
            assert!(pos[a].0 < pos[b].0, "{a} should be left of {b}");
        }
        // Layers are one step of node width and gap apart.
        let chain = arrange(Arrangement::LeftToRight, 2, &[(0, 1)], &s).unwrap();
        assert_eq!(chain[1].0 - chain[0].0, s.node_width + s.gap_y);
        assert_eq!(chain[1].1, chain[0].1);
    }

    #[test]
    fn tree_centres_a_parent_over_its_children() {
        let s = Spacing::default();
        let pos = arrange(Arrangement::Tree, 3, &[(0, 1), (0, 2)], &s).unwrap();
        let step = s.node_width + s.gap_x;
        assert_eq!(pos[2].0 - pos[1].0, step);
        assert_eq!(pos[0].0, pos[1].0 + step / 2.);
        assert_eq!(pos[1].1, s.node_height + s.gap_y);
        assert_eq!(pos[1].1, pos[2].1);
    }

    #[test]
    fn tree_hangs_a_concept_under_its_deepest_prerequisite() {
        let s = Spacing::default();
        // 2 requires 0 and 1, and 1 requires 0: the chain is one column.
        let pos = arrange(Arrangement::Tree, 3, &[(0, 1), (0, 2), (1, 2)], &s).unwrap();
        assert_eq!(pos[0].0, pos[1].0);
        assert_eq!(pos[1].0, pos[2].0);
        assert!(pos[0].1 < pos[1].1 && pos[1].1 < pos[2].1);
    }

    #[test]
    fn tree_puts_prerequisites_above_dependents() {
        let edges = sample_dag(120, 20);
        let s = Spacing::default();
        let pos = arrange(Arrangement::Tree, 120, &edges, &s).unwrap();
        for &(a, b) in &edges {
            assert!(pos[a].1 < pos[b].1, "{a} should be above {b}");
        }
    }

    #[test]
    fn tree_keeps_subtrees_together() {
        let s = Spacing::default();
        // Two roots with two children each: the children of one root are not
        // split by a child of the other.
        let edges = [(0, 2), (0, 3), (1, 4), (1, 5)];
        let pos = arrange(Arrangement::Tree, 6, &edges, &s).unwrap();
        let mut by_x: Vec<usize> = (2..6).collect();
        by_x.sort_by(|&a, &b| pos[a].0.total_cmp(&pos[b].0));
        assert_eq!(by_x, [2, 3, 4, 5]);
    }

    #[test]
    fn tree_wraps_many_roots_into_bands() {
        let s = Spacing::default();
        // 300 roots with two children each, side by side they would be 600
        // columns wide.
        let n = 900;
        let edges: Vec<_> = (0..300)
            .flat_map(|k| [(3 * k, 3 * k + 1), (3 * k, 3 * k + 2)])
            .collect();
        let pos = arrange(Arrangement::Tree, n, &edges, &s).unwrap();
        assert_no_overlap(&pos, &s);
        let step = s.node_width + s.gap_x;
        let widest = pos.iter().map(|p| p.0).fold(0., f32::max);
        assert!(widest <= row_width(n, &s) as f32 * step, "{widest} wide");
        let tallest = pos.iter().map(|p| p.1).fold(0., f32::max);
        assert!(tallest > 2. * (s.node_height + s.gap_y), "one band only");
        for &(a, b) in &edges {
            assert!(pos[a].1 < pos[b].1, "{a} should be above {b}");
            // A tree stays whole: its children are in the root's band.
            assert!((pos[b].0 - pos[a].0).abs() <= step);
        }
        // Every band starts at the left edge.
        assert!(pos.iter().any(|p| p.0 == 0.));
    }

    #[test]
    fn tree_keeps_a_single_wide_tree_in_one_band() {
        let s = Spacing::default();
        // One root with 60 children is wider than a band but can't be cut.
        let edges: Vec<_> = (1..61).map(|i| (0, i)).collect();
        let pos = arrange(Arrangement::Tree, 61, &edges, &s).unwrap();
        assert!(pos[1..].iter().all(|p| p.1 == pos[1].1));
        assert!(pos[0].1 < pos[1].1);
    }

    /// The left, top, right and bottom of the boxes of `nodes`.
    fn bounds(pos: &[Pos], nodes: &[usize], s: &Spacing) -> (f32, f32, f32, f32) {
        let xs = nodes.iter().map(|&n| pos[n].0);
        let ys = nodes.iter().map(|&n| pos[n].1);
        (
            xs.clone().fold(f32::MAX, f32::min),
            ys.clone().fold(f32::MAX, f32::min),
            xs.fold(f32::MIN, f32::max) + s.node_width,
            ys.fold(f32::MIN, f32::max) + s.node_height,
        )
    }

    #[test]
    fn clusters_keep_each_connected_group_apart_and_together() {
        let s = Spacing::default();
        // Groups {0, 1} and {2, 3, 4, 5} (4 requires 2 and 3, 5 requires 4),
        // and 6 on its own. 5 and 2 are joined only through others.
        let edges = [(0, 1), (2, 4), (3, 4), (4, 5)];
        let pos = arrange(Arrangement::Clusters, 7, &edges, &s).unwrap();
        let (al, at, ar, ab) = bounds(&pos, &[0, 1], &s);
        let (bl, bt, br, bb) = bounds(&pos, &[2, 3, 4, 5], &s);
        let gap = s.gap_x;
        let apart = ar + gap <= bl || br + gap <= al || ab + gap <= bt || bb + gap <= at;
        assert!(apart, "the two groups' boxes touch or overlap");
        for &(a, b) in &edges {
            assert!(pos[a].1 < pos[b].1, "{a} should be above {b}");
        }
    }

    #[test]
    fn clusters_put_the_biggest_group_first() {
        let s = Spacing::default();
        let pos = arrange(Arrangement::Clusters, 5, &[(0, 1), (2, 3), (3, 4)], &s).unwrap();
        // {2, 3, 4} is bigger than {0, 1}, so it has the corner.
        assert_eq!(pos[2], (0., 0.));
        assert!(pos[0].0 > pos[2].0 || pos[0].1 > pos[2].1);
    }

    #[test]
    fn clusters_wrap_into_rows_of_groups() {
        let s = Spacing::default();
        // 200 pairs: 200 groups side by side would be far wider than a layer.
        let n = 400;
        let edges: Vec<_> = (0..200).map(|k| (2 * k, 2 * k + 1)).collect();
        let pos = arrange(Arrangement::Clusters, n, &edges, &s).unwrap();
        assert_no_overlap(&pos, &s);
        let step = s.node_width + s.gap_x;
        let widest = pos.iter().map(|p| p.0).fold(0., f32::max);
        assert!(widest <= row_width(n, &s) as f32 * step, "{widest} wide");
        let tallest = pos.iter().map(|p| p.1).fold(0., f32::max);
        assert!(tallest > 2. * (s.node_height + s.gap_y), "one row only");
        for &(a, b) in &edges {
            assert!(pos[a].1 < pos[b].1, "{a} should be above {b}");
        }
    }

    #[test]
    fn clusters_with_no_links_are_the_unlinked_grid() {
        let s = Spacing::default();
        let pos = arrange(Arrangement::Clusters, 4, &[], &s).unwrap();
        assert_eq!(pos, layout(4, &[], &s).unwrap());
    }

    #[test]
    fn clusters_join_groups_that_only_a_related_link_connects() {
        let s = Spacing::default();
        let edges = [(0, 1), (2, 3)];
        // Apart, the two pairs are two groups with the wide gap between them.
        let apart = arrange(Arrangement::Clusters, 4, &edges, &s).unwrap();
        let wide = s.node_width + 2. * s.gap_x;
        assert!(((apart[2].0 - apart[0].0).abs() - wide).abs() < 1e-3);
        // A related link makes them one group: side by side in the layers.
        let joined = arrange_grouped(Arrangement::Clusters, 4, &edges, &[(1, 2)], &[], &s).unwrap();
        let near = s.node_width + s.gap_x;
        assert!(((joined[2].0 - joined[0].0).abs() - near).abs() < 1e-3);
        for &(a, b) in &edges {
            assert!(joined[a].1 < joined[b].1, "{a} should be above {b}");
        }
    }

    #[test]
    fn clusters_keep_concepts_with_only_related_links_with_their_partners() {
        let s = Spacing::default();
        // 0 and 1 are related and nothing else; 2 to 4 are a chain; 5 has no
        // link at all.
        let pos = arrange_grouped(
            Arrangement::Clusters,
            6,
            &[(2, 3), (3, 4)],
            &[(0, 1)],
            &[],
            &s,
        )
        .unwrap();
        assert_no_overlap(&pos, &s);
        assert!((pos[0].1 - pos[1].1).abs() < 1e-3);
        assert!(((pos[1].0 - pos[0].0).abs() - (s.node_width + s.gap_x)).abs() < 1e-3);
        // The loose concept comes after every group.
        assert!(pos[5].0 > pos[0].0.max(pos[1].0).max(pos[4].0));
    }

    #[test]
    fn only_clusters_look_at_related_links() {
        let s = Spacing::default();
        let edges = sample_dag(50, 6);
        let related = [(0, 49), (10, 20)];
        for arrangement in Arrangement::ALL {
            let with = arrange_grouped(arrangement, 50, &edges, &related, &[], &s);
            if arrangement == Arrangement::Clusters {
                assert_ne!(with, arrange(arrangement, 50, &edges, &s));
            } else {
                assert_eq!(
                    with,
                    arrange(arrangement, 50, &edges, &s),
                    "{arrangement:?}"
                );
            }
        }
        assert_eq!(
            arrange_grouped(Arrangement::Clusters, 2, &[], &[(0, 5)], &[], &s),
            Err(LayoutError::EdgeOutOfRange { from: 0, to: 5 })
        );
    }

    #[test]
    fn tree_handles_a_long_chain() {
        let n = 2_000;
        let edges: Vec<_> = (1..n).map(|i| (i - 1, i)).collect();
        let pos = arrange(Arrangement::Tree, n, &edges, &Spacing::default()).unwrap();
        assert!(pos.iter().all(|p| p.0 == pos[0].0));
        assert!(pos[0].1 < pos[n - 1].1);
    }

    #[test]
    fn outline_lists_children_under_their_parent() {
        let s = Spacing::default();
        // 0 has children 1 and 2; 1 has child 3. Depth first: 0, 1, 3, 2.
        let edges = [(0, 1), (0, 2), (1, 3)];
        let pos = arrange(Arrangement::Outline, 4, &edges, &s).unwrap();
        let indent = s.node_width / 4.;
        let row = s.node_height + s.gap_x / 2.;
        assert_eq!(pos[0], (0., 0.));
        assert_eq!(pos[1], (indent, row));
        assert_eq!(pos[3], (2. * indent, 2. * row));
        assert_eq!(pos[2], (indent, 3. * row));
    }

    #[test]
    fn outline_puts_a_concept_under_its_deepest_prerequisite_and_unlinked_ones_last() {
        let s = Spacing::default();
        // 3 requires 1 and 2 (both deeper than 0); 4 has no links.
        let edges = [(0, 1), (0, 2), (1, 3), (2, 3)];
        let pos = arrange(Arrangement::Outline, 5, &edges, &s).unwrap();
        let row = s.node_height + s.gap_x / 2.;
        // 0, 1, 3 (under 1, the first of two equally deep), 2, then 4.
        assert_eq!(pos[3].1, 2. * row);
        assert_eq!(pos[2].1, 3. * row);
        assert_eq!(pos[4], (0., 4. * row));
    }

    #[test]
    fn a_long_outline_continues_in_columns() {
        let s = Spacing::default();
        let pos = arrange(Arrangement::Outline, 200, &[], &s).unwrap();
        let row = s.node_height + s.gap_x / 2.;
        let height = pos.iter().map(|p| p.1).fold(0., f32::max);
        let width = pos.iter().map(|p| p.0).fold(0., f32::max);
        assert!(height <= (MIN_COLUMN_ROWS - 1) as f32 * row, "{height}");
        assert!(width > height, "{width} x {height}");
        assert_no_overlap(&pos, &s);
    }

    #[test]
    fn radial_puts_each_layer_on_a_wider_ring() {
        let s = Spacing::default();
        // One root with six dependents.
        let edges: Vec<_> = (1..7).map(|i| (0, i)).collect();
        let pos = arrange(Arrangement::Radial, 7, &edges, &s).unwrap();
        let centre = |n: usize| (pos[n].0 + s.node_width / 2., pos[n].1 + s.node_height / 2.);
        // The rings are flattened, so measure with the height stretched back.
        let squash = ring_squash(&s);
        let from_root = |n: usize| {
            let (c, r) = (centre(0), centre(n));
            ((c.0 - r.0).powi(2) + ((c.1 - r.1) / squash).powi(2)).sqrt()
        };
        let ring = from_root(1);
        assert!(ring >= s.node_width + s.gap_x - 0.01, "ring is {ring}");
        for n in 2..7 {
            assert!((from_root(n) - ring).abs() < 0.01, "node {n}");
        }
    }

    #[test]
    fn radial_wraps_a_wide_layer_into_several_rings() {
        let s = Spacing::default();
        // One root with 300 dependents: one ring would be 8,000 units wide.
        let edges: Vec<_> = (1..301).map(|i| (0, i)).collect();
        let pos = arrange(Arrangement::Radial, 301, &edges, &s).unwrap();
        let width = pos.iter().map(|p| p.0).fold(0., f32::max) + s.node_width;
        let height = pos.iter().map(|p| p.1).fold(0., f32::max) + s.node_height;
        assert!(width < 4_000. && height < 4_000., "{width} x {height}");
        assert_no_overlap(&pos, &s);
    }

    #[test]
    fn radial_rings_are_flatter_than_circles_and_never_touch() {
        let s = Spacing::default();
        let squash = ring_squash(&s);
        assert!(squash < 0.5, "{squash}");
        // One root with 300 dependents: wide and short, not round.
        let edges: Vec<_> = (1..301).map(|i| (0, i)).collect();
        let pos = arrange(Arrangement::Radial, 301, &edges, &s).unwrap();
        let width = pos.iter().map(|p| p.0).fold(0., f32::max) + s.node_width;
        let height = pos.iter().map(|p| p.1).fold(0., f32::max) + s.node_height;
        assert!(width > 1.5 * height, "{width} x {height}");
        // The flattening keeps the boxes apart for other gaps too.
        for gap_x in [10., 60., 200.] {
            let other = Spacing { gap_x, ..s };
            let pos = arrange(Arrangement::Radial, 301, &edges, &other).unwrap();
            assert_no_overlap(&pos, &other);
        }
    }

    #[test]
    fn radial_spread_keeps_each_layer_on_one_ring() {
        let s = Spacing::default();
        // One root with 30 dependents: the compact radial needs several rings
        // for them.
        let edges: Vec<_> = (1..31).map(|i| (0, i)).collect();
        let pos = arrange(Arrangement::RadialSpread, 31, &edges, &s).unwrap();
        let centre = |n: usize| (pos[n].0 + s.node_width / 2., pos[n].1 + s.node_height / 2.);
        let from_root = |n: usize| {
            let (c, r) = (centre(0), centre(n));
            ((c.0 - r.0).powi(2) + (c.1 - r.1).powi(2)).sqrt()
        };
        let ring = from_root(1);
        for n in 2..31 {
            assert!((from_root(n) - ring).abs() < 0.01, "node {n}");
        }
        let compact = arrange(Arrangement::Radial, 31, &edges, &s).unwrap();
        let width = |p: &[Pos]| p.iter().map(|p| p.0).fold(0., f32::max);
        assert!(width(&pos) > width(&compact), "spread should be wider");
    }

    #[test]
    fn radial_puts_unlinked_nodes_right_of_the_tree() {
        let s = Spacing::default();
        let edges = sample_dag(50, 6);
        let pos = arrange(Arrangement::Radial, 50, &edges, &s).unwrap();
        let linked = |n: usize| edges.iter().any(|&(a, b)| a == n || b == n);
        let tree_right = (0..50)
            .filter(|&n| linked(n))
            .map(|n| pos[n].0 + s.node_width)
            .fold(f32::MIN, f32::max);
        for n in (0..50).filter(|&n| !linked(n)) {
            assert!(pos[n].0 > tree_right, "unlinked node {n} at {:?}", pos[n]);
        }
    }

    #[test]
    fn lanes_keep_each_group_in_its_own_column() {
        let s = Spacing::default();
        let edges = sample_dag(50, 6);
        let groups: Vec<usize> = (0..50).map(|n| n % 3).collect();
        let pos = arrange_grouped(Arrangement::ByGroup, 50, &edges, &[], &groups, &s).unwrap();
        assert_no_overlap(&pos, &s);
        // Layers are shared, so a prerequisite is above its dependents even
        // in another lane.
        for &(a, b) in &edges {
            assert!(pos[a].1 < pos[b].1, "{a} should be above {b}");
        }
        let of_group = &groups;
        let members = |g: usize| (0..50).filter(move |&n| of_group[n] == g);
        let right = |g: usize| {
            members(g)
                .map(|n| pos[n].0 + s.node_width)
                .fold(f32::MIN, f32::max)
        };
        let left = |g: usize| members(g).map(|n| pos[n].0).fold(f32::MAX, f32::min);
        assert!(right(0) < left(1) && right(1) < left(2));
    }

    #[test]
    fn lanes_follow_the_order_of_the_group_numbers_not_their_size() {
        let s = Spacing::default();
        // Groups 9, 5, 9: the lane of 5 comes first.
        let pos = arrange_grouped(Arrangement::ByGroup, 3, &[], &[], &[9, 5, 9], &s).unwrap();
        assert!(pos[1].0 + s.node_width < pos[0].0.min(pos[2].0));
        // No groups at all is one lane.
        let one = arrange_grouped(Arrangement::ByGroup, 3, &[], &[], &[], &s).unwrap();
        assert!(one.iter().all(|p| p.0 < 2. * (s.node_width + s.gap_x)));
    }

    #[test]
    fn spiral_starts_in_the_middle_and_winds_outwards() {
        let s = Spacing::default();
        let step = s.node_width + s.gap_x;
        // A chain is read in order: each concept is further from the first.
        let edges: Vec<_> = (1..8).map(|i| (i - 1, i)).collect();
        let pos = arrange(Arrangement::Spiral, 8, &edges, &s).unwrap();
        let from_first = |n: usize| (pos[n].0 - pos[0].0).hypot(pos[n].1 - pos[0].1);
        assert!(from_first(1) >= step - 0.01, "{}", from_first(1));
        for n in 2..8 {
            assert!(from_first(n) > from_first(n - 1), "node {n}");
        }
    }

    #[test]
    fn spiral_stays_compact() {
        let s = Spacing::default();
        let edges = sample_dag(300, 30);
        let pos = arrange(Arrangement::Spiral, 300, &edges, &s).unwrap();
        let width = pos.iter().map(|p| p.0).fold(0., f32::max) + s.node_width;
        let height = pos.iter().map(|p| p.1).fold(0., f32::max) + s.node_height;
        // 300 nodes at about 1.25 steps squared each: a block near 3,500 units.
        assert!(width < 4_500. && height < 4_500., "{width} x {height}");
    }

    #[test]
    fn grid_reads_prerequisites_first() {
        let edges = sample_dag(120, 20);
        let s = Spacing::default();
        let pos = arrange(Arrangement::Grid, 120, &edges, &s).unwrap();
        let before = |a: usize, b: usize| (pos[a].1, pos[a].0) < (pos[b].1, pos[b].0);
        for &(a, b) in &edges {
            assert!(before(a, b), "{a} should come before {b}");
        }
        // About twice as wide as tall: 120 nodes of 170 x 66 steps.
        let width = pos.iter().map(|p| p.0).fold(0., f32::max) + s.node_width;
        let height = pos.iter().map(|p| p.1).fold(0., f32::max) + s.node_height;
        assert!(width > height && width < 4. * height, "{width} x {height}");
    }
}
