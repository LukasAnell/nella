//! The open map's canvas: pan and zoom, hit-testing and painting. One
//! custom-painted canvas, no element per node. Event handling lives in the
//! editor, which owns the map.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::Theme;
use gpui_kit::*;
use nella_core::Uuid;
/// A point in graph space (unzoomed, unpanned), as stored on nodes.
pub use nella_core::layout::Pos;
use nella_core::model::{EdgeKind, MapGraph, Node, Tint};
use nella_core::settings::{LinkEnds, LinkStyle};
use nella_core::skill_tree::{Standing, State};

use crate::overlay::{Counts, Overlay};

/// Node size in graph units; the same as `layout::Spacing::default()`.
pub const NODE_W: f32 = 140.;
pub const NODE_H: f32 = 36.;
/// Space between a title and the node's sides, in graph units; longer
/// titles are cut off with "…".
const TITLE_PADDING: f32 = 8.;
/// How much of its color a title keeps at the lowest recall (1 = not
/// faded). Only the title fades: a node's fill is just 1.15 to 1.3 times
/// lighter than the canvas, so fading it would show nothing, and a title
/// below about 0.55 drops under 3 : 1 against the node in Soft Light.
const FADE_FLOOR: f32 = 0.55;
/// The recall at and below which a title is faded all the way to
/// [`FADE_FLOOR`]. Recall is about 90% when a concept comes due and drops
/// fast after that, so a wider range (it was 50%) made a due concept look
/// the same as a fresh one.
const FADE_FULL_AT: f32 = 0.8;

/// How strongly a title is drawn for a concept you can recall with chance
/// `recall` (0 to 1): fully at 100%, down to [`FADE_FLOOR`] at
/// [`FADE_FULL_AT`] and below. A concept that has just come due (about
/// 90%) is halfway.
fn fade(recall: f32) -> f32 {
    if recall.is_nan() {
        return 1.;
    }
    let share = ((recall - FADE_FULL_AT) / (1. - FADE_FULL_AT)).clamp(0., 1.);
    FADE_FLOOR + (1. - FADE_FLOOR) * share
}

const ARROW: f32 = 8.;
/// Radius of the link handles (on the hovered or selected concept), in graph
/// units.
const HANDLE_R: f32 = 5.;
/// The handle can be grabbed this far from its centre, in pixels, so it
/// stays easy to hit when zoomed out.
const HANDLE_GRAB: f32 = 8.;
/// A click this close to a link (in pixels) selects it.
const LINK_GRAB: f32 = 6.;
/// A related link is drawn as dashes this long, with gaps this long, in
/// graph units.
const DASH: f32 = 10.;
const DASH_GAP: f32 = 6.;

/// Below this zoom a concept's title is too small to read (a 14-unit font is
/// under 6 pixels), so it isn't painted.
const MIN_TITLE_ZOOM: f32 = 0.4;

/// With at least this many concepts in view they are painted in layers (see
/// `Scene::paint_map`).
const LAYER_MIN_CONCEPTS: usize = 200;

/// The length of a dash and of the gap after it, in graph units, at `zoom`:
/// as long as they are at 100%, but never shorter than that on screen, so a
/// zoomed-out related link has few dashes, not many tiny ones.
fn dash_pattern(zoom: f32) -> (f32, f32) {
    (DASH.max(DASH / zoom), DASH_GAP.max(DASH_GAP / zoom))
}
const MIN_ZOOM: f32 = 0.01;
const MAX_ZOOM: f32 = 3.;
/// Room kept round the map by [`Viewport::fit`], in pixels.
const FIT_MARGIN: f32 = 40.;

/// Where the graph sits on the canvas:
/// screen = canvas origin + pan + graph × zoom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Offset of the graph origin from the canvas's top-left, in pixels.
    pub pan: Pos,
    pub zoom: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            pan: (40., 40.),
            zoom: 1.,
        }
    }
}

impl Viewport {
    /// `origin` is the canvas's top-left in window coordinates.
    pub fn to_graph(self, origin: Point<Pixels>, position: Point<Pixels>) -> Pos {
        (
            (f32::from(position.x) - f32::from(origin.x) - self.pan.0) / self.zoom,
            (f32::from(position.y) - f32::from(origin.y) - self.pan.1) / self.zoom,
        )
    }

    pub fn to_screen(self, origin: Point<Pixels>, (x, y): Pos) -> Point<Pixels> {
        point(
            px(f32::from(origin.x) + x * self.zoom + self.pan.0),
            px(f32::from(origin.y) + y * self.zoom + self.pan.1),
        )
    }

    pub fn pan_by(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
        self.pan.0 += f32::from(to.x) - f32::from(from.x);
        self.pan.1 += f32::from(to.y) - f32::from(from.y);
    }

    /// Zooms by `factor` around `position`: the graph point under it stays put.
    pub fn zoom_around(&mut self, origin: Point<Pixels>, position: Point<Pixels>, factor: f32) {
        let before = self.to_graph(origin, position);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = (
            f32::from(position.x) - f32::from(origin.x) - before.0 * self.zoom,
            f32::from(position.y) - f32::from(origin.y) - before.1 * self.zoom,
        );
    }
}

/// A rectangle in graph space: its top-left and bottom-right corners.
type Rect = (Pos, Pos);

/// Extra room, in graph units, around what counts as on screen, so a border
/// or a corner cut at the edge of the canvas is still painted.
const CULL_MARGIN: f32 = 8.;

impl Viewport {
    /// A view of a canvas of `size` pixels that shows all of `content` in the
    /// middle, with `FIT_MARGIN` round it: as big as fits, but never bigger
    /// than 100 %, so a small map keeps its natural size.
    pub fn fit(content: Rect, (width, height): (f32, f32)) -> Self {
        let (min, max) = content;
        let (w, h) = ((max.0 - min.0).max(1.), (max.1 - min.1).max(1.));
        let room = |size: f32| (size - 2. * FIT_MARGIN).max(0.);
        let (by_width, by_height) = (room(width) / w, room(height) / h);
        let zoom = by_width.min(by_height).clamp(MIN_ZOOM, 1.);
        Self {
            pan: (
                (width - w * zoom) / 2. - min.0 * zoom,
                (height - h * zoom) / 2. - min.1 * zoom,
            ),
            zoom,
        }
    }

    /// The part of the graph a canvas of `size` pixels shows.
    pub fn visible(self, (width, height): (f32, f32)) -> Rect {
        (
            (-self.pan.0 / self.zoom, -self.pan.1 / self.zoom),
            (
                (width - self.pan.0) / self.zoom,
                (height - self.pan.1) / self.zoom,
            ),
        )
    }
}

fn overlaps((a_min, a_max): Rect, (b_min, b_max): Rect) -> bool {
    a_min.0 <= b_max.0 && b_min.0 <= a_max.0 && a_min.1 <= b_max.1 && b_min.1 <= a_max.1
}

/// Whether the concept with top-left corner `at` touches `view`; painting
/// skips it if not.
fn node_in_view(view: Rect, at: Pos) -> bool {
    let margin = CULL_MARGIN;
    overlaps(
        view,
        (
            (at.0 - margin, at.1 - margin),
            (at.0 + NODE_W + margin, at.1 + NODE_H + margin),
        ),
    )
}

/// Whether a link between the concepts with top-left corners `from` and `to`
/// may touch `view`; painting skips it if not. A link never leaves the box
/// round its two concepts by more than the reach of a curve (0.4 of the
/// distance between its ends, see `curve`), a boxy loop (`LOOP`) and the
/// arrowhead, so that box is enough.
fn link_in_view(view: Rect, from: Pos, to: Pos) -> bool {
    let margin = 0.4 * (distance2(from, to).sqrt() + NODE_W) + LOOP + ARROW + CULL_MARGIN;
    overlaps(
        view,
        (
            (from.0.min(to.0) - margin, from.1.min(to.1) - margin),
            (
                from.0.max(to.0) + NODE_W + margin,
                from.1.max(to.1) + NODE_H + margin,
            ),
        ),
    )
}

/// Whether a link through `points` (graph space) touches `view`: whether any
/// of the straight pieces between the points does. Exact for what is painted.
/// Run after [`link_in_view`], which is cheaper but allows for any shape.
fn path_in_view(view: Rect, points: &[Pos]) -> bool {
    match points {
        [] => false,
        &[only] => segment_in_view(view, only, only),
        _ => points
            .windows(2)
            .any(|piece| segment_in_view(view, piece[0], piece[1])),
    }
}

/// Whether the straight piece from `a` to `b` touches `view` (with
/// [`CULL_MARGIN`] to spare), by clipping it to the rectangle one side at a
/// time (Liang and Barsky).
fn segment_in_view(view: Rect, a: Pos, b: Pos) -> bool {
    clip_segment(view, a, b).is_some()
}

/// The part of the straight piece from `a` to `b` inside `view` (with
/// [`CULL_MARGIN`] to spare), as the shares `(enter, leave)` of its length
/// where it comes in and goes out; `None` if it misses the view.
fn clip_segment(((left, top), (right, bottom)): Rect, a: Pos, b: Pos) -> Option<(f32, f32)> {
    let (left, top) = (left - CULL_MARGIN, top - CULL_MARGIN);
    let (right, bottom) = (right + CULL_MARGIN, bottom + CULL_MARGIN);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    // The part of the piece still inside, as shares of its length.
    let (mut enter, mut leave) = (0_f32, 1_f32);
    for (toward, room) in [
        (-dx, a.0 - left),
        (dx, right - a.0),
        (-dy, a.1 - top),
        (dy, bottom - a.1),
    ] {
        if toward == 0. {
            // Parallel to this side: in or out for good.
            if room < 0. {
                return None;
            }
        } else {
            let share = room / toward;
            if toward < 0. {
                enter = enter.max(share);
            } else {
                leave = leave.min(share);
            }
            if enter > leave {
                return None;
            }
        }
    }
    Some((enter, leave))
}

