use std::collections::VecDeque;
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
    let (columns, grid_x, grid_y) = if unlinked.len() <= BESIDE_LIMIT {
        let beside = if widest == 0 {
            0.
        } else {
            widest as f32 * step_x + 2. * spacing.gap_x
        };
        (GRID_COLUMNS, beside, 0.)
    } else {
        (wrap, 0., y)
    };
    for (k, &n) in unlinked.iter().enumerate() {
        positions[n] = (
            grid_x + (k % columns) as f32 * step_x,
            grid_y + (k / columns) as f32 * (spacing.node_height + spacing.gap_x),
        );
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
}
