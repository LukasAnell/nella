//! The main window: a sidebar of maps and the open map.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;
use nella_core::Uuid;
use nella_core::history::History;
use nella_core::layout::{self, LayoutError, Spacing};
use nella_core::model::{Map, MapGraph};
use nella_core::store::Store;

use crate::graph_view::{self, Colors, LinkPreview, Marks, NODE_H, NODE_W, Pos, Scene, Viewport};

/// Title of a concept that has just been added.
const NEW_CONCEPT: &str = "New concept";

/// A drag on the canvas, from left-button down until it's released.
enum Drag {
    /// Moving the view: the pointer's last position.
    Pan { last: Point<Pixels> },
    /// Moving a concept. `grab` is where in the node the pointer took hold
    /// (graph units); `from` is where the node was when the drag began.
    Node { id: Uuid, grab: Pos, from: Pos },
    /// Dragging a requires-link out of concept `from`'s handle. `to` is the
    /// pointer (graph units); `target` the other concept under it, if any.
    Link {
        from: Uuid,
        to: Pos,
        target: Option<Uuid>,
    },
}

actions!(
    nella,
    [
        /// Deletes the selected concept (with its links) or link.
        DeleteSelection,
        /// Undoes the last change to the open map.
        UndoEdit,
        /// Redoes the last undone change.
        RedoEdit,
    ]
);

/// Key context of the graph canvas, for its key bindings.
const CANVAS_CONTEXT: &str = "GraphCanvas";

/// Key bindings for the graph canvas; call once at startup.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("delete", DeleteSelection, Some(CANVAS_CONTEXT)),
        KeyBinding::new("backspace", DeleteSelection, Some(CANVAS_CONTEXT)),
        KeyBinding::new("ctrl-z", UndoEdit, Some(CANVAS_CONTEXT)),
        KeyBinding::new("ctrl-shift-z", RedoEdit, Some(CANVAS_CONTEXT)),
        KeyBinding::new("ctrl-y", RedoEdit, Some(CANVAS_CONTEXT)),
    ]);
}

/// What is selected on the canvas.
#[derive(Clone, Copy, PartialEq)]
enum Selection {
    Node(Uuid),
    Link(Uuid),
}

/// A concept whose title is being edited in a field over its node.
struct Renaming {
    id: Uuid,
    input: Entity<InputState>,
}

/// The map being edited, with its undo steps and how it is being viewed.
struct OpenMap {
    graph: MapGraph,
    history: History,
    viewport: Viewport,
    hovered: Option<Uuid>,
    selected: Option<Selection>,
    drag: Option<Drag>,
    renaming: Option<Renaming>,
    /// Where the canvas was last right-clicked (graph units), for the
    /// menu's "Add concept here".
    menu_at: Pos,
    /// The auto-layout being computed, if any. Dropped (and so cancelled)
    /// with the map when another one is opened.
    layout_task: Option<Task<()>>,
}

impl OpenMap {
    fn new(graph: MapGraph) -> Self {
        Self {
            graph,
            history: History::new(),
            viewport: Viewport::default(),
            hovered: None,
            selected: None,
            drag: None,
            renaming: None,
            menu_at: (0., 0.),
            layout_task: None,
        }
    }

    /// The concept or link under a graph-space point; concepts first, as
    /// they paint over links.
    fn thing_at(&self, at: Pos) -> Option<Selection> {
        graph_view::hit_test(&self.graph, at)
            .map(Selection::Node)
            .or_else(|| {
                graph_view::hit_link(&self.graph, at, self.viewport.zoom).map(Selection::Link)
            })
    }
}

/// What an auto-layout is computed from: the concepts in map order and the
/// links between them. Positions don't matter, as the layout replaces them.
#[derive(PartialEq)]
struct Shape {
    nodes: Vec<Uuid>,
    links: Vec<(Uuid, Uuid)>,
}

impl Shape {
    fn of(graph: &MapGraph) -> Self {
        Self {
            nodes: graph.nodes().iter().map(|n| n.id).collect(),
            links: graph
                .edges()
                .iter()
                .map(|e| (e.from_node, e.to_node))
                .collect(),
        }
    }