/// The parts of the polyline through `points` that lie in `view` (with
/// [`CULL_MARGIN`] to spare), each part as the points it runs through; a
/// polyline that leaves the view and comes back gives two. Cutting a link at
/// the edge of the view keeps what is handed to GPUI no bigger than the canvas:
/// the cost of filling a path grows with its extent (its cells grow with it),
/// and a link in a wide map can be thousands of pixels long.
fn clip_polyline(view: Rect, points: &[Pos]) -> Vec<Vec<Pos>> {
    let mut runs: Vec<Vec<Pos>> = Vec::new();
    // Whether the last run ends where the next piece begins.
    let mut joined = false;
    for piece in points.windows(2) {
        let (a, b) = (piece[0], piece[1]);
        let Some((enter, leave)) = clip_segment(view, a, b) else {
            joined = false;
            continue;
        };
        let at = |share: f32| (a.0 + (b.0 - a.0) * share, a.1 + (b.1 - a.1) * share);
        if !(joined && enter == 0.) {
            runs.push(vec![at(enter)]);
        }
        if let Some(run) = runs.last_mut() {
            run.push(at(leave));
        }
        joined = leave == 1.;
    }
    runs
}

/// The dashes of the straight line from `from` to `to` that may touch `view`,
/// as `(start, end)` distances along the line, in order. Dashes begin every
/// `dash + gap` from `from` whether or not they are shown, so the pattern
/// stays put when the view moves. A related link can be thousands of units
/// long, with most of it off screen: only the stretch that crosses the view
/// is cut into dashes.
fn dashes_in_view(
    view: Rect,
    from: Pos,
    to: Pos,
    (dash, gap): (f32, f32),
) -> impl Iterator<Item = (f32, f32)> {
    let length = distance2(from, to).sqrt();
    let period = dash + gap;
    let stretch = if length > f32::EPSILON {
        clip_segment(view, from, to)
    } else {
        None
    };
    // The first dash to show is the one that starts at or before where the
    // line comes into view; none start at or after where it goes out.
    let (first, until) = stretch.map_or((0, 0.), |(enter, leave)| {
        ((enter * length / period).floor() as u32, leave * length)
    });
    (first..)
        .map(move |k| k as f32 * period)
        .take_while(move |&start| start < until)
        .map(move |start| (start, (start + dash).min(length)))
}

/// Topmost node under a graph-space point, in paint order: selected nodes
/// paint over the others, and later nodes over earlier ones.
pub fn hit_test(graph: &MapGraph, selected: &HashSet<Uuid>, (x, y): Pos) -> Option<Uuid> {
    let hits = || {
        graph
            .nodes()
            .iter()
            .rev()
            .filter(move |n| x >= n.x && x <= n.x + NODE_W && y >= n.y && y <= n.y + NODE_H)
    };
    hits()
        .find(|n| selected.contains(&n.id))
        .or_else(|| hits().next())
        .map(|n| n.id)
}

/// The concepts a selection box with corners `a` and `b` (graph space, any
/// two opposite corners) touches.
pub fn nodes_in_box(graph: &MapGraph, a: Pos, b: Pos) -> impl Iterator<Item = Uuid> + '_ {
    let (left, right) = (a.0.min(b.0), a.0.max(b.0));
    let (top, bottom) = (a.1.min(b.1), a.1.max(b.1));
    graph
        .nodes()
        .iter()
        .filter(move |n| {
            n.x <= right && n.x + NODE_W >= left && n.y <= bottom && n.y + NODE_H >= top
        })
        .map(|n| n.id)
}

/// Where a concept's link handle sits: the middle of its bottom edge. A link
/// dragged out of it starts here; the finished link may leave from another
/// side (see [`anchors`]).
fn handle_center(x: f32, y: f32) -> Pos {
    (x + NODE_W / 2., y + NODE_H)
}

/// Which side edge a concept's related-link handle sits on: the one the
/// pointer is nearer to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HandleSide {
    Left,
    #[default]
    Right,
}

impl HandleSide {
    /// The side of `node` that a graph-space point is nearer to. Exactly in
    /// the middle counts as right.
    pub fn nearest(node: &Node, (x, _): Pos) -> Self {
        if x < node.x + NODE_W / 2. {
            Self::Left
        } else {
            Self::Right
        }
    }
}

/// Where a concept's related-link handle sits: the middle of its left or
/// right edge.
fn related_handle_center(x: f32, y: f32, side: HandleSide) -> Pos {
    match side {
        HandleSide::Left => (x, y + NODE_H / 2.),
        HandleSide::Right => (x + NODE_W, y + NODE_H / 2.),
    }
}

/// The middle of a concept, where a related link is drawn from and to (the
/// concept paints over the part inside it).
fn node_center(x: f32, y: f32) -> Pos {
    (x + NODE_W / 2., y + NODE_H / 2.)
}

/// A side of a concept.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

impl Side {
    /// The direction pointing out of the concept through this side (a unit
    /// vector).
    fn outward(self) -> Pos {
        match self {
            Self::Top => (0., -1.),
            Self::Bottom => (0., 1.),
            Self::Left => (-1., 0.),
            Self::Right => (1., 0.),
        }
    }

    fn is_vertical(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }
}

/// The middle of each of a concept's four sides: where a link can meet it.
fn sides(x: f32, y: f32) -> [(Pos, Side); 4] {
    [
        ((x + NODE_W / 2., y), Side::Top),
        ((x + NODE_W / 2., y + NODE_H), Side::Bottom),
        ((x, y + NODE_H / 2.), Side::Left),
        ((x + NODE_W, y + NODE_H / 2.), Side::Right),
    ]
}

/// The square of the distance between two points.
fn distance2(a: Pos, b: Pos) -> f32 {
    (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)
}

/// Whether a requires-link may start (`start`) or end (not `start`) on
/// `side`.
fn allowed(ends: LinkEnds, side: Side, start: bool) -> bool {
    match ends {
        LinkEnds::Anywhere => true,
        LinkEnds::TopBottom => side.is_vertical(),
        LinkEnds::Sides => !side.is_vertical(),
        LinkEnds::BottomToTop => side == if start { Side::Bottom } else { Side::Top },
    }
}

/// Of the sides of the concept at `node` (its top-left corner) that a link
/// may start (`start`) or end on, the one whose middle is nearest to `p`.
fn nearest_side(ends: LinkEnds, start: bool, node: Pos, p: Pos) -> (Pos, Side) {
    sides(node.0, node.1)
        .into_iter()
        .filter(|&(_, side)| allowed(ends, side, start))
        .min_by(|a, b| distance2(a.0, p).total_cmp(&distance2(b.0, p)))
        .unwrap_or((node, Side::Top))
}

/// Where a requires-link meets its two concepts: the middles of the two
/// allowed sides, one on the prerequisite at `from` and one on the dependent
/// at `to` (top-left corners), that lie closest together. The second is the
/// arrow tip.
fn anchors(ends: LinkEnds, from: Pos, to: Pos) -> ((Pos, Side), (Pos, Side)) {
    sides(from.0, from.1)
        .into_iter()
        .filter(|&(_, side)| allowed(ends, side, true))
        .map(|a| (a, nearest_side(ends, false, to, a.0)))
        .min_by(|a, b| distance2(a.0.0, a.1.0).total_cmp(&distance2(b.0.0, b.1.0)))
        .unwrap_or(((from, Side::Top), (to, Side::Top)))
}

/// How requires-links are drawn: their shape, and which sides of a concept
/// they may use.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LinkOptions {
    pub style: LinkStyle,
    pub ends: LinkEnds,
}

/// The points a requires-link of the given style passes through, from the
/// prerequisite at `from` to the dependent at `to` (top-left corners); the
/// last point is the arrow tip. Every style joins the nearest allowed sides.
fn link_path(options: LinkOptions, from: Pos, to: Pos) -> Vec<Pos> {
    link_path_steps(options, from, to, CURVE_STEPS)
}

/// [`link_path`] with a curved link cut into `steps` straight pieces, so a
/// link that is small on screen can have fewer (see [`curve_steps`]). Straight
/// and boxy links have no use for it.
fn link_path_steps(options: LinkOptions, from: Pos, to: Pos, steps: usize) -> Vec<Pos> {
    let (a, b) = anchors(options.ends, from, to);
    match options.style {
        LinkStyle::Straight => vec![a.0, b.0],
        LinkStyle::Curved => curve(a, b, steps),
        LinkStyle::Boxy => boxy(a, b).unwrap_or_else(|| vec![a.0, b.0]),
    }
}

/// Straight pieces a curved link is split into, at most.
const CURVE_STEPS: usize = 32;
/// ... and at least.
const MIN_CURVE_STEPS: usize = 8;
/// A curved link gets a piece for about every this many pixels of its length.
const CURVE_PIECE_PX: f32 = 12.;

/// How many pieces to cut a curved link into when its ends are `length` graph
/// units apart at `zoom`: every piece stays short enough on screen to look
/// smooth, and a link that is small on screen doesn't pay for 32 of them.
fn curve_steps(length: f32, zoom: f32) -> usize {
    ((length * zoom / CURVE_PIECE_PX).ceil() as usize).clamp(MIN_CURVE_STEPS, CURVE_STEPS)
}

/// A smooth curve from `a` to `b` that leaves and enters at right angles to
/// their sides, cut into `steps` straight pieces.
fn curve((a, side_a): (Pos, Side), (b, side_b): (Pos, Side), steps: usize) -> Vec<Pos> {
    let reach = (distance2(a, b).sqrt() * 0.4).max(20.);
    let (out_a, out_b) = (side_a.outward(), side_b.outward());
    let control_a = (a.0 + out_a.0 * reach, a.1 + out_a.1 * reach);
    let control_b = (b.0 + out_b.0 * reach, b.1 + out_b.1 * reach);
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let u = 1. - t;
            let (w0, w1, w2, w3) = (u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t);
            (
                w0 * a.0 + w1 * control_a.0 + w2 * control_b.0 + w3 * b.0,
                w0 * a.1 + w1 * control_a.1 + w2 * control_b.1 + w3 * b.1,
            )
        })
        .collect()
}

/// How far a boxy link that leaves and enters on the same side (a "C"
/// shape) reaches out from the concepts, in graph units.
const LOOP: f32 = 24.;

