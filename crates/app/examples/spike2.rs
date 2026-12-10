use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;

const NODE_W: f32 = 140.;
const NODE_H: f32 = 36.;
const GAP_X: f32 = 30.;
const GAP_Y: f32 = 70.;
const ARROW: f32 = 8.;
const NODE_COUNT: usize = 50;
/// The last few nodes get no links, to exercise the "unconnected grid".
const UNLINKED: usize = 6;

/// Positions are top-left corners in graph space (unzoomed, unpanned).
type Pos = (f32, f32);

#[derive(Clone)]
struct Graph {
    titles: Vec<SharedString>,
    /// (prerequisite, dependent)
    edges: Vec<(usize, usize)>,
}

/// A deterministic random DAG: every link points from a lower to a higher
/// index, so there are no cycles.
fn sample_graph() -> Graph {
    let mut seed: u64 = 0x5eed;
    let mut next = move |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) as usize) % n
    };
    let mut edges = Vec::new();
    for i in 3..NODE_COUNT - UNLINKED {
        for _ in 0..1 + next(2) {
            let j = i - 1 - next(i.min(8));
            if !edges.contains(&(j, i)) {
                edges.push((j, i));
            }
        }
    }
    let titles = (1..=NODE_COUNT)
        .map(|i| SharedString::from(format!("Concept {i}")))
        .collect();
    Graph { titles, edges }
}

/// Layered layout: prerequisites above dependents, layer = longest
/// prerequisite chain, order within layers by a few barycenter sweeps.
/// Unlinked nodes go in a grid to the right. Pure, so it runs on any thread.
/// Assumes no cycles.
fn layout(node_count: usize, edges: &[(usize, usize)]) -> Vec<Pos> {
    let mut prereqs = vec![Vec::new(); node_count];
    let mut dependents = vec![Vec::new(); node_count];
    for &(a, b) in edges {
        prereqs[b].push(a);
        dependents[a].push(b);
    }

    fn depth(i: usize, prereqs: &[Vec<usize>], memo: &mut [Option<usize>]) -> usize {
        if let Some(d) = memo[i] {
            return d;
        }
        let d = prereqs[i]
            .iter()
            .map(|&p| depth(p, prereqs, memo) + 1)
            .max()
            .unwrap_or(0);
        memo[i] = Some(d);
        d
    }

    let mut memo = vec![None; node_count];
    let mut layers: Vec<Vec<usize>> = Vec::new();
    let mut unlinked = Vec::new();
    for i in 0..node_count {
        if prereqs[i].is_empty() && dependents[i].is_empty() {
            unlinked.push(i);
            continue;
        }
        let d = depth(i, &prereqs, &mut memo);
        if layers.len() <= d {
            layers.resize(d + 1, Vec::new());
        }
        layers[d].push(i);
    }

    // Barycenter sweeps: sort each layer by the mean index of its neighbours
    // in the adjacent layer, alternating downwards and upwards.
    let mut index_in_layer = vec![0f32; node_count];
    let reindex = |layers: &Vec<Vec<usize>>, index_in_layer: &mut Vec<f32>| {
        for layer in layers {
            for (k, &n) in layer.iter().enumerate() {
                index_in_layer[n] = k as f32;
            }
        }
    };
    reindex(&layers, &mut index_in_layer);
    for sweep in 0..8 {
        let downwards = sweep % 2 == 0;
        let order: Vec<usize> = if downwards {
            (1..layers.len()).collect()
        } else {
            (0..layers.len().saturating_sub(1)).rev().collect()
        };
        for l in order {
            let neighbours = if downwards { &prereqs } else { &dependents };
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
            reindex(&layers, &mut index_in_layer);
        }
    }

    let step_x = NODE_W + GAP_X;
    let widest = layers.iter().map(Vec::len).max().unwrap_or(0);
    let mut positions = vec![(0., 0.); node_count];
    for (l, layer) in layers.iter().enumerate() {
        let indent = (widest - layer.len()) as f32 * step_x / 2.;
        for (k, &n) in layer.iter().enumerate() {
            positions[n] = (indent + k as f32 * step_x, l as f32 * (NODE_H + GAP_Y));
        }
    }
    let grid_x = widest as f32 * step_x + 2. * GAP_X;
    for (k, &n) in unlinked.iter().enumerate() {
        positions[n] = (
            grid_x + (k % 2) as f32 * step_x,
            (k / 2) as f32 * (NODE_H + GAP_X),
        );
    }
    positions
}

enum Drag {
    /// `grab` is where in the node the cursor took hold, in graph space.
    Node {
        index: usize,
        grab: Pos,
    },
    Pan {
        last: Point<Pixels>,
    },
}