    /// The links as `(prerequisite, dependent)` indices into `nodes`, as
    /// `layout::layout` takes them.
    fn link_indices(&self) -> Vec<(usize, usize)> {
        let index: HashMap<Uuid, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        self.links
            .iter()
            .filter_map(|(from, to)| Some((*index.get(from)?, *index.get(to)?)))
            .collect()
    }
}

/// What the name dialog's OK button does.
#[derive(Clone, Copy)]
enum NameAction {
    Create,
    Rename(Uuid),
}

pub struct Editor {
    store: Store,
    /// All maps, sorted by name.
    maps: Vec<Map>,
    /// The map shown on the right, if any.
    open: Option<OpenMap>,
    /// Where the graph canvas is in the window, written during prepaint.
    canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Keyboard focus of the canvas, so Delete reaches it.
    canvas_focus: FocusHandle,
}

impl Editor {
    /// Lists the maps and opens the most recently changed one.
    pub fn new(store: Store, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut editor = Self {
            store,
            maps: Vec::new(),
            open: None,
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            canvas_focus: cx.focus_handle(),
        };
        if editor.load_list(window, cx) {
            editor.open_recent(window, cx);
        }
        editor
    }

    /// Re-reads the map list from the database; `false` if that failed.
    fn load_list(&mut self, window: &mut Window, cx: &mut App) -> bool {
        match self.store.list_maps() {
            Ok(mut maps) => {
                maps.sort_by_cached_key(|m| m.name.to_lowercase());
                self.maps = maps;
                true
            }
            Err(e) => {
                report(window, cx, format!("Couldn't read the list of maps: {e}"));
                false
            }
        }
    }

    /// Opens the most recently changed map, or none if there are no maps.
    fn open_recent(&mut self, window: &mut Window, cx: &mut App) {
        self.open = None;
        let recent = self.maps.iter().max_by_key(|m| m.updated).map(|m| m.id);
        if let Some(id) = recent {
            self.load_map(id, window, cx);
        }
    }

    fn load_map(&mut self, id: Uuid, window: &mut Window, cx: &mut App) {
        match self.store.load_map(id) {
            Ok(Some(graph)) => self.open = Some(OpenMap::new(graph)),
            Ok(None) => {
                report(window, cx, "This map no longer exists.".into());
                self.load_list(window, cx);
            }
            Err(e) => report(window, cx, format!("Couldn't open the map: {e}")),
        }
    }

    fn is_open(&self, id: Uuid) -> bool {
        self.open.as_ref().is_some_and(|m| m.graph.map().id == id)
    }

    fn open_map(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        if self.is_open(id) {
            return;
        }
        self.load_map(id, window, cx);
        cx.notify();
    }

    fn create_map(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        let graph = MapGraph::new(name);
        if let Err(e) = self.store.save_map(&graph) {
            report(window, cx, format!("Couldn't create the map: {e}"));
            return;
        }
        self.open = Some(OpenMap::new(graph));
        self.load_list(window, cx);
        cx.notify();
    }

    /// The open map is renamed through its history (so the rename can be
    /// undone) and saved, keeping memory and database in step; any other map
    /// is loaded, renamed and saved.
    fn rename_map(&mut self, id: Uuid, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let saved = match self.open.as_mut().filter(|m| m.graph.map().id == id) {
            Some(open) => {
                open.history.rename_map(&mut open.graph, name);
                // A rename from the dialog is a step of its own.
                open.history.seal();
                self.store.save_map(&open.graph)
            }
            None => match self.store.load_map(id) {
                Ok(Some(mut graph)) => {
                    graph.rename(name);
                    self.store.save_map(&graph)
                }
                // Deleted meanwhile: reloading the list below drops it.
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            },
        };
        if let Err(e) = saved {
            report(window, cx, format!("Couldn't rename the map: {e}"));
        }
        self.load_list(window, cx);
        cx.notify();
    }

    fn delete_map(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        match self.store.delete_map(id) {
            Ok(_) => {
                self.load_list(window, cx);
                if self.is_open(id) {
                    self.open_recent(window, cx);
                }
            }
            Err(e) => report(window, cx, format!("Couldn't delete the map: {e}")),
        }
        cx.notify();
    }