/// A link of horizontal and vertical pieces from `a` to `b`: one bend when
/// one side is on top or bottom and the other on the left or right, two when
/// both are alike and face each other (a Z), and a "C" when both are the
/// same side. `None` when the sides face away from each other (the arrow
/// would have to turn back on itself); the caller then draws a straight line.
fn boxy((a, side_a): (Pos, Side), (b, side_b): (Pos, Side)) -> Option<Vec<Pos>> {
    let (out_a, out_b) = (side_a.outward(), side_b.outward());
    if side_a == side_b {
        let bends = if side_a.is_vertical() {
            let edge = if out_a.1 < 0. {
                a.1.min(b.1)
            } else {
                a.1.max(b.1)
            };
            let y = edge + out_a.1 * LOOP;
            vec![(a.0, y), (b.0, y)]
        } else {
            let edge = if out_a.0 < 0. {
                a.0.min(b.0)
            } else {
                a.0.max(b.0)
            };
            let x = edge + out_a.0 * LOOP;
            vec![(x, a.1), (x, b.1)]
        };
        return Some(tidy(a, bends, b));
    }
    // `b` must lie beyond `a`'s side, and `a` beyond `b`'s.
    let ahead = (b.0 - a.0) * out_a.0 + (b.1 - a.1) * out_a.1;
    let behind = (a.0 - b.0) * out_b.0 + (a.1 - b.1) * out_b.1;
    if ahead <= 0. || behind <= 0. {
        return None;
    }
    let bends = match (side_a.is_vertical(), side_b.is_vertical()) {
        (true, true) => {
            let middle = (a.1 + b.1) / 2.;
            vec![(a.0, middle), (b.0, middle)]
        }
        (false, false) => {
            let middle = (a.0 + b.0) / 2.;
            vec![(middle, a.1), (middle, b.1)]
        }
        (true, false) => vec![(a.0, b.1)],
        (false, true) => vec![(b.0, a.1)],
    };
    Some(tidy(a, bends, b))
}

/// The path from `a` through `bends` to `b`. When the two concepts line up,
/// bends fall on the straight line between their neighbours and add nothing:
/// they are left out.
fn tidy(a: Pos, bends: Vec<Pos>, b: Pos) -> Vec<Pos> {
    let points: Vec<Pos> = [a].into_iter().chain(bends).chain([b]).collect();
    let mut path = vec![a];
    for pair in points.windows(2).skip(1) {
        let (here, next) = (pair[0], pair[1]);
        let last = path[path.len() - 1];
        let in_line = |p: Pos, q: Pos, r: Pos| {
            ((p.0 - q.0).abs() < 0.5 && (q.0 - r.0).abs() < 0.5)
                || ((p.1 - q.1).abs() < 0.5 && (q.1 - r.1).abs() < 0.5)
        };
        if distance2(last, here) > 0.25 && !in_line(last, here, next) {
            path.push(here);
        }
    }
    path.push(b);
    path
}

/// Splits a path into the line to stroke and the arrowhead: the points up to
/// where the head starts, the tip, and the direction the head points (a unit
/// vector along the path's last piece). `None` for a path with no length.
fn split_arrow(path: &[Pos]) -> Option<(Vec<Pos>, Pos, Pos)> {
    let &tip = path.last()?;
    let before = path.iter().rev().find(|&&p| distance2(p, tip) > 1e-6)?;
    let length = distance2(*before, tip).sqrt();
    let direction = ((tip.0 - before.0) / length, (tip.1 - before.1) / length);

    // Cut `ARROW` units off the end of the line.
    let mut line = path.to_vec();
    let mut left = ARROW;
    while line.len() > 1 {
        let end = line[line.len() - 1];
        let previous = line[line.len() - 2];
        let piece = distance2(previous, end).sqrt();
        if piece > left {
            let keep = (piece - left) / piece;
            let shortened = (
                previous.0 + (end.0 - previous.0) * keep,
                previous.1 + (end.1 - previous.1) * keep,
            );
            if let Some(last) = line.last_mut() {
                *last = shortened;
            }
            break;
        }
        left -= piece;
        line.pop();
    }
    Some((line, tip, direction))
}

/// Which link handle of `node` a graph-space point is on, if any: the one
/// under the concept starts a requires-link, the one on its `side` a related
/// link.
pub fn handle_at(node: &Node, (x, y): Pos, zoom: f32, side: HandleSide) -> Option<EdgeKind> {
    let reach = HANDLE_R.max(HANDLE_GRAB / zoom);
    let near = |(hx, hy): Pos| (x - hx).powi(2) + (y - hy).powi(2) <= reach * reach;
    if near(handle_center(node.x, node.y)) {
        Some(EdgeKind::Requires)
    } else if near(related_handle_center(node.x, node.y, side)) {
        Some(EdgeKind::Related)
    } else {
        None
    }
}

/// The link a drag that starts on the body of a concept makes, from the
/// modifier keys held: Alt makes a requires-link, Alt and Shift a related
/// link, and without Alt the drag moves the concept as usual.
pub fn link_gesture(alt: bool, shift: bool) -> Option<EdgeKind> {
    match (alt, shift) {
        (false, _) => None,
        (true, false) => Some(EdgeKind::Requires),
        (true, true) => Some(EdgeKind::Related),
    }
}

/// Distance from `p` to the line segment from `a` to `b`.
fn distance_to_segment(p: Pos, a: Pos, b: Pos) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length2 = dx * dx + dy * dy;
    let t = if length2 <= f32::EPSILON {
        0.
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length2).clamp(0., 1.)
    };
    ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
}

/// The link under a graph-space point: within a few pixels of its line.
/// Later links win, as they paint on top. Call after [`hit_test`]: nodes
/// paint over links.
pub fn hit_link(graph: &MapGraph, options: LinkOptions, at: Pos, zoom: f32) -> Option<Uuid> {
    let reach = LINK_GRAB / zoom;
    graph
        .edges()
        .iter()
        .rev()
        .find(|edge| {
            let (Some(a), Some(b)) = (graph.node(edge.from_node), graph.node(edge.to_node)) else {
                return false;
            };
            let path = if edge.kind == EdgeKind::Related {
                vec![node_center(a.x, a.y), node_center(b.x, b.y)]
            } else {
                link_path(options, (a.x, a.y), (b.x, b.y))
            };
            path.windows(2)
                .any(|w| distance_to_segment(at, w[0], w[1]) <= reach)
        })
        .map(|edge| edge.id)
}

/// A link being dragged out of a concept's handle.
pub struct LinkPreview {
    /// Which handle the drag started from.
    pub kind: EdgeKind,
    /// The concept the drag started from: the prerequisite of a requires-link.
    pub from: Uuid,
    /// The pointer, in graph space.
    pub to: Pos,
    /// The concept under the pointer, and whether linking to it is allowed.
    pub target: Option<(Uuid, bool)>,
}

/// What the canvas highlights on top of the map.
pub struct Marks<'a> {
    /// Skill-tree standing per concept; one missing here counts as open.
    pub standings: Rc<HashMap<Uuid, Standing>>,
    /// Concepts with a follow-up card still to clear: drawn with a dot in
    /// the corner. Says nothing about the lock.
    pub shaky: &'a HashSet<Uuid>,
    /// The chance, 0 to 1, of recalling each reviewed concept now: its title
    /// fades with it. One missing here (never reviewed) isn't faded.
    pub recall: &'a HashMap<Uuid, f32>,
    pub hovered: Option<Uuid>,
    /// The selected concepts.
    pub selected: &'a HashSet<Uuid>,
    pub selected_link: Option<Uuid>,
    /// The concepts whose link handles are shown.
    pub handles: Vec<Uuid>,
    /// Which side each concept's related-link handle is on; one missing
    /// here is on the right.
    pub handle_sides: &'a HashMap<Uuid, HandleSide>,
    pub link: Option<LinkPreview>,
    /// Two opposite corners of the selection box being dragged (graph space).
    pub selection_box: Option<(Pos, Pos)>,
    /// The concept whose title is being edited in a field over it: its own
    /// title is left out, or it would show through the field.
    pub renaming: Option<Uuid>,
}

#[derive(Clone, Copy)]
pub struct Colors {
    node: Hsla,
    node_hover: Hsla,
    border: Hsla,
    text: Hsla,
    edge: Hsla,
    accent: Hsla,
    danger: Hsla,
    warning: Hsla,
    background: Hsla,
    /// The canvas is dark: color labels use their lighter shades.
    dark: bool,
}

/// The color of a concept's label band: a mid-saturation hue, lighter on a
/// dark canvas and darker on a light one so it stands out from the canvas
/// and from the concept's own fill. Chosen by eye, not measured.
pub fn tint_color(tint: Tint, dark: bool) -> Hsla {
    let hue = match tint {
        Tint::Red => 0.,
        Tint::Orange => 28.,
        Tint::Yellow => 48.,
        Tint::Green => 130.,
        Tint::Teal => 175.,
        Tint::Blue => 215.,
        Tint::Purple => 270.,
        Tint::Pink => 330.,
    };
    hsla(hue / 360., 0.65, if dark { 0.62 } else { 0.42 }, 1.)
}

/// How much of the text color a concept's outline takes on, mixed into the
/// canvas color. The themes' own `border` is a faint 1.3 to 1.6 : 1 against
/// the canvas (Soft Light the faintest), too weak to read a concept's shape;
/// at this share the outline is 3 : 1 or better in every theme we ship (the
/// WCAG minimum for the edge of an interface part).
const OUTLINE_STRENGTH: f32 = 0.55;

impl Colors {
    pub fn new(theme: &Theme) -> Self {
        Self {
            node: theme.secondary,
            node_hover: theme.secondary_hover,
            border: theme
                .background
                .blend(theme.foreground.opacity(OUTLINE_STRENGTH)),
            text: theme.foreground,
            edge: theme.muted_foreground,
            accent: theme.primary,
            danger: theme.danger,
            warning: theme.warning,
            background: theme.background,
            dark: theme.background.l < 0.5,
        }
    }
}

/// How many links go into one path, at most.
const LINKS_PER_PATH: usize = 128;

/// The corners of an arrowhead whose tip is at `tip` and which points along
/// the unit vector `(ux, uy)`: the tip, then the two back corners, 5 units
/// either side of the line. They always run the same way round, so two heads
/// that overlap in one path add up instead of cancelling out.
fn head_corners(tip: Pos, (ux, uy): Pos) -> [Pos; 3] {
    let base = (tip.0 - ux * ARROW, tip.1 - uy * ARROW);
    let (sx, sy) = (-uy * 5., ux * 5.);
    [tip, (base.0 + sx, base.1 + sy), (base.0 - sx, base.1 - sy)]
}

