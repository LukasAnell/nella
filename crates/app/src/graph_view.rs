//! The open map's canvas: pan and zoom, hit-testing and painting. Follows
//! spike 2 (`examples/spike2.rs`): one custom-painted canvas, no element per
//! node. Event handling lives in the editor, which owns the map.

use std::collections::HashMap;

use gpui_kit::component::Theme;
use gpui_kit::*;
use nella_core::Uuid;
/// A point in graph space (unzoomed, unpanned), as stored on nodes.
pub use nella_core::layout::Pos;
use nella_core::model::{MapGraph, Node};

/// Node size in graph units; the same as `layout::Spacing::default()`.
pub const NODE_W: f32 = 140.;
pub const NODE_H: f32 = 36.;
const ARROW: f32 = 8.;
/// Radius of the link handle on a hovered concept, in graph units.
const HANDLE_R: f32 = 5.;
/// The handle can be grabbed this far from its centre, in pixels, so it
/// stays easy to hit when zoomed out.
const HANDLE_GRAB: f32 = 8.;
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 3.;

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

/// Topmost node under a graph-space point (later nodes paint on top).
pub fn hit_test(graph: &MapGraph, (x, y): Pos) -> Option<Uuid> {
    graph
        .nodes()
        .iter()
        .rev()
        .find(|n| x >= n.x && x <= n.x + NODE_W && y >= n.y && y <= n.y + NODE_H)
        .map(|n| n.id)
}

/// Where a concept's link handle sits: the middle of its bottom edge, where
/// its outgoing links start.
fn handle_center(x: f32, y: f32) -> Pos {
    (x + NODE_W / 2., y + NODE_H)
}

/// Where links into a concept end: the middle of its top edge.
fn top_center(x: f32, y: f32) -> Pos {
    (x + NODE_W / 2., y)
}

/// Whether a graph-space point is on the link handle of `node`.
pub fn on_handle(node: &Node, (x, y): Pos, zoom: f32) -> bool {
    let (hx, hy) = handle_center(node.x, node.y);
    let reach = HANDLE_R.max(HANDLE_GRAB / zoom);
    (x - hx).powi(2) + (y - hy).powi(2) <= reach * reach
}

/// A link being dragged out of a concept's handle.
pub struct LinkPreview {
    /// The prerequisite the drag started from.
    pub from: Uuid,
    /// The pointer, in graph space.
    pub to: Pos,
    /// The concept under the pointer, and whether linking to it is allowed.
    pub target: Option<(Uuid, bool)>,
}

/// What the canvas highlights on top of the map.
pub struct Marks {
    pub hovered: Option<Uuid>,
    pub selected: Option<Uuid>,
    /// The concept whose link handle is shown.
    pub handle: Option<Uuid>,
    pub link: Option<LinkPreview>,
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
    background: Hsla,
}

impl Colors {
    pub fn new(theme: &Theme) -> Self {
        Self {
            node: theme.secondary,
            node_hover: theme.secondary_hover,
            border: theme.border,
            text: theme.foreground,
            edge: theme.muted_foreground,
            accent: theme.primary,
            danger: theme.danger,
            background: theme.background,
        }
    }
}

/// A [`LinkPreview`] with nodes as indices into [`Scene::positions`].
struct ScenePreview {
    from: usize,
    to: Pos,
    target: Option<(usize, bool)>,
}

/// Everything painting needs, copied out of the open map each frame (the
/// paint closure must own its data).
pub struct Scene {
    titles: Vec<SharedString>,
    positions: Vec<Pos>,
    /// `(prerequisite, dependent)` as indices into `positions`.
    edges: Vec<(usize, usize)>,
    viewport: Viewport,
    hovered: Option<usize>,
    selected: Option<usize>,
    handle: Option<usize>,
    link: Option<ScenePreview>,
    colors: Colors,
}

impl Scene {
    pub fn new(graph: &MapGraph, viewport: Viewport, marks: &Marks, colors: Colors) -> Self {
        let index: HashMap<Uuid, usize> = graph
            .nodes()
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        // A marked node that no longer exists is just not shown.
        let find = |id: Option<Uuid>| id.and_then(|id| index.get(&id).copied());
        let link = marks.link.as_ref().and_then(|link| {
            Some(ScenePreview {
                from: find(Some(link.from))?,
                to: link.to,
                target: link
                    .target
                    .and_then(|(id, allowed)| Some((find(Some(id))?, allowed))),
            })
        });
        Self {
            titles: graph
                .nodes()
                .iter()
                .map(|n| SharedString::from(n.title.clone()))
                .collect(),
            positions: graph.nodes().iter().map(|n| (n.x, n.y)).collect(),
            edges: graph
                .edges()
                .iter()
                .filter_map(|e| Some((*index.get(&e.from_node)?, *index.get(&e.to_node)?)))
                .collect(),
            viewport,
            hovered: find(marks.hovered),
            selected: find(marks.selected),
            handle: find(marks.handle),
            link,
            colors,
        }
    }