    /// Does the name dialog's action with the field's text. Returns `false`
    /// (and changes nothing) if the name is blank, so the dialog stays open.
    fn submit_name(
        &mut self,
        action: NameAction,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let name = input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return false;
        }
        match action {
            NameAction::Create => self.create_map(name, window, cx),
            NameAction::Rename(id) => self.rename_map(id, name, window, cx),
        }
        true
    }

    /// The dialog that asks for a map's name, to create or rename it.
    fn name_dialog(&mut self, action: NameAction, window: &mut Window, cx: &mut Context<Self>) {
        let (title, ok_label, initial) = match action {
            NameAction::Create => ("New map", "Create", "Untitled map".to_string()),
            NameAction::Rename(id) => (
                "Rename map",
                "Rename",
                self.maps
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| m.name.clone())
                    .unwrap_or_default(),
            ),
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(initial));
        // Enter in the field does the same as the OK button.
        cx.subscribe_in(
            &input,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && this.submit_name(action, input, window, cx)
                {
                    window.close_dialog(cx);
                }
            },
        )
        .detach();

        let editor = cx.entity().downgrade();
        // The builder may run again while the dialog is open; select the
        // name only the first time, so typing replaces it.
        let first_build = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first_build.replace(false) {
                input.update(cx, |state, cx| state.select_all(window, cx));
            }
            let (input_for_ok, editor) = (input.clone(), editor.clone());
            dialog.title(title).child(Input::new(&input)).footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(Button::new("ok").primary().label(ok_label).on_click(
                        move |_, window, cx| {
                            let done = editor
                                .update(cx, |this, cx| {
                                    this.submit_name(action, &input_for_ok, window, cx)
                                })
                                .unwrap_or(false);
                            if done {
                                window.close_dialog(cx);
                            }
                        },
                    )),
            )
        });
    }

    /// Asks before deleting a map; deleting can't be undone.
    fn delete_dialog(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self
            .maps
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.name.clone())
        else {
            return;
        };
        let concepts = match &self.open {
            Some(open) if open.graph.map().id == id => Some(open.graph.nodes().len()),
            _ => self
                .store
                .load_map(id)
                .ok()
                .flatten()
                .map(|g| g.nodes().len()),
        };
        let description = SharedString::from(match concepts {
            Some(1) => format!("“{name}” and its 1 concept will be deleted. This can't be undone."),
            Some(n) if n > 1 => {
                format!("“{name}” and its {n} concepts will be deleted. This can't be undone.")
            }
            _ => format!("“{name}” will be deleted. This can't be undone."),
        });
        let editor = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let editor = editor.clone();
            alert
                .confirm()
                .title("Delete map?")
                .description(description.clone())
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    editor
                        .update(cx, |this, cx| this.delete_map(id, window, cx))
                        .ok();
                    true
                })
        });
    }

    /// Writes the open map to the database. Called once after every
    /// finished edit (a drag saves on release, not while moving), so memory
    /// and database agree without a save timer.
    fn save_open(&mut self, window: &mut Window, cx: &mut App) {
        let Some(open) = &self.open else {
            return;
        };
        if let Err(e) = self.store.save_map(&open.graph) {
            report(window, cx, format!("Couldn't save the map: {e}"));
        }
    }

    /// Adds a concept centred on `center` (graph space), selects it, saves,
    /// and opens its title field. If a concept already sits exactly there,
    /// the new one is nudged down and right, so adding several in a row
    /// doesn't stack them.
    fn add_concept(&mut self, center: Pos, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        let Some(open) = &mut self.open else {
            return;
        };
        let (mut x, mut y) = (center.0 - NODE_W / 2., center.1 - NODE_H / 2.);
        while open
            .graph
            .nodes()
            .iter()
            .any(|n| (n.x - x).abs() < 1. && (n.y - y).abs() < 1.)
        {
            x += 20.;
            y += 20.;
        }
        let id = open.history.add_node(&mut open.graph, NEW_CONCEPT, x, y);
        open.selected = Some(Selection::Node(id));
        self.save_open(window, cx);
        self.start_rename(id, window, cx);
    }

    /// Opens the title field over concept `id`, with the title selected so
    /// typing replaces it. Enter (or clicking elsewhere) keeps the new title,
    /// Escape drops it. Finishes any other rename first.
    fn start_rename(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        let Some(title) = self
            .open
            .as_ref()
            .and_then(|open| open.graph.node(id))
            .map(|node| node.title.clone())
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.commit_rename(window, cx);
            }
        })
        .detach();
        input.update(cx, |state, cx| {
            state.select_all(window, cx);
            state.focus(window, cx);
        });
        if let Some(open) = &mut self.open {
            open.renaming = Some(Renaming { id, input });
        }
        cx.notify();
    }

    /// Closes the title field and applies its text as one undo step, then
    /// saves. A blank or unchanged title changes nothing.
    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(Renaming { id, input }) = open.renaming.take() else {
            return;
        };
        let title = input.read(cx).value().trim().to_string();
        let changed = !title.is_empty() && open.graph.node(id).is_some_and(|n| n.title != title);
        if changed {
            open.history.rename_node(&mut open.graph, id, title);
            // Each rename is its own step, even of the same concept.
            open.history.seal();
            self.save_open(window, cx);
        }
        // Back to the canvas, so Delete works without clicking it first.
        self.canvas_focus.focus(window, cx);
        cx.notify();
    }

    /// Escape in the title field: closes it, keeping the old title.
    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open
            && open.renaming.take().is_some()
        {
            self.canvas_focus.focus(window, cx);
            cx.notify();
        }
    }

    /// Deletes the selected concept (with its links) or link: one undo
    /// step, then saves. Ends any drag, which might involve it.
    fn delete_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let removed = match open.selected.take() {
            Some(Selection::Node(id)) => {
                if open.renaming.as_ref().is_some_and(|r| r.id == id) {
                    open.renaming = None;
                }
                if open.hovered == Some(id) {
                    open.hovered = None;
                }
                open.history.remove_node(&mut open.graph, id)
            }
            Some(Selection::Link(id)) => open.history.remove_edge(&mut open.graph, id),
            None => false,
        };
        if removed {
            open.drag = None;
            self.save_open(window, cx);
        }
        cx.notify();
    }

    /// The Delete / Backspace key on the canvas.
    fn delete_action(&mut self, _: &DeleteSelection, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_selection(window, cx);
    }

    fn undo_action(&mut self, _: &UndoEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.step_history(true, window, cx);
    }

    fn redo_action(&mut self, _: &RedoEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.step_history(false, window, cx);
    }

    /// Undoes (or redoes) one step of the open map and saves. An open title
    /// field is finished first; nothing happens mid-drag. Selection, hover
    /// and rename are dropped if what they point at is gone. Undoing a map
    /// rename also updates the sidebar.
    fn step_history(&mut self, undo: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        let Some(open) = &mut self.open else {
            return;
        };
        if open.drag.is_some() {
            return;
        }
        let name_before = open.graph.map().name.clone();
        let result = if undo {
            open.history.undo(&mut open.graph)
        } else {
            open.history.redo(&mut open.graph)
        };
        match result {
            Ok(true) => {
                let graph = &open.graph;
                let exists = |selection: Selection| match selection {
                    Selection::Node(id) => graph.node(id).is_some(),
                    Selection::Link(id) => graph.edges().iter().any(|e| e.id == id),
                };
                open.selected = open.selected.filter(|&s| exists(s));
                open.hovered = open.hovered.filter(|&id| graph.node(id).is_some());
                let renamed = graph.map().name != name_before;
                self.save_open(window, cx);
                if renamed {
                    self.load_list(window, cx);
                }
            }
            // Nothing to undo or redo.
            Ok(false) => {}
            Err(e) => {
                let what = if undo { "undo" } else { "redo" };
                report(
                    window,
                    cx,
                    format!("Couldn't {what} (the undo history was cleared): {e}"),
                );
            }
        }
        cx.notify();
    }

    /// Right button down on the canvas: selects what's under the pointer
    /// (or nothing), so the menu that opens next offers the right items.
    fn canvas_right_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename(window, cx);
        let origin = self.canvas_bounds.get().origin;
        let Some(open) = &mut self.open else {
            return;
        };
        let at = open.viewport.to_graph(origin, event.position);
        open.selected = open.thing_at(at);
        open.menu_at = at;
        cx.notify();
    }

    /// The canvas's right-click menu, for whatever `canvas_right_down`
    /// selected.
    fn canvas_menu(&self, menu: PopupMenu, editor: WeakEntity<Self>) -> PopupMenu {
        let Some(open) = &self.open else {
            return menu;
        };
        let delete = {
            let editor = editor.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                editor
                    .update(cx, |this, cx| this.delete_selection(window, cx))
                    .ok();
            }
        };
        match open.selected {
            Some(Selection::Node(id)) => menu
                .item(PopupMenuItem::new("Rename").on_click(move |_, window, cx| {
                    editor
                        .update(cx, |this, cx| this.start_rename(id, window, cx))
                        .ok();
                }))
                .item(
                    PopupMenuItem::new("Delete concept")
                        .danger()
                        .on_click(delete),
                ),
            Some(Selection::Link(_)) => {
                menu.item(PopupMenuItem::new("Delete link").danger().on_click(delete))
            }
            None => {
                let at = open.menu_at;
                menu.item(
                    PopupMenuItem::new("Add concept here").on_click(move |_, window, cx| {
                        editor
                            .update(cx, |this, cx| this.add_concept(at, window, cx))
                            .ok();
                    }),
                )
            }
        }
    }

    /// The header's "Add concept" button: adds one in the middle of the
    /// visible canvas.
    fn add_concept_in_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.canvas_bounds.get();
        let Some(open) = &self.open else {
            return;
        };
        let center = open.viewport.to_graph(bounds.origin, bounds.center());
        self.add_concept(center, window, cx);
    }

    /// The header's "Auto-layout" button: computes a layered layout
    /// (prerequisites above dependents, unlinked concepts in a grid to the
    /// right) on a background thread; `apply_layout` takes it from there.
    fn auto_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        let Some(open) = &mut self.open else {
            return;
        };
        let shape = Shape::of(&open.graph);
        let (count, links) = (shape.nodes.len(), shape.link_indices());
        let spacing = Spacing {
            node_width: NODE_W,
            node_height: NODE_H,
            ..Spacing::default()
        };
        let task = cx.background_spawn(async move { layout::layout(count, &links, &spacing) });
        open.layout_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.apply_layout(shape, result, window, cx)
            })
            .ok();
        }));
        cx.notify();
    }

    /// Moves every concept to its computed place as one undo step, saves,
    /// and resets the view so the layout's top-left is in sight. If concepts
    /// or links changed while the layout ran, starts over instead.
    fn apply_layout(
        &mut self,
        shape: Shape,
        result: Result<Vec<Pos>, LayoutError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.layout_task = None;
        let positions = match result {
            Ok(positions) => positions,
            // Can't happen for a map that passed the cycle check.
            Err(e) => {
                report(window, cx, format!("Couldn't lay out the map: {e}."));
                cx.notify();
                return;
            }
        };
        if Shape::of(&open.graph) != shape {
            self.auto_layout(window, cx);
            return;
        }
        open.history.batch(&mut open.graph, |history, graph| {
            for (&id, &(x, y)) in shape.nodes.iter().zip(&positions) {
                history.move_node(graph, id, x, y);
            }
        });
        open.viewport = Viewport::default();
        self.save_open(window, cx);
        cx.notify();
    }

    /// Left button down on the canvas: selects the node under the pointer
    /// and starts moving it, or opens its title field on a double-click. On
    /// empty space, clears the selection and starts panning, or adds a
    /// concept there on a double-click. Any open title field is finished
    /// first.
    fn canvas_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_rename(window, cx);
        self.canvas_focus.focus(window, cx);
        let origin = self.canvas_bounds.get().origin;
        let Some(open) = &mut self.open else {
            return;
        };
        let at = open.viewport.to_graph(origin, event.position);
        // The handle (shown on the hovered concept) starts a link.
        let handle = open
            .hovered
            .and_then(|id| open.graph.node(id))
            .filter(|node| graph_view::on_handle(node, at, open.viewport.zoom));
        if let Some(node) = handle {
            open.drag = Some(Drag::Link {
                from: node.id,
                to: at,
                target: None,
            });
            cx.notify();
            return;
        }
        let hit = graph_view::hit_test(&open.graph, at).and_then(|id| open.graph.node(id));
        match hit {
            Some(node) if event.click_count == 2 => {
                let id = node.id;
                self.start_rename(id, window, cx);
                return;
            }
            Some(node) => {
                open.selected = Some(Selection::Node(node.id));
                open.drag = Some(Drag::Node {
                    id: node.id,
                    grab: (at.0 - node.x, at.1 - node.y),
                    from: (node.x, node.y),
                });
            }
            None => {
                let link = graph_view::hit_link(&open.graph, at, open.viewport.zoom);
                if link.is_none() && event.click_count == 2 {
                    self.add_concept(at, window, cx);
                    return;
                }
                // A link is selected by clicking it; dragging still pans.
                open.selected = link.map(Selection::Link);
                open.drag = Some(Drag::Pan {
                    last: event.position,
                });
            }
        }
        cx.notify();
    }

    /// Pointer moving over the canvas: tracks the hovered node.
    fn canvas_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = self.canvas_bounds.get().origin;
        let Some(open) = &mut self.open else {
            return;
        };
        // While dragging, the dragged node stays the hovered one.
        if open.drag.is_some() {
            return;
        }
        let at = open.viewport.to_graph(origin, event.position);
        // The handle sticks out below its concept: keep that concept hovered
        // while the pointer is on it, or the handle would vanish.
        let on_its_handle = open
            .hovered
            .and_then(|id| open.graph.node(id))
            .is_some_and(|node| graph_view::on_handle(node, at, open.viewport.zoom));
        let hovered = if on_its_handle {
            open.hovered
        } else {
            graph_view::hit_test(&open.graph, at)
        };
        if hovered != open.hovered {
            open.hovered = hovered;
            cx.notify();
        }
    }

    /// The pointer left the canvas (or a dialog covered it): nothing is
    /// hovered any more.
    fn canvas_hover(&mut self, hovered: &bool, _: &mut Window, cx: &mut Context<Self>) {
        if !*hovered
            && let Some(open) = &mut self.open
            && open.hovered.take().is_some()
        {
            cx.notify();
        }
    }

    /// Mouse wheel zooms around the pointer.
    fn canvas_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let origin = self.canvas_bounds.get().origin;
        let Some(open) = &mut self.open else {
            return;
        };
        let dy = f32::from(event.delta.pixel_delta(px(20.)).y);
        open.viewport
            .zoom_around(origin, event.position, (dy * 0.002).exp());
        cx.notify();
    }

    /// Any pointer move in the window. Registered window-wide during paint,
    /// so a drag that started on the canvas keeps going when the pointer
    /// leaves it (element listeners stop there — see known issues).
    fn drag_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.canvas_bounds.get().origin;
        let Some(open) = &mut self.open else {
            return;
        };
        if open.drag.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            // The button was released somewhere we didn't see (outside the
            // window): end the drag where it got to.
            self.finish_drag(window, cx);
            return;
        }
        match &mut open.drag {
            Some(Drag::Pan { last }) => {
                open.viewport.pan_by(*last, event.position);
                *last = event.position;
            }
            Some(Drag::Node { id, grab, .. }) => {
                let at = open.viewport.to_graph(origin, event.position);
                open.graph.move_node(*id, at.0 - grab.0, at.1 - grab.1);
            }
            Some(Drag::Link { from, to, target }) => {
                let at = open.viewport.to_graph(origin, event.position);
                *to = at;
                *target = graph_view::hit_test(&open.graph, at).filter(|id| id != from);
            }
            None => {}
        }
        cx.notify();
    }

    /// Any left-button release in the window ends a drag.
    fn drag_ended(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.button == MouseButton::Left {
            self.finish_drag(window, cx);
        }
    }

    /// Ends the current drag, if any. A moved node becomes one undo step and
    /// is saved; a click without movement changes nothing. A link dropped on
    /// another concept is added (one undo step, saved) or, if refused, the
    /// reason is shown.
    fn finish_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(drag) = open.drag.take() else {
            return;
        };
        match drag {
            Drag::Node { id, from, .. } => {
                let moved = open.graph.node(id).is_some_and(|n| (n.x, n.y) != from);
                if moved {
                    open.history.record_move(&open.graph, id, from);
                    self.save_open(window, cx);
                }
            }
            Drag::Link {
                from,
                target: Some(to),
                ..
            } => match open.history.add_requires(&mut open.graph, from, to) {
                Ok(_) => self.save_open(window, cx),
                Err(e) => report(window, cx, format!("Can't link these concepts: {e}.")),
            },
            Drag::Link { target: None, .. } | Drag::Pan { .. } => {}
        }
        cx.notify();
    }

    fn reset_view(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.viewport = Viewport::default();
            cx.notify();
        }
    }

    /// The title field over the concept being renamed, placed on the canvas
    /// at the node's current pan and zoom (at least 120 px wide, so it stays
    /// usable when zoomed out).
    fn rename_field(&self, open: &OpenMap, cx: &Context<Self>) -> Option<impl IntoElement> {
        let renaming = open.renaming.as_ref()?;
        let node = open.graph.node(renaming.id)?;
        let view = open.viewport;
        Some(
            div()
                .absolute()
                .left(px(view.pan.0 + node.x * view.zoom))
                .top(px(view.pan.1 + node.y * view.zoom))
                .w(px((NODE_W * view.zoom).max(120.)))
                .h(px(NODE_H * view.zoom))
                .flex()
                .items_center()
                // Clicks in the field are for the field, not the canvas
                // behind it (which would finish the rename or drag the node).
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_action(
                    cx.listener(|this, _: &Escape, window, cx| this.cancel_rename(window, cx)),
                )
                .child(Input::new(&renaming.input).small()),
        )
    }

    /// The open map's header and canvas.
    fn graph_pane(&self, open: &OpenMap, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let marks = Marks {
            hovered: open.hovered,
            selected: match open.selected {
                Some(Selection::Node(id)) => Some(id),
                _ => None,
            },
            selected_link: match open.selected {
                Some(Selection::Link(id)) => Some(id),
                _ => None,
            },
            // The handle shows on the hovered concept, but not mid-drag.
            handle: open.hovered.filter(|_| open.drag.is_none()),
            link: match &open.drag {
                Some(Drag::Link { from, to, target }) => Some(LinkPreview {
                    from: *from,
                    to: *to,
                    target: target.map(|t| (t, open.graph.check_requires(*from, t).is_ok())),
                }),
                _ => None,
            },
        };
        let scene = Scene::new(&open.graph, open.viewport, &marks, Colors::new(theme));
        let summary = match (open.graph.nodes().len(), open.graph.edges().len()) {
            (0, _) => "No concepts yet: double-click the canvas to add one".to_string(),
            (nodes, edges) => format!(
                "{nodes} concept{} · {edges} link{} · {:.0}%",
                if nodes == 1 { "" } else { "s" },
                if edges == 1 { "" } else { "s" },
                open.viewport.zoom * 100.
            ),
        };
        let canvas_bounds = self.canvas_bounds.clone();
        let editor = cx.entity().downgrade();
        let menu_editor = editor.clone();

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(SharedString::from(open.graph.map().name.clone())),
                    )
                    .child(div().text_sm().text_color(muted).child(summary))
                    .child(div().flex_1())
                    .child(
                        Button::new("undo")
                            .ghost()
                            .label("Undo")
                            .disabled(!open.history.can_undo())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.step_history(true, window, cx)
                            })),
                    )
                    .child(
                        Button::new("redo")
                            .ghost()
                            .label("Redo")
                            .disabled(!open.history.can_redo())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.step_history(false, window, cx)
                            })),
                    )
                    .child(
                        Button::new("add-concept")
                            .ghost()
                            .label("Add concept")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_concept_in_view(window, cx)
                            })),
                    )
                    .child(
                        Button::new("auto-layout")
                            .ghost()
                            .label("Auto-layout")
                            .disabled(open.graph.nodes().is_empty() || open.layout_task.is_some())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.auto_layout(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("reset-view")
                            .ghost()
                            .label("Reset view")
                            .on_click(cx.listener(|this, _, _, cx| this.reset_view(cx))),
                    ),
            )
            .child(
                div()
                    .id("graph-canvas")
                    .key_context(CANVAS_CONTEXT)
                    .track_focus(&self.canvas_focus)
                    .relative()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .on_action(cx.listener(Self::delete_action))
                    .on_action(cx.listener(Self::undo_action))
                    .on_action(cx.listener(Self::redo_action))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::canvas_right_down))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::canvas_mouse_down))
                    .on_mouse_move(cx.listener(Self::canvas_mouse_move))
                    .on_hover(cx.listener(Self::canvas_hover))
                    .on_scroll(cx.listener(Self::canvas_scroll))
                    .child(
                        canvas(
                            move |bounds, _, _| canvas_bounds.set(bounds),
                            move |bounds, (), window, cx| {
                                // Keep nodes panned past the edge off the header.
                                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                    scene.paint(bounds, window, cx)
                                });
                                let moved = editor.clone();
                                window.on_mouse_event(
                                    move |event: &MouseMoveEvent, phase, window, cx| {
                                        if phase.bubble() {
                                            moved
                                                .update(cx, |this, cx| {
                                                    this.drag_moved(event, window, cx)
                                                })
                                                .ok();
                                        }
                                    },
                                );
                                window.on_mouse_event(
                                    move |event: &MouseUpEvent, phase, window, cx| {
                                        if phase.bubble() {
                                            editor
                                                .update(cx, |this, cx| {
                                                    this.drag_ended(event, window, cx)
                                                })
                                                .ok();
                                        }
                                    },
                                );
                            },
                        )
                        .size_full(),
                    )
                    .children(self.rename_field(open, cx))
                    // Built after `canvas_right_down` has selected what was
                    // clicked (the menu is built a frame later).
                    .context_menu(move |menu, _, cx| match menu_editor.upgrade() {
                        Some(editor) => editor.read(cx).canvas_menu(menu, menu_editor.clone()),
                        None => menu,
                    }),
            )
    }
}