/// Links of one color and width, painted as a few big paths. Building and
/// painting a path costs about the same however short it is, so a path for
/// each of a thousand links made up most of a frame on a big map.
struct Batch {
    view: Viewport,
    origin: Point<Pixels>,
    /// Stroke width in graph units.
    width: f32,
    lines: PathBuilder,
    heads: PathBuilder,
    has_lines: bool,
    has_heads: bool,
    links: usize,
}

impl Batch {
    fn new(view: Viewport, origin: Point<Pixels>, width: f32) -> Self {
        Self {
            view,
            origin,
            width,
            lines: PathBuilder::stroke(px(width * view.zoom)),
            heads: PathBuilder::fill(),
            has_lines: false,
            has_heads: false,
            links: 0,
        }
    }

    /// A requires-link along `path` (graph space) with an arrowhead at its
    /// last point, pointing the way the path's last piece runs.
    ///
    /// Only what may touch `visible` (graph space) is built: a link can run
    /// far beyond the canvas, and a path's cost grows with its extent.
    fn add_link(&mut self, path: &[Pos], visible: Rect) {
        let Some((line, tip, direction)) = split_arrow(path) else {
            return;
        };
        let (view, origin) = (self.view, self.origin);

        for run in clip_polyline(visible, &line) {
            if let Some((&first, rest)) = run.split_first() {
                self.lines.move_to(view.to_screen(origin, first));
                for &point in rest {
                    self.lines.line_to(view.to_screen(origin, point));
                }
                self.has_lines = true;
            }
        }

        // The head reaches `ARROW` back from its tip and 5 units to the side.
        let reach = ARROW + CULL_MARGIN;
        let head_box = (
            (tip.0 - reach, tip.1 - reach),
            (tip.0 + reach, tip.1 + reach),
        );
        if overlaps(visible, head_box) {
            let [tip, left, right] = head_corners(tip, direction);
            self.heads.move_to(view.to_screen(origin, tip));
            self.heads.line_to(view.to_screen(origin, left));
            self.heads.line_to(view.to_screen(origin, right));
            self.heads.close();
            self.has_heads = true;
        }
        self.links += 1;
    }

    /// A related link: a dashed straight line between two points in graph
    /// space, without an arrowhead.
    ///
    /// Only the dashes that may touch `visible` (graph space) are built: the
    /// rest of a long link is off screen.
    fn add_dashes(&mut self, (from, to): (Pos, Pos), visible: Rect) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = (dx * dx + dy * dy).sqrt();
        if length <= f32::EPSILON {
            return;
        }
        let at = |d: f32| (from.0 + dx * d / length, from.1 + dy * d / length);
        let (view, origin) = (self.view, self.origin);
        for (start, end) in dashes_in_view(visible, from, to, dash_pattern(view.zoom)) {
            self.lines.move_to(view.to_screen(origin, at(start)));
            self.lines.line_to(view.to_screen(origin, at(end)));
            self.has_lines = true;
        }
        self.links += 1;
    }

    fn is_full(&self) -> bool {
        self.links >= LINKS_PER_PATH
    }

    /// Paints what was added in `color`, then starts again empty.
    fn paint(&mut self, color: Hsla, window: &mut Window) {
        let empty = Self::new(self.view, self.origin, self.width);
        let done = std::mem::replace(self, empty);
        if done.has_lines
            && let Ok(path) = done.lines.build()
        {
            window.paint_path(path, color);
        }
        if done.has_heads
            && let Ok(path) = done.heads.build()
        {
            window.paint_path(path, color);
        }
    }
}

/// A [`LinkPreview`] with nodes as indices into [`Scene::positions`].
struct ScenePreview {
    kind: EdgeKind,
    from: usize,
    to: Pos,
    target: Option<(usize, bool)>,
}

/// Everything painting needs, taken from the open map each frame (the paint
/// closure must own its data). The lists that only change when the map is
/// edited are shared with [`SceneCache`], not copied.
pub struct Scene {
    titles: Rc<Vec<SharedString>>,
    positions: Rc<Vec<Pos>>,
    /// `(prerequisite, dependent)` as indices into `positions`; for a related
    /// link, its two ends.
    edges: Rc<Vec<(usize, usize, EdgeKind)>>,
    viewport: Viewport,
    hovered: Option<usize>,
    /// Per node, in `positions` order.
    selected: Vec<bool>,
    /// Per node, in `positions` order.
    states: Rc<Vec<State>>,
    /// Per node, in `positions` order: has a follow-up card to clear.
    shaky: Vec<bool>,
    /// Per node, in `positions` order: its color label.
    tints: Rc<Vec<Option<Tint>>>,
    /// Per node, in `positions` order: how strongly the title is drawn
    /// (1 = fully), from the recall estimate.
    fade: Vec<f32>,
    /// Index into `edges`.
    selected_link: Option<usize>,
    handles: Vec<usize>,
    /// Per node, in `positions` order: the side of its related-link handle.
    handle_sides: Vec<HandleSide>,
    link: Option<ScenePreview>,
    selection_box: Option<(Pos, Pos)>,
    /// Index of the concept being renamed, whose title isn't painted.
    editing: Option<usize>,
    /// How requires-links are drawn.
    options: LinkOptions,
    colors: Colors,
    /// The performance overlay, if it is switched on.
    overlay: Option<Overlay>,
}

/// The parts of a [`Scene`] that depend on the map only, not on how it is
/// viewed (what is selected, hovered or dragged).
struct SceneContent {
    stamp: u64,
    /// A concept's place in the lists.
    index: HashMap<Uuid, usize>,
    titles: Rc<Vec<SharedString>>,
    tints: Rc<Vec<Option<Tint>>>,
    edges: Rc<Vec<(usize, usize, EdgeKind)>>,
    /// The ID of each of `edges`.
    edge_ids: Vec<Uuid>,
}

impl SceneContent {
    fn of(graph: &MapGraph) -> Self {
        let index: HashMap<Uuid, usize> = graph
            .nodes()
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        let mut edges = Vec::with_capacity(graph.edges().len());
        let mut edge_ids = Vec::with_capacity(graph.edges().len());
        for edge in graph.edges() {
            let (Some(&a), Some(&b)) = (index.get(&edge.from_node), index.get(&edge.to_node))
            else {
                continue;
            };
            edges.push((a, b, edge.kind));
            edge_ids.push(edge.id);
        }
        Self {
            stamp: graph.content(),
            index,
            titles: Rc::new(
                graph
                    .nodes()
                    .iter()
                    .map(|n| SharedString::from(n.title.clone()))
                    .collect(),
            ),
            tints: Rc::new(graph.nodes().iter().map(|n| n.color).collect()),
            edges: Rc::new(edges),
            edge_ids,
        }
    }
}

/// What [`Scene::new`] keeps from one frame to the next, so that a redraw
/// that only pans, zooms or hovers doesn't copy the whole map again (about
/// 2 ms for 14,800 concepts). Each part is worked out again when the map's
/// number for it (`MapGraph::content`, `revision`, `structure`) is another.
#[derive(Default)]
pub struct SceneCache {
    content: Option<Rc<SceneContent>>,
    /// `MapGraph::revision` and the positions.
    positions: Option<(u64, Rc<Vec<Pos>>)>,
    states: Option<SceneStates>,
}

/// The state of every concept, with what it was worked out from.
struct SceneStates {
    /// `MapGraph::structure`.
    structure: u64,
    standings: Rc<HashMap<Uuid, Standing>>,
    states: Rc<Vec<State>>,
}

impl SceneCache {
    fn content(&mut self, graph: &MapGraph) -> Rc<SceneContent> {
        match &self.content {
            Some(content) if content.stamp == graph.content() => Rc::clone(content),
            _ => {
                let content = Rc::new(SceneContent::of(graph));
                self.content = Some(Rc::clone(&content));
                content
            }
        }
    }

    fn positions(&mut self, graph: &MapGraph) -> Rc<Vec<Pos>> {
        match &self.positions {
            Some((revision, positions)) if *revision == graph.revision() => Rc::clone(positions),
            _ => {
                let positions: Rc<Vec<Pos>> =
                    Rc::new(graph.nodes().iter().map(|n| (n.x, n.y)).collect());
                self.positions = Some((graph.revision(), Rc::clone(&positions)));
                positions
            }
        }
    }

    /// The state of every concept. The standings are the same `Rc` for as
    /// long as they are current (`OpenMap::standings`), so that tells whether
    /// the states are.
    fn states(
        &mut self,
        graph: &MapGraph,
        standings: &Rc<HashMap<Uuid, Standing>>,
    ) -> Rc<Vec<State>> {
        match &self.states {
            Some(kept)
                if kept.structure == graph.structure()
                    && Rc::ptr_eq(&kept.standings, standings) =>
            {
                Rc::clone(&kept.states)
            }
            _ => {
                let states: Rc<Vec<State>> = Rc::new(
                    graph
                        .nodes()
                        .iter()
                        .map(|n| standings.get(&n.id).map_or(State::Open, |s| s.state))
                        .collect(),
                );
                self.states = Some(SceneStates {
                    structure: graph.structure(),
                    standings: Rc::clone(standings),
                    states: Rc::clone(&states),
                });
                states
            }
        }
    }
}