struct GraphView {
    graph: Graph,
    /// Empty until the first layout finishes.
    positions: Vec<Pos>,
    pan: Pos,
    zoom: f32,
    hovered: Option<usize>,
    selected: Option<usize>,
    drag: Option<Drag>,
    /// Window-space origin of the canvas, written during prepaint.
    canvas_origin: Rc<Cell<Point<Pixels>>>,
    last_layout: Option<Duration>,
    _layout_task: Option<Task<()>>,
}

impl GraphView {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            graph: sample_graph(),
            positions: Vec::new(),
            pan: (40., 40.),
            zoom: 1.,
            hovered: None,
            selected: None,
            drag: None,
            canvas_origin: Rc::new(Cell::new(Point::default())),
            last_layout: None,
            _layout_task: None,
        };
        view.start_layout(cx);
        view
    }

    /// Computes the layout on the background executor, then applies it on
    /// the UI thread. Replaces any dragged positions.
    fn start_layout(&mut self, cx: &mut Context<Self>) {
        let count = self.graph.titles.len();
        let edges = self.graph.edges.clone();
        let task = cx.background_spawn(async move {
            let started = Instant::now();
            let positions = layout(count, &edges);
            (positions, started.elapsed())
        });
        self._layout_task = Some(cx.spawn(async move |this, cx| {
            let (positions, took) = task.await;
            this.update(cx, |this, cx| {
                this.positions = positions;
                this.last_layout = Some(took);
                cx.notify();
            })
            .ok();
        }));
    }

    fn to_graph(&self, position: Point<Pixels>) -> Pos {
        let origin = self.canvas_origin.get();
        (
            (f32::from(position.x) - f32::from(origin.x) - self.pan.0) / self.zoom,
            (f32::from(position.y) - f32::from(origin.y) - self.pan.1) / self.zoom,
        )
    }

    /// Topmost node under a graph-space point (later nodes paint on top).
    fn hit_test(&self, (x, y): Pos) -> Option<usize> {
        self.positions
            .iter()
            .rposition(|&(nx, ny)| x >= nx && x <= nx + NODE_W && y >= ny && y <= ny + NODE_H)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let g = self.to_graph(event.position);
        match self.hit_test(g) {
            Some(index) => {
                let (nx, ny) = self.positions[index];
                self.selected = Some(index);
                self.drag = Some(Drag::Node {
                    index,
                    grab: (g.0 - nx, g.1 - ny),
                });
            }
            None => {
                self.selected = None;
                self.drag = Some(Drag::Pan {
                    last: event.position,
                });
            }
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            // The button was released somewhere we didn't see.
            self.drag = None;
        }
        let g = self.to_graph(event.position);
        let Some(drag) = &mut self.drag else {
            let hovered = self.hit_test(g);
            if hovered != self.hovered {
                self.hovered = hovered;
                cx.notify();
            }
            return;
        };
        match drag {
            Drag::Node { index, grab } => {
                self.positions[*index] = (g.0 - grab.0, g.1 - grab.1);
            }
            Drag::Pan { last } => {
                self.pan.0 += f32::from(event.position.x) - f32::from(last.x);
                self.pan.1 += f32::from(event.position.y) - f32::from(last.y);
                *last = event.position;
            }
        }
        cx.notify();
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.drag = None;
        cx.notify();
    }

    /// Zooms around the cursor: the graph point under it stays put.
    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let dy = f32::from(event.delta.pixel_delta(px(20.)).y);
        let before = self.to_graph(event.position);
        self.zoom = (self.zoom * (dy * 0.002).exp()).clamp(0.25, 3.);
        let origin = self.canvas_origin.get();
        self.pan = (
            f32::from(event.position.x) - f32::from(origin.x) - before.0 * self.zoom,
            f32::from(event.position.y) - f32::from(origin.y) - before.1 * self.zoom,
        );
        cx.notify();
    }
}

#[derive(Clone, Copy)]
struct Colors {
    node: Hsla,
    node_hover: Hsla,
    border: Hsla,
    text: Hsla,
    edge: Hsla,
    accent: Hsla,
}

/// Everything the paint closure needs, copied out of the view each frame.
struct Scene {
    titles: Vec<SharedString>,
    edges: Vec<(usize, usize)>,
    positions: Vec<Pos>,
    pan: Pos,
    zoom: f32,
    hovered: Option<usize>,
    selected: Option<usize>,
    colors: Colors,
}