/// Shows an error as a notification. Deferred, because the window's
/// notification layer doesn't exist yet while the editor is being built.
fn report(window: &mut Window, cx: &mut App, message: String) {
    window.defer(cx, move |window, cx| window.push_notification(message, cx));
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open_id = self.open.as_ref().map(|m| m.graph.map().id);
        let editor = cx.entity().downgrade();
        let items: Vec<SidebarMenuItem> = self
            .maps
            .iter()
            .map(|map| {
                let id = map.id;
                let editor = editor.clone();
                SidebarMenuItem::new(map.name.clone())
                    .active(open_id == Some(id))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_map(id, window, cx)))
                    .context_menu(move |menu, _, _| {
                        let (rename, delete) = (editor.clone(), editor.clone());
                        menu.item(
                            PopupMenuItem::new("Rename…").on_click(move |_, window, cx| {
                                rename
                                    .update(cx, |this, cx| {
                                        this.name_dialog(NameAction::Rename(id), window, cx)
                                    })
                                    .ok();
                            }),
                        )
                        .item(
                            PopupMenuItem::new("Delete…").danger().on_click(
                                move |_, window, cx| {
                                    delete
                                        .update(cx, |this, cx| this.delete_dialog(id, window, cx))
                                        .ok();
                                },
                            ),
                        )
                    })
            })
            .collect();

        let sidebar =
            Sidebar::new("maps")
                .collapsible(false)
                .header(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Maps"))
                        .child(Button::new("new-map").ghost().label("New map").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.name_dialog(NameAction::Create, window, cx)
                            }),
                        )),
                )
                .child(SidebarMenu::new().children(items));

        let main = match &self.open {
            Some(open) => self.graph_pane(open, cx).into_any_element(),
            None => v_flex()
                .size_full()
                .gap_2()
                .items_center()
                .justify_center()
                .child("Create a map to start.")
                .child(
                    Button::new("first-map")
                        .primary()
                        .label("New map")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.name_dialog(NameAction::Create, window, cx)
                        })),
                )
                .into_any_element(),
        };

        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(sidebar)
            .child(div().flex_1().h_full().overflow_hidden().child(main))
    }
}