impl Scene {
    /// The scene of `graph` with `marks` on it. The parts that depend on the
    /// map only come from `cache` when it is current.
    pub fn new(
        graph: &MapGraph,
        cache: &mut SceneCache,
        viewport: Viewport,
        marks: &Marks<'_>,
        options: LinkOptions,
        colors: Colors,
    ) -> Self {
        let content = cache.content(graph);
        let count = content.titles.len();
        // A marked node that no longer exists is just not shown.
        let find = |id: Option<Uuid>| id.and_then(|id| content.index.get(&id).copied());
        let link = marks.link.as_ref().and_then(|link| {
            Some(ScenePreview {
                kind: link.kind,
                from: find(Some(link.from))?,
                to: link.to,
                target: link
                    .target
                    .and_then(|(id, allowed)| Some((find(Some(id))?, allowed))),
            })
        });
        let selected_link = marks
            .selected_link
            .and_then(|id| content.edge_ids.iter().position(|&e| e == id));
        // Only a few concepts are selected, shaky or have a handle side, and
        // the reviewed ones are fewer than all: look those up, not every one.
        let flags = |ids: &HashSet<Uuid>| {
            let mut flags = vec![false; count];
            for &i in ids.iter().filter_map(|id| content.index.get(id)) {
                flags[i] = true;
            }
            flags
        };
        let mut fades = vec![1.; count];
        for (id, &recall) in marks.recall {
            if let Some(&i) = content.index.get(id) {
                fades[i] = fade(recall);
            }
        }
        let mut handle_sides = vec![HandleSide::default(); count];
        for (id, &side) in marks.handle_sides {
            if let Some(&i) = content.index.get(id) {
                handle_sides[i] = side;
            }
        }
        Self {
            titles: Rc::clone(&content.titles),
            positions: cache.positions(graph),
            edges: Rc::clone(&content.edges),
            viewport,
            hovered: find(marks.hovered),
            selected: flags(marks.selected),
            states: cache.states(graph, &marks.standings),
            shaky: flags(marks.shaky),
            fade: fades,
            selected_link,
            handles: marks
                .handles
                .iter()
                .filter_map(|&id| find(Some(id)))
                .collect(),
            tints: Rc::clone(&content.tints),
            handle_sides,
            link,
            selection_box: marks.selection_box,
            editing: find(marks.renaming),
            options,
            colors,
            overlay: None,
        }
    }

    /// Shows the performance overlay over the map (`None`: not shown).
    pub fn with_overlay(mut self, overlay: Option<Overlay>) -> Self {
        self.overlay = overlay;
        self
    }

    /// A requires-link along `path` (graph space) with an arrowhead at its
    /// last point, pointing the way the path's last piece runs.
    fn paint_link(
        &self,
        origin: Point<Pixels>,
        path: &[Pos],
        color: Hsla,
        width: f32,
        visible: Rect,
        window: &mut Window,
    ) {
        let mut batch = Batch::new(self.viewport, origin, width);
        batch.add_link(path, visible);
        batch.paint(color, window);
    }

    /// A related link: a dashed straight line between two points in graph
    /// space, without an arrowhead.
    fn paint_dashed(
        &self,
        origin: Point<Pixels>,
        ends: (Pos, Pos),
        color: Hsla,
        width: f32,
        visible: Rect,
        window: &mut Window,
    ) {
        let mut batch = Batch::new(self.viewport, origin, width);
        batch.add_dashes(ends, visible);
        batch.paint(color, window);
    }