impl Scene {
    fn to_screen(&self, bounds: Bounds<Pixels>, (x, y): Pos) -> Point<Pixels> {
        point(
            px(f32::from(bounds.origin.x) + x * self.zoom + self.pan.0),
            px(f32::from(bounds.origin.y) + y * self.zoom + self.pan.1),
        )
    }

    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        // Frames before the background layout lands have no positions yet.
        if self.positions.len() != self.titles.len() {
            return;
        }
        let z = self.zoom;
        let active = |n: usize| self.hovered == Some(n) || self.selected == Some(n);

        for &(a, b) in &self.edges {
            let (ax, ay) = self.positions[a];
            let (bx, by) = self.positions[b];
            let from = (ax + NODE_W / 2., ay + NODE_H);
            let to = (bx + NODE_W / 2., by);
            let tip = (to.0, to.1 - ARROW);
            let bend = ((tip.1 - from.1).abs() / 2.).max(20.);
            let highlighted = active(a) || active(b);
            let color = if highlighted {
                self.colors.accent
            } else {
                self.colors.edge
            };

            let width = if highlighted { 2. } else { 1.25 };
            let mut line = PathBuilder::stroke(px(width * z));
            line.move_to(self.to_screen(bounds, from));
            line.cubic_bezier_to(
                self.to_screen(bounds, tip),
                self.to_screen(bounds, (from.0, from.1 + bend)),
                self.to_screen(bounds, (tip.0, tip.1 - bend)),
            );
            if let Ok(path) = line.build() {
                window.paint_path(path, color);
            }

            let mut head = PathBuilder::fill();
            head.move_to(self.to_screen(bounds, to));
            head.line_to(self.to_screen(bounds, (to.0 - 5., tip.1)));
            head.line_to(self.to_screen(bounds, (to.0 + 5., tip.1)));
            head.close();
            if let Ok(path) = head.build() {
                window.paint_path(path, color);
            }
        }

        let font = window.text_style().font();
        let font_size = 14. * z;
        let line_height = font_size * 1.3;
        for (i, &pos) in self.positions.iter().enumerate() {
            let origin = self.to_screen(bounds, pos);
            let node_bounds = Bounds::new(origin, size(px(NODE_W * z), px(NODE_H * z)));
            let background = if self.hovered == Some(i) {
                self.colors.node_hover
            } else {
                self.colors.node
            };
            let (border_width, border_color) = if self.selected == Some(i) {
                (2., self.colors.accent)
            } else {
                (1., self.colors.border)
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
                px(f32::from(origin.x) + (NODE_W * z - f32::from(shaped.width())) / 2.),
                px(f32::from(origin.y) + (NODE_H * z - line_height) / 2.),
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
    }
}

impl Render for GraphView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let background = theme.background;
        let foreground = theme.foreground;
        let border = theme.border;
        let muted = theme.muted_foreground;
        let colors = Colors {
            node: theme.secondary,
            node_hover: theme.secondary_hover,
            border,
            text: foreground,
            edge: muted,
            accent: theme.primary,
        };

        let status = format!(
            "{} nodes, {} links · layout: {} · zoom {:.0}% · selected: {}",
            self.graph.titles.len(),
            self.graph.edges.len(),
            match self.last_layout {
                Some(took) => format!("{:.2} ms on a background thread", took.as_secs_f64() * 1e3),
                None => "running…".into(),
            },
            self.zoom * 100.,
            match self.selected {
                Some(i) => self.graph.titles[i].to_string(),
                None => "none".into(),
            },
        );

        let scene = Scene {
            titles: self.graph.titles.clone(),
            edges: self.graph.edges.clone(),
            positions: self.positions.clone(),
            pan: self.pan,
            zoom: self.zoom,
            hovered: self.hovered,
            selected: self.selected,
            colors,
        };
        let canvas_origin = self.canvas_origin.clone();

        v_flex()
            .size_full()
            .bg(background)
            .text_color(foreground)
            .child(
                h_flex()
                    .gap_3()
                    .p_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Button::new("relayout")
                            .label("Re-layout")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.start_layout(cx);
                            })),
                    )
                    .child(div().text_sm().text_color(muted).child(status)),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_scroll(cx.listener(Self::scroll))
                    .child(
                        canvas(
                            move |bounds, _, _| canvas_origin.set(bounds.origin),
                            move |bounds, (), window, cx| {
                                // Keep nodes panned past the edge off the toolbar.
                                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                    scene.paint(bounds, window, cx)
                                });
                            },
                        )
                        .size_full(),
                    ),
            )
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("nella — spike 2".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(GraphView::new))
                .detach_and_log_err(cx);
        });
}