    /// A link curving down from `from` (bottom of the prerequisite) to an
    /// arrow tip at `to` (top of the dependent), both in graph space.
    fn paint_link(
        &self,
        origin: Point<Pixels>,
        (from, to): (Pos, Pos),
        color: Hsla,
        width: f32,
        window: &mut Window,
    ) {
        let view = self.viewport;
        let tip = (to.0, to.1 - ARROW);
        let bend = ((tip.1 - from.1).abs() / 2.).max(20.);

        let mut line = PathBuilder::stroke(px(width * view.zoom));
        line.move_to(view.to_screen(origin, from));
        line.cubic_bezier_to(
            view.to_screen(origin, tip),
            view.to_screen(origin, (from.0, from.1 + bend)),
            view.to_screen(origin, (tip.0, tip.1 - bend)),
        );
        if let Ok(path) = line.build() {
            window.paint_path(path, color);
        }

        let mut head = PathBuilder::fill();
        head.move_to(view.to_screen(origin, to));
        head.line_to(view.to_screen(origin, (to.0 - 5., tip.1)));
        head.line_to(view.to_screen(origin, (to.0 + 5., tip.1)));
        head.close();
        if let Ok(path) = head.build() {
            window.paint_path(path, color);
        }
    }

    /// Paints links, then nodes on top, then the link handle and a link
    /// being dragged. An empty map paints nothing.
    pub fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let origin = bounds.origin;
        let view = &self.viewport;
        let z = view.zoom;
        let active = |n: usize| self.hovered == Some(n) || self.selected == Some(n);

        for &(a, b) in &self.edges {
            let (ax, ay) = self.positions[a];
            let (bx, by) = self.positions[b];
            let highlighted = active(a) || active(b);
            let (color, width) = if highlighted {
                (self.colors.accent, 2.)
            } else {
                (self.colors.edge, 1.25)
            };
            let ends = (handle_center(ax, ay), top_center(bx, by));
            self.paint_link(origin, ends, color, width, window);
        }

        let font = window.text_style().font();
        let font_size = 14. * z;
        let line_height = font_size * 1.3;
        for (i, &pos) in self.positions.iter().enumerate() {
            let node_origin = view.to_screen(origin, pos);
            let node_bounds = Bounds::new(node_origin, size(px(NODE_W * z), px(NODE_H * z)));
            let background = if self.hovered == Some(i) {
                self.colors.node_hover
            } else {
                self.colors.node
            };
            let link_target = self
                .link
                .as_ref()
                .and_then(|link| link.target)
                .filter(|&(target, _)| target == i);
            let (border_width, border_color) = match link_target {
                Some((_, true)) => (2., self.colors.accent),
                Some((_, false)) => (2., self.colors.danger),
                None if self.selected == Some(i) => (2., self.colors.accent),
                None => (1., self.colors.border),
            };
            window.paint_quad(quad(
                node_bounds,
                px(6. * z),
                background,
                px(border_width),
                border_color,
                BorderStyle::Solid,
            ));

            let title = self.titles[i].clone();
            let run = TextRun {
                len: title.len(),
                font: font.clone(),
                color: self.colors.text,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window
                .text_system()
                .shape_line(title, px(font_size), &[run], None);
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
        }

        // A link being dragged: snaps to the top of an allowed target, red
        // over a refused one, otherwise follows the pointer.
        if let Some(link) = &self.link {
            let (fx, fy) = self.positions[link.from];
            let (end, color) = match link.target {
                Some((target, true)) => {
                    let (tx, ty) = self.positions[target];
                    (top_center(tx, ty), self.colors.accent)
                }
                Some((_, false)) => (link.to, self.colors.danger),
                None => (link.to, self.colors.edge),
            };
            self.paint_link(origin, (handle_center(fx, fy), end), color, 2., window);
        }

        // The handle to drag links from (stays on the source while linking).
        let handle = self.link.as_ref().map(|link| link.from).or(self.handle);
        if let Some(n) = handle {
            let (nx, ny) = self.positions[n];
            let r = HANDLE_R * z;
            let center = view.to_screen(origin, handle_center(nx, ny));
            let corner = point(center.x - px(r), center.y - px(r));
            window.paint_quad(quad(
                Bounds::new(corner, size(px(2. * r), px(2. * r))),
                px(r),
                self.colors.accent,
                px(1.5),
                self.colors.background,
                BorderStyle::Solid,
            ));
        }
    }
}