    /// Paints the map (`paint_map`), then the performance overlay if it is on.
    /// With the overlay off nothing is timed.
    pub fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(overlay) = &self.overlay else {
            self.paint_map(bounds, window, cx);
            return;
        };
        let started = std::time::Instant::now();
        let drawn = self.paint_map(bounds, window, cx);
        overlay
            .meter
            .borrow_mut()
            .record(started, started.elapsed());
        self.paint_overlay(overlay, drawn, bounds, window, cx);
    }

    /// The box in the top right corner of the canvas. It is only painted, not
    /// an element, so the pointer goes through it.
    fn paint_overlay(
        &self,
        overlay: &Overlay,
        drawn: Counts,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        const FONT_SIZE: f32 = 12.;
        const LINE_HEIGHT: f32 = 16.;
        const PADDING: f32 = 8.;
        let total = Counts {
            nodes: self.positions.len(),
            links: self.edges.len(),
        };
        let font = window.text_style().font();
        // One line each: `shape_line` doesn't accept line breaks.
        let lines: Vec<_> = overlay
            .lines(drawn, total, self.viewport.zoom)
            .into_iter()
            .map(|line| {
                let text: SharedString = line.replace(['\r', '\n'], " ").into();
                let runs = [TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color: self.colors.text,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }];
                window
                    .text_system()
                    .shape_line(text, px(FONT_SIZE), &runs, None)
            })
            .collect();
        let widest = lines
            .iter()
            .map(|line| f32::from(line.width()))
            .fold(0., f32::max);
        let box_size = size(
            px(widest + 2. * PADDING),
            px(LINE_HEIGHT * lines.len() as f32 + 2. * PADDING),
        );
        let right = bounds.origin.x + bounds.size.width - px(PADDING);
        let corner = point(
            (right - box_size.width).max(bounds.origin.x),
            bounds.origin.y + px(PADDING),
        );
        window.paint_quad(quad(
            Bounds::new(corner, box_size),
            px(6.),
            self.colors.background.opacity(0.9),
            px(1.),
            self.colors.border,
            BorderStyle::Solid,
        ));
        for (i, line) in lines.iter().enumerate() {
            let at = point(
                corner.x + px(PADDING),
                corner.y + px(PADDING + LINE_HEIGHT * i as f32),
            );
            line.paint(at, px(LINE_HEIGHT), TextAlign::Left, None, window, cx)
                .ok();
        }
    }

    /// Paints links, then nodes on top, then the selection box, a link
    /// being dragged and the link handle. An empty map paints nothing.
    /// Returns how many concepts and links were drawn (the rest were off
    /// screen).
    fn paint_map(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> Counts {
        let mut drawn = Counts::default();
        let origin = bounds.origin;
        let view = &self.viewport;
        let z = view.zoom;
        let active = |n: usize| self.hovered == Some(n) || self.selected[n];
        // Only what touches the canvas is painted: on a map of a thousand
        // concepts, most of it is off screen once zoomed in.
        let canvas = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let visible = view.visible(canvas);
        // Links the pointer or the selection touches stand out and are painted
        // last, one by one; the others go into a few big paths.
        let mut ordinary = Batch::new(*view, origin, 1.25);
        let mut highlighted: Vec<(Vec<Pos>, EdgeKind, Hsla, f32)> = Vec::new();

        for (k, &(a, b, kind)) in self.edges.iter().enumerate() {
            let (ax, ay) = self.positions[a];
            let (bx, by) = self.positions[b];
            if !link_in_view(visible, (ax, ay), (bx, by)) {
                continue;
            }
            // The points the link really runs through, now that the cheap
            // test above has let it by.
            let path = if kind == EdgeKind::Related {
                vec![node_center(ax, ay), node_center(bx, by)]
            } else {
                let length = distance2((ax, ay), (bx, by)).sqrt();
                let steps = curve_steps(length, z);
                link_path_steps(self.options, (ax, ay), (bx, by), steps)
            };
            if !path_in_view(visible, &path) {
                continue;
            }
            drawn.links += 1;
            let highlight = if self.selected_link == Some(k) {
                Some((self.colors.accent, 3.))
            } else if active(a) || active(b) {
                Some((self.colors.accent, 2.))
            } else {
                None
            };
            if let Some((color, width)) = highlight {
                highlighted.push((path, kind, color, width));
                continue;
            }
            if kind == EdgeKind::Related {
                ordinary.add_dashes((path[0], path[1]), visible);
            } else {
                ordinary.add_link(&path, visible);
            }
            if ordinary.is_full() {
                ordinary.paint(self.colors.edge, window);
            }
        }
        ordinary.paint(self.colors.edge, window);
        for (path, kind, color, width) in highlighted {
            if kind == EdgeKind::Related {
                self.paint_dashed(origin, (path[0], path[1]), color, width, visible, window);
            } else {
                self.paint_link(origin, &path, color, width, visible, window);
            }
        }

        let font = window.text_style().font();
        let font_size = 14. * z;
        let line_height = font_size * 1.3;
        // GPUI works out where each shape goes in the drawing order by
        // searching the shapes it overlaps, about a microsecond a shape, and a
        // layer is searched once. So a crowded view hands over its concepts in
        // layers. Inside a layer shapes are drawn by kind and not in the order
        // they were painted, which only shows where concepts overlap: a small
        // view is painted shape by shape.
        let count = self.positions.len();
        let layered = self
            .positions
            .iter()
            .filter(|&&at| node_in_view(visible, at))
            .count()
            >= LAYER_MIN_CONCEPTS;

        // A concept's box and its title.
        let mut paint_body = |i: usize, window: &mut Window, cx: &mut App| {
            if !node_in_view(visible, self.positions[i]) {
                return;
            }
            drawn.nodes += 1;
            let node_origin = view.to_screen(origin, self.positions[i]);
            let node_bounds = Bounds::new(node_origin, size(px(NODE_W * z), px(NODE_H * z)));
            // Zoomed out so far that titles are hidden, a color label would be
            // a band under two pixels wide: the box itself takes the color.
            let tint = self.tints[i];
            let zoomed_out = z < MIN_TITLE_ZOOM;
            let background = match tint {
                _ if self.hovered == Some(i) => self.colors.node_hover,
                Some(tint) if zoomed_out => tint_color(tint, self.colors.dark),
                _ => self.colors.node,
            };
            let link_target = self
                .link
                .as_ref()
                .and_then(|link| link.target)
                .filter(|&(target, _)| target == i);
            // A locked concept has a dashed border and muted text, an at-risk
            // one a warning-colored border; selecting or linking wins.
            let state = self.states[i];
            let (border_width, border_color) = match link_target {
                Some((_, true)) => (2., self.colors.accent),
                Some((_, false)) => (2., self.colors.danger),
                None if self.selected[i] => (2., self.colors.accent),
                None if state == State::AtRisk => (2., self.colors.warning),
                None => (1., self.colors.border),
            };
            let border_style =
                if state == State::Locked && link_target.is_none() && !self.selected[i] {
                    BorderStyle::Dashed
                } else {
                    BorderStyle::Solid
                };
            // A locked concept is already dim, and the one under the pointer
            // or selected is being looked at: neither fades with recall.
            let text_color = if state == State::Locked {
                self.colors.edge
            } else if active(i) {
                self.colors.text
            } else {
                self.colors.text.opacity(self.fade[i])
            };
            window.paint_quad(quad(
                node_bounds,
                px(6. * z),
                background,
                px(border_width),
                border_color,
                border_style,
            ));

            // The title field over a concept being renamed draws the text.
            if self.editing == Some(i) {
                return;
            }
            // Too small to read: not worth shaping a thousand titles.
            if z < MIN_TITLE_ZOOM {
                return;
            }

            // One line: imported titles may contain line breaks, which
            // `shape_line` doesn't accept.
            let title: SharedString = self.titles[i].replace(['\r', '\n'], " ").into();
            let run = TextRun {
                len: title.len(),
                font: font.clone(),
                color: text_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = [run];
            let max_width = px((NODE_W - 2. * TITLE_PADDING) * z);
            let mut shaped =
                window
                    .text_system()
                    .shape_line(title.clone(), px(font_size), &runs, None);
            // Shape first and cut only what doesn't fit: the cut is estimated
            // from character widths, which overestimates (as in GPUI's own
            // text element).
            if shaped.width() > max_width {
                let (cut, cut_runs) = cx
                    .text_system()
                    .line_wrapper(font.clone(), px(font_size))
                    .truncate_line(title, max_width, "…", &runs, TruncateFrom::End);
                shaped = window
                    .text_system()
                    .shape_line(cut, px(font_size), &cut_runs, None);
            }
            let text_origin = point(
                px(f32::from(node_origin.x) + (NODE_W * z - f32::from(shaped.width())) / 2.),
                px(f32::from(node_origin.y) + (NODE_H * z - line_height) / 2.),
            );
            shaped
                .paint(
                    text_origin,
                    px(line_height),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
        };
        // A concept's color band and shaky dot, which sit on its box.
        let paint_marks = |i: usize, window: &mut Window| {
            if !node_in_view(visible, self.positions[i]) {
                return;
            }
            let node_origin = view.to_screen(origin, self.positions[i]);
            let tint = self.tints[i];
            let zoomed_out = z < MIN_TITLE_ZOOM;
            // A color label is a band inside the left edge, clear of the
            // outline (which carries the selected, locked and at-risk states).
            if let Some(tint) = tint
                && !zoomed_out
            {
                // 4 units in from the edge and 6 down, so it clears the
                // 8-unit title padding and the rounded corners.
                let width = 4. * z;
                let color = tint_color(tint, self.colors.dark);
                window.paint_quad(quad(
                    Bounds::new(
                        point(node_origin.x + px(4. * z), node_origin.y + px(6. * z)),
                        size(px(width), px((NODE_H - 12.) * z)),
                    ),
                    px(width / 2.),
                    color,
                    px(0.),
                    color,
                    BorderStyle::Solid,
                ));
            }

            // A shaky concept has a dot in its top right corner.
            if self.shaky[i] {
                let (dot, inset) = (7. * z, 7. * z);
                let centre = point(
                    px(f32::from(node_origin.x) + NODE_W * z - inset),
                    px(f32::from(node_origin.y) + inset),
                );
                window.paint_quad(quad(
                    Bounds::new(
                        point(centre.x - px(dot / 2.), centre.y - px(dot / 2.)),
                        size(px(dot), px(dot)),
                    ),
                    px(dot / 2.),
                    self.colors.warning,
                    px(0.),
                    self.colors.warning,
                    BorderStyle::Solid,
                ));
            }
        };
        // Selected concepts last, so a dragged one stays on top; `hit_test`
        // uses the same order. The marks go in a layer of their own above the
        // boxes, so they can't end up under a box.
        for selected in [false, true] {
            let members = || (0..count).filter(move |&i| self.selected[i] == selected);
            if layered {
                window.paint_layer(|window| {
                    for i in members() {
                        paint_body(i, window, cx);
                    }
                });
                window.paint_layer(|window| {
                    for i in members() {
                        paint_marks(i, window);
                    }
                });
            } else {
                for i in members() {
                    paint_body(i, window, cx);
                    paint_marks(i, window);
                }
            }
        }

        // The selection box, see-through so the concepts it touches show.
        if let Some((a, b)) = self.selection_box {
            let top_left = view.to_screen(origin, (a.0.min(b.0), a.1.min(b.1)));
            let bottom_right = view.to_screen(origin, (a.0.max(b.0), a.1.max(b.1)));
            window.paint_quad(quad(
                Bounds::from_corners(top_left, bottom_right),
                px(0.),
                self.colors.accent.opacity(0.12),
                px(1.),
                self.colors.accent,
                BorderStyle::Solid,
            ));
        }

        // A link being dragged: snaps to an allowed target, red over a
        // refused one, otherwise follows the pointer.
        if let Some(link) = &self.link {
            let from = self.positions[link.from];
            let related = link.kind == EdgeKind::Related;
            let color = match link.target {
                Some((_, true)) => self.colors.accent,
                Some((_, false)) => self.colors.danger,
                None => self.colors.edge,
            };
            if related {
                let end = match link.target {
                    Some((target, true)) => {
                        let (tx, ty) = self.positions[target];
                        node_center(tx, ty)
                    }
                    _ => link.to,
                };
                // From the side of the concept nearest to where it is going.
                let start = nearest_side(LinkEnds::Anywhere, true, from, end).0;
                self.paint_dashed(origin, (start, end), color, 2., visible, window);
            } else {
                // Over an allowed target it shows the link as it will be
                // drawn; otherwise it follows the pointer, in a straight
                // line from the side of the concept nearest to it.
                let path = match link.target {
                    Some((target, true)) => link_path(self.options, from, self.positions[target]),
                    _ => vec![
                        nearest_side(self.options.ends, true, from, link.to).0,
                        link.to,
                    ],
                };
                self.paint_link(origin, &path, color, 2., visible, window);
            }
        }

        // The handles to drag links from; while linking, only the one the
        // drag started from. The one under a concept (accent color) makes a
        // requires-link, the muted one on a side a related link.
        let handles: Vec<(usize, EdgeKind)> = match &self.link {
            Some(link) => vec![(link.from, link.kind)],
            None => self
                .handles
                .iter()
                .flat_map(|&n| [(n, EdgeKind::Requires), (n, EdgeKind::Related)])
                .collect(),
        };
        for (n, kind) in handles {
            let (nx, ny) = self.positions[n];
            let r = HANDLE_R * z;
            let (at, fill) = match kind {
                EdgeKind::Requires => (handle_center(nx, ny), self.colors.accent),
                EdgeKind::Related => (
                    related_handle_center(nx, ny, self.handle_sides[n]),
                    self.colors.edge,
                ),
            };
            let centre = view.to_screen(origin, at);
            let corner = point(centre.x - px(r), centre.y - px(r));
            window.paint_quad(quad(
                Bounds::new(corner, size(px(2. * r), px(2. * r))),
                px(r),
                fill,
                px(1.5),
                self.colors.background,
                BorderStyle::Solid,
            ));
        }
        drawn
    }
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: that would bring in gpui's own `test` macro (through
    // `gpui_kit::*`), which then takes the place of `#[test]`.
    use super::{
        FADE_FLOOR, FADE_FULL_AT, HandleSide, LOOP, LinkEnds, LinkOptions, LinkStyle, NODE_H,
        NODE_W, Pos, Side, Viewport, anchors, clip_polyline, curve_steps, dash_pattern,
        dashes_in_view, fade, handle_at, head_corners, link_gesture, link_in_view, link_path,
        link_path_steps, node_in_view, path_in_view, split_arrow, tint_color,
    };
    use nella_core::model::{EdgeKind, MapGraph, Node, Tint};

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn every_color_label_has_its_own_shade_in_light_and_dark() {
        for dark in [false, true] {
            let shades: Vec<_> = Tint::ALL.iter().map(|&t| tint_color(t, dark)).collect();
            for (i, a) in shades.iter().enumerate() {
                for b in &shades[i + 1..] {
                    assert!((a.h - b.h).abs() > 0.02, "two colors share a hue");
                }
            }
        }
    }

    fn concept_at_origin() -> Node {
        let mut graph = MapGraph::new("Test");
        let id = graph.add_node("A", 0., 0.);
        graph.node(id).unwrap().clone()
    }

    #[test]
    fn the_related_handle_goes_to_the_side_the_pointer_is_nearer_to() {
        let node = concept_at_origin();
        let y = NODE_H / 2.;
        assert_eq!(HandleSide::nearest(&node, (10., y)), HandleSide::Left);
        assert_eq!(
            HandleSide::nearest(&node, (NODE_W - 10., y)),
            HandleSide::Right
        );
        // Outside the concept the same rule holds.
        assert_eq!(HandleSide::nearest(&node, (-20., y)), HandleSide::Left);
        assert_eq!(
            HandleSide::nearest(&node, (NODE_W + 20., y)),
            HandleSide::Right
        );
    }

    #[test]
    fn the_related_handle_can_be_grabbed_only_on_its_own_side() {
        let node = concept_at_origin();
        let y = NODE_H / 2.;
        let left = (0., y);
        let right = (NODE_W, y);
        assert_eq!(
            handle_at(&node, left, 1., HandleSide::Left),
            Some(EdgeKind::Related)
        );
        assert_eq!(handle_at(&node, left, 1., HandleSide::Right), None);
        assert_eq!(
            handle_at(&node, right, 1., HandleSide::Right),
            Some(EdgeKind::Related)
        );
        assert_eq!(handle_at(&node, right, 1., HandleSide::Left), None);
        // The requires handle under the concept doesn't depend on the side.
        let bottom = (NODE_W / 2., NODE_H);
        assert_eq!(
            handle_at(&node, bottom, 1., HandleSide::Left),
            Some(EdgeKind::Requires)
        );
    }

    #[test]
    fn a_title_fades_from_full_at_certain_recall_to_the_floor() {
        assert!(near(fade(1.), 1.));
        assert!(near(fade(FADE_FULL_AT), FADE_FLOOR));
        // Halfway between the two ends of the range.
        assert!(near(fade((1. + FADE_FULL_AT) / 2.), (1. + FADE_FLOOR) / 2.));
    }

    #[test]
    fn a_concept_that_has_just_come_due_looks_different_from_a_fresh_one() {
        // Recall is about 90% at the due time with the default retention.
        assert!(fade(0.95) - fade(0.9) > 0.1);
        assert!(fade(1.) - fade(0.95) > 0.1);
    }

    #[test]
    fn recall_outside_the_range_is_cut_to_it_and_nonsense_is_not_faded() {
        assert!(near(fade(1.2), 1.));
        assert!(near(fade(0.), FADE_FLOOR));
        assert!(near(fade(-3.), FADE_FLOOR));
        assert!(near(fade(f32::NAN), 1.));
    }

    #[test]
    fn a_lower_recall_never_looks_stronger() {
        let mut last = 0.;
        for step in 0..=100 {
            let now = fade(step as f32 / 100.);
            assert!(now >= last);
            last = now;
        }
    }

    fn same(a: Pos, b: Pos) -> bool {
        near(a.0, b.0) && near(a.1, b.1)
    }

    fn options(style: LinkStyle) -> LinkOptions {
        LinkOptions {
            style,
            ends: LinkEnds::Anywhere,
        }
    }

    #[test]
    fn a_dependent_straight_below_is_joined_bottom_to_top() {
        let ((from, side), (to, other)) = anchors(LinkEnds::Anywhere, (0., 0.), (0., 100.));
        assert!(same(from, (NODE_W / 2., NODE_H)));
        assert!(same(to, (NODE_W / 2., 100.)));
        assert_eq!((side, other), (Side::Bottom, Side::Top));
    }

    #[test]
    fn a_dependent_straight_above_is_joined_top_to_bottom() {
        let ((from, side), (to, other)) = anchors(LinkEnds::Anywhere, (0., 0.), (0., -100.));
        assert!(same(from, (NODE_W / 2., 0.)));
        assert!(same(to, (NODE_W / 2., -100. + NODE_H)));
        assert_eq!((side, other), (Side::Top, Side::Bottom));
    }

    #[test]
    fn a_dependent_beside_is_joined_right_to_left() {
        // A little lower, too: the sides still lie closest together.
        let ((from, side), (to, other)) = anchors(LinkEnds::Anywhere, (0., 0.), (200., 40.));
        assert!(same(from, (NODE_W, NODE_H / 2.)));
        assert!(same(to, (200., 40. + NODE_H / 2.)));
        assert_eq!((side, other), (Side::Right, Side::Left));
    }

    #[test]
    fn every_style_runs_from_the_prerequisite_to_the_dependent() {
        for style in [LinkStyle::Straight, LinkStyle::Curved, LinkStyle::Boxy] {
            for to in [
                (0., 100.),
                (0., -100.),
                (200., 40.),
                (-250., 90.),
                (90., 70.),
            ] {
                let ((start, _), (tip, _)) = anchors(LinkEnds::Anywhere, (0., 0.), to);
                let path = link_path(options(style), (0., 0.), to);
                assert!(same(path[0], start), "{style:?} to {to:?}");
                assert!(same(*path.last().unwrap(), tip), "{style:?} to {to:?}");
            }
        }
    }

    #[test]
    fn a_boxy_link_only_runs_across_and_down() {
        for to in [
            (0., 100.),
            (0., -100.),
            (200., 40.),
            (-250., 90.),
            (90., 70.),
        ] {
            let path = link_path(options(LinkStyle::Boxy), (0., 0.), to);
            for w in path.windows(2) {
                assert!(
                    near(w[0].0, w[1].0) || near(w[0].1, w[1].1),
                    "a slanted piece going to {to:?}: {path:?}"
                );
            }
        }
    }

    #[test]
    fn a_boxy_link_below_and_aside_bends_twice_halfway() {
        // Bottom to top, 30 across: down to the middle, across, down.
        let path = link_path(options(LinkStyle::Boxy), (0., 0.), (30., 100.));
        assert_eq!(path.len(), 4);
        let middle = (NODE_H + 100.) / 2.;
        assert!(same(path[1], (NODE_W / 2., middle)));
        assert!(same(path[2], (30. + NODE_W / 2., middle)));
    }

    #[test]
    fn a_boxy_link_between_concepts_that_line_up_is_one_straight_piece() {
        let path = link_path(options(LinkStyle::Boxy), (0., 0.), (0., 100.));
        assert_eq!(path.len(), 2);
    }

    #[test]
    fn the_line_stops_short_of_the_arrowhead_which_points_along_it() {
        let (line, tip, direction) = split_arrow(&[(0., 0.), (100., 0.)]).unwrap();
        assert!(same(tip, (100., 0.)));
        assert!(same(direction, (1., 0.)));
        assert!(same(*line.last().unwrap(), (100. - super::ARROW, 0.)));
        // A bent path is cut on its last piece.
        let (line, _, direction) = split_arrow(&[(0., 0.), (0., 50.), (50., 50.)]).unwrap();
        assert!(same(direction, (1., 0.)));
        assert!(same(*line.last().unwrap(), (50. - super::ARROW, 50.)));
        // A path with no length has no arrow.
        assert!(split_arrow(&[(5., 5.), (5., 5.)]).is_none());
    }

    #[test]
    fn top_and_bottom_only_never_uses_a_side() {
        // Beside, a little lower: with any side it is right to left.
        let ((from, side), (to, other)) = anchors(LinkEnds::TopBottom, (0., 0.), (200., 40.));
        assert_eq!((side, other), (Side::Bottom, Side::Top));
        assert!(same(from, (NODE_W / 2., NODE_H)));
        assert!(same(to, (200. + NODE_W / 2., 40.)));
    }

    #[test]
    fn sides_only_never_uses_the_top_or_bottom() {
        let ((from, side), (to, other)) = anchors(LinkEnds::Sides, (0., 0.), (0., 100.));
        assert_eq!((side, other), (Side::Left, Side::Left));
        assert!(same(from, (0., NODE_H / 2.)));
        assert!(same(to, (0., 100. + NODE_H / 2.)));
    }

    #[test]
    fn bottom_to_top_always_leaves_the_bottom_and_enters_the_top() {
        for to in [(0., 100.), (0., -100.), (200., 40.), (-250., 90.)] {
            let ((_, side), (_, other)) = anchors(LinkEnds::BottomToTop, (0., 0.), to);
            assert_eq!((side, other), (Side::Bottom, Side::Top), "to {to:?}");
        }
    }

    #[test]
    fn a_boxy_link_on_the_same_side_goes_round_in_a_c() {
        let path = link_path(
            LinkOptions {
                style: LinkStyle::Boxy,
                ends: LinkEnds::Sides,
            },
            (0., 0.),
            (0., 100.),
        );
        assert_eq!(path.len(), 4);
        assert!(same(path[1], (-LOOP, NODE_H / 2.)));
        assert!(same(path[2], (-LOOP, 100. + NODE_H / 2.)));
        // The arrow comes in from the left, into the left side.
        assert!(same(path[3], (0., 100. + NODE_H / 2.)));
    }

    #[test]
    fn alt_drags_a_link_from_a_concept_and_alt_shift_a_related_one() {
        assert_eq!(link_gesture(false, false), None);
        assert_eq!(link_gesture(false, true), None);
        assert_eq!(link_gesture(true, false), Some(EdgeKind::Requires));
        assert_eq!(link_gesture(true, true), Some(EdgeKind::Related));
    }

    #[test]
    fn fit_shows_all_of_a_big_map_in_the_middle() {
        // 4,000 x 1,000 units on a 800 x 600 canvas: the width decides.
        let content = ((100., 50.), (4_100., 1_050.));
        let view = Viewport::fit(content, (800., 600.));
        assert!(near(view.zoom, 720. / 4_000.));
        let ((left, top), (right, bottom)) = view.visible((800., 600.));
        assert!(left <= 100. && right >= 4_100. && top <= 50. && bottom >= 1_050.);
        // The map is centred: the same room on both sides.
        // (Graph units run to the thousands, so f32 rounding is above `near`.)
        assert!((100. - left - (right - 4_100.)).abs() < 1e-2);
        assert!((50. - top - (bottom - 1_050.)).abs() < 1e-2);
    }

    #[test]
    fn fit_does_not_blow_a_small_map_up() {
        let view = Viewport::fit(((0., 0.), (200., 100.)), (800., 600.));
        assert!(near(view.zoom, 1.));
        // Centred: 300 px left of it, 250 above.
        assert!(near(view.pan.0, 300.) && near(view.pan.1, 250.));
    }

    #[test]
    fn fit_keeps_the_zoom_floor_on_a_tiny_canvas_or_a_huge_map() {
        let huge = ((0., 0.), (1e7, 1e7));
        assert!(near(
            Viewport::fit(huge, (800., 600.)).zoom,
            super::MIN_ZOOM
        ));
        assert!(near(
            Viewport::fit(((0., 0.), (200., 100.)), (50., 50.)).zoom,
            super::MIN_ZOOM
        ));
    }

    #[test]
    fn the_visible_part_follows_the_pan_and_the_zoom() {
        let view = Viewport {
            pan: (40., 20.),
            zoom: 2.,
        };
        // A canvas of 400 x 200 pixels shows graph x from -20 to 180, y from
        // -10 to 90.
        assert_eq!(view.visible((400., 200.)), ((-20., -10.), (180., 90.)));
    }

    #[test]
    fn a_concept_is_painted_only_if_it_touches_the_view() {
        let view = ((0., 0.), (500., 300.));
        assert!(node_in_view(view, (10., 10.)));
        // Cut by the right edge, and by the top-left corner.
        assert!(node_in_view(view, (450., 100.)));
        assert!(node_in_view(view, (-NODE_W + 1., -NODE_H + 1.)));
        assert!(!node_in_view(view, (600., 100.)));
        assert!(!node_in_view(view, (100., -200.)));
        assert!(!node_in_view(view, (100., 400.)));
        assert!(!node_in_view(view, (-300., 100.)));
    }

    #[test]
    fn a_link_across_the_view_is_painted_though_both_ends_are_off_screen() {
        let view = ((0., 0.), (500., 300.));
        assert!(link_in_view(view, (-600., 100.), (1100., 120.)));
        assert!(!link_in_view(view, (-600., 2000.), (1100., 2020.)));
        assert!(!link_in_view(view, (800., 0.), (900., 100.)));
        // A long link below the view is kept while a curve could still swing
        // up into it (the margin is 0.4 of the link's length).
        assert!(link_in_view(view, (-600., 900.), (1100., 920.)));
    }

    #[test]
    fn a_link_in_view_is_never_culled_whatever_its_shape() {
        // Wherever a link's path puts a point, a view that holds just that
        // point must keep the link.
        let ends = [
            LinkEnds::Anywhere,
            LinkEnds::TopBottom,
            LinkEnds::Sides,
            LinkEnds::BottomToTop,
        ];
        let styles = [LinkStyle::Straight, LinkStyle::Curved, LinkStyle::Boxy];
        let offsets = [
            (0., 0.),
            (0., 100.),
            (300., 0.),
            (-300., 20.),
            (50., -400.),
            (-900., -600.),
            (700., 500.),
            (10., 10.),
        ];
        for ends in ends {
            for style in styles {
                for to in offsets {
                    let options = LinkOptions { style, ends };
                    for point in link_path(options, (0., 0.), to) {
                        assert!(
                            link_in_view((point, point), (0., 0.), to),
                            "{style:?} {ends:?} to {to:?}, point {point:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_link_is_painted_only_if_its_own_path_touches_the_view() {
        let view = ((0., 0.), (500., 300.));
        // Both ends off screen, the line across it.
        assert!(path_in_view(view, &[(-100., 100.), (700., 120.)]));
        // A bend that dips into the view.
        assert!(path_in_view(
            view,
            &[(-100., -100.), (-100., 100.), (50., 100.)]
        ));
        // Nowhere near it, though the conservative box (which allows for a
        // curve's swing) would have kept it.
        assert!(!path_in_view(view, &[(-600., 900.), (1100., 920.)]));
        assert!(!path_in_view(view, &[(800., 0.), (900., 100.)]));
        assert!(!path_in_view(view, &[]));
    }

    #[test]
    fn a_diagonal_link_that_misses_the_view_is_not_painted_though_its_box_covers_it() {
        let view = ((0., 0.), (500., 300.));
        // x + y = 900 passes about 70 units beyond the view's far corner
        // (500, 300), but the box round the link holds the whole view.
        assert!(!path_in_view(view, &[(-100., 1000.), (1000., -100.)]));
        // x + y = 700 cuts through the corner.
        assert!(path_in_view(view, &[(-100., 800.), (800., -100.)]));
        // A piece that stops just short of the view is kept for the margin.
        assert!(path_in_view(view, &[(-60., 100.), (-4., 100.)]));
        assert!(!path_in_view(view, &[(-60., 100.), (-20., 100.)]));
        // One that runs along a side, outside or inside it.
        assert!(!path_in_view(view, &[(-50., -50.), (-50., 400.)]));
        assert!(path_in_view(view, &[(250., -50.), (250., 400.)]));
    }

    #[test]
    fn dashes_keep_their_size_on_screen_when_zoomed_out() {
        // At 100% and above they are 10 units long with a gap of 6.
        assert_eq!(dash_pattern(1.), (10., 6.));
        assert_eq!(dash_pattern(3.), (10., 6.));
        // Below that they grow in graph units, so they stay 10 and 6 pixels.
        assert_eq!(dash_pattern(0.5), (20., 12.));
        assert_eq!(dash_pattern(0.25), (40., 24.));
    }

    /// Whether two points are within a hundredth of a unit of each other (the
    /// clipped points of a long line carry rounding of that size).
    fn close(a: Pos, b: Pos) -> bool {
        (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01
    }

    #[test]
    fn a_polyline_inside_the_view_is_kept_whole() {
        let view = ((0., 0.), (100., 100.));
        let points = [(10., 10.), (50., 90.), (90., 20.)];
        assert_eq!(clip_polyline(view, &points), vec![points.to_vec()]);
    }

    #[test]
    fn a_long_line_is_cut_at_the_edges_of_the_view() {
        let view = ((0., 0.), (100., 100.));
        let runs = clip_polyline(view, &[(-5_000., 50.), (5_000., 50.)]);
        // The cut falls `CULL_MARGIN` (8 units) outside the view on each side.
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].len(), 2);
        assert!(close(runs[0][0], (-8., 50.)), "{:?}", runs[0][0]);
        assert!(close(runs[0][1], (108., 50.)), "{:?}", runs[0][1]);
    }

    #[test]
    fn a_polyline_crossing_the_edge_stays_one_run() {
        let view = ((0., 0.), (100., 100.));
        let runs = clip_polyline(view, &[(-50., 50.), (50., 50.), (150., 50.)]);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].len(), 3);
        assert!(close(runs[0][0], (-8., 50.)));
        assert!(close(runs[0][1], (50., 50.)));
        assert!(close(runs[0][2], (108., 50.)));
    }

    #[test]
    fn a_polyline_that_leaves_the_view_and_comes_back_is_two_runs() {
        let view = ((0., 0.), (100., 100.));
        // Down out of the view, across far below it, and back up.
        let runs = clip_polyline(
            view,
            &[(20., 50.), (20., 5_000.), (80., 5_000.), (80., 50.)],
        );
        assert_eq!(runs.len(), 2);
        assert!(close(runs[0][0], (20., 50.)));
        assert!(close(*runs[0].last().unwrap(), (20., 108.)));
        assert!(close(runs[1][0], (80., 108.)));
        assert!(close(*runs[1].last().unwrap(), (80., 50.)));
    }

    #[test]
    fn a_polyline_that_misses_the_view_has_no_runs() {
        let view = ((0., 0.), (100., 100.));
        assert!(clip_polyline(view, &[(200., 200.), (5_000., 300.)]).is_empty());
        assert!(clip_polyline(view, &[(50., 50.)]).is_empty());
        assert!(clip_polyline(view, &[]).is_empty());
    }

    #[test]
    fn a_line_inside_the_view_keeps_all_its_dashes() {
        let view = ((0., 0.), (1000., 1000.));
        let dashes: Vec<_> = dashes_in_view(view, (0., 0.), (95., 0.), (6., 4.)).collect();
        // One every 10 units, the last cut short where the line ends.
        assert_eq!(dashes.len(), 10);
        assert_eq!(dashes[0], (0., 6.));
        assert_eq!(dashes[9], (90., 95.));
    }

    #[test]
    fn a_long_line_is_dashed_only_where_it_crosses_the_view() {
        let view = ((0., 0.), (100., 100.));
        let dashes: Vec<_> =
            dashes_in_view(view, (-50_000., 50.), (50_000., 50.), (6., 4.)).collect();
        // The view and its margin are 116 units wide: about a dozen dashes,
        // not ten thousand.
        assert!((11..=13).contains(&dashes.len()), "{} dashes", dashes.len());
        // They sit where they would with the whole line dashed: a whole
        // number of periods from its start.
        for &(start, _) in &dashes {
            assert_eq!(start % 10., 0.);
        }
        // The one that reaches into the view from outside is kept.
        let at_left_edge = 50_000. - 8.;
        assert!(dashes[0].0 <= at_left_edge && dashes[0].1 >= at_left_edge - 10.);
    }

    #[test]
    fn clipping_a_slanted_line_drops_only_dashes_off_screen() {
        let (from, to) = ((-3_000., -2_000.), (4_000., 3_000.));
        let pattern = (6., 4.);
        let view = ((0., 0.), (500., 400.));
        let everywhere = ((-1e6, -1e6), (1e6, 1e6));
        let all: Vec<_> = dashes_in_view(everywhere, from, to, pattern).collect();
        let shown: Vec<_> = dashes_in_view(view, from, to, pattern).collect();
        assert!(shown.len() < all.len() / 10);
        // Every dash shown is one of the whole line's own.
        for dash in &shown {
            assert!(all.contains(dash));
        }
        // Every dash of the whole line that lies in the view is shown.
        let length = ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt();
        let at = |d: f32| {
            (
                from.0 + (to.0 - from.0) * d / length,
                from.1 + (to.1 - from.1) * d / length,
            )
        };
        let inside = |(x, y): Pos| (0. ..=500.).contains(&x) && (0. ..=400.).contains(&y);
        for &(start, end) in &all {
            if inside(at(start)) && inside(at(end)) {
                assert!(shown.contains(&(start, end)), "{start}..{end} missing");
            }
        }
        assert!(shown.iter().any(|&(start, _)| inside(at(start))));
    }

    #[test]
    fn a_line_that_misses_the_view_or_has_no_length_has_no_dashes() {
        let view = ((0., 0.), (100., 100.));
        let pattern = (6., 4.);
        assert_eq!(
            dashes_in_view(view, (200., 200.), (5_000., 300.), pattern).count(),
            0
        );
        assert_eq!(dashes_in_view(view, (5., 5.), (5., 5.), pattern).count(), 0);
    }

    #[test]
    fn a_curve_cut_into_fewer_pieces_keeps_its_ends() {
        let options = LinkOptions {
            style: LinkStyle::Curved,
            ends: LinkEnds::Anywhere,
        };
        let full = link_path(options, (0., 0.), (300., 200.));
        let few = link_path_steps(options, (0., 0.), (300., 200.), 8);
        assert_eq!((full.len(), few.len()), (33, 9));
        assert!(same(full[0], few[0]));
        assert!(same(full[32], few[8]));
    }

    #[test]
    fn a_curve_gets_a_piece_per_twelve_pixels_between_eight_and_thirty_two() {
        assert_eq!(curve_steps(300., 0.25), 8);
        assert_eq!(curve_steps(300., 1.), 25);
        assert_eq!(curve_steps(300., 3.), 32);
        assert_eq!(curve_steps(10., 1.), 8);
    }

    #[test]
    fn every_arrowhead_runs_the_same_way_round_and_has_its_tip_where_asked() {
        // Heads that overlap in one path must not cancel out, so whatever
        // way the link points, its corners go round in the same direction.
        for degrees in (0..360).step_by(15) {
            let angle = (degrees as f32).to_radians();
            let direction = (angle.cos(), angle.sin());
            let tip = (100., 50.);
            let [first, second, third] = head_corners(tip, direction);
            assert_eq!(first, tip);
            let (a, b) = (
                (second.0 - first.0, second.1 - first.1),
                (third.0 - first.0, third.1 - first.1),
            );
            let cross = a.0 * b.1 - a.1 * b.0;
            assert!((cross - 80.).abs() < 1e-2, "{degrees} degrees: {cross}");
        }
    }
}
