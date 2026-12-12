//! The main window: a sidebar of maps and the open map.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;
use nella_core::Uuid;
use nella_core::history::History;
use nella_core::layout::{self, Arrangement, LayoutError, Spacing};
use nella_core::model::{Edge, EdgeKind, Map, MapGraph, Tint, now_millis};
use nella_core::review::Review;
use nella_core::schedule::{Card, Scheduler};
use nella_core::settings::Settings;
use nella_core::skill_tree::{self, Standing};
use nella_core::store::Store;

use crate::graph_view::{
    self, Colors, LinkPreview, Marks, NODE_H, NODE_W, Pos, Scene, SceneCache, Viewport,
};
use crate::math::MathCache;
use crate::overlay::{Meter, Overlay};
use crate::theme;
use crate::title_bar;

mod detail;
mod due;
mod files;
mod follow_up;
mod generate;
mod history;
mod lanes;
mod related;
mod review;
mod settings;
mod stats;
mod study;

use detail::Detail;
use files::ExportFormat;
use follow_up::CardReview;
use generate::Generating;
use lanes::LaneKey;
use review::Reviewing;
use study::Study;

/// Title of a concept that has just been added.
/// How the settings ask requires-links to be drawn.
fn link_options(settings: &Settings) -> graph_view::LinkOptions {
    graph_view::LinkOptions {
        style: settings.link_style(),
        ends: settings.link_ends(),
    }
}

const NEW_CONCEPT: &str = "New concept";

/// What an entry of the Auto-layout menu asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    /// One of the arrangements that need nothing but the links.
    Arrange(Arrangement),
    /// Lanes (`Arrangement::ByGroup`) made from this.
    Lanes(LaneKey),
}

/// What an auto-layout was asked for: a choice, for the whole map or for the
/// concepts that were selected when it was asked.
#[derive(Clone)]
struct LayoutJob {
    choice: Choice,
    /// `None` for the whole map.
    within: Option<HashSet<Uuid>>,
}

/// The top-left corner of the box around the concepts in `within` (the origin
/// if it is `None` or holds none of the map's concepts).
fn corner_of(graph: &MapGraph, within: Option<&HashSet<Uuid>>) -> Pos {
    let Some(within) = within else {
        return (0., 0.);
    };
    let mut nodes = graph.nodes().iter().filter(|n| within.contains(&n.id));
    let Some(first) = nodes.next() else {
        return (0., 0.);
    };
    nodes.fold((first.x, first.y), |(x, y), n| (x.min(n.x), y.min(n.y)))
}

/// The Auto-layout menu: each choice with its label.
const ARRANGEMENTS: [(Choice, &str); 13] = [
    (Choice::Arrange(Arrangement::TopDown), "Top to bottom"),
    (Choice::Arrange(Arrangement::BottomUp), "Bottom to top"),
    (Choice::Arrange(Arrangement::LeftToRight), "Left to right"),
    (Choice::Arrange(Arrangement::Tree), "Tree"),
    (Choice::Arrange(Arrangement::Outline), "Outline"),
    (Choice::Arrange(Arrangement::Radial), "Radial (compact)"),
    (
        Choice::Arrange(Arrangement::RadialSpread),
        "Radial (spread out)",
    ),
    (Choice::Lanes(LaneKey::Color), "By color label"),
    (Choice::Lanes(LaneKey::State), "By state"),
    (Choice::Lanes(LaneKey::Due), "By due"),
    (Choice::Arrange(Arrangement::Clusters), "Connected groups"),
    (Choice::Arrange(Arrangement::Spiral), "Spiral"),
    (Choice::Arrange(Arrangement::Grid), "Compact grid"),
];

/// A drag on the canvas, from left-button down until it's released.
enum Drag {
    /// Moving the view: the pointer's last position.
    Pan { last: Point<Pixels> },
    /// Moving the selected concepts by the grabbed one, `id`. `start` is
    /// where the pointer went down and `from` where each moving concept was
    /// then (graph units).
    Nodes {
        id: Uuid,
        start: Pos,
        from: Vec<(Uuid, Pos)>,
    },
    /// Ctrl+drag on empty canvas: selects the concepts the box from `start`
    /// to `end` (graph units) touches, on top of `base`, the concepts
    /// selected when the drag began.
    SelectBox {
        start: Pos,
        end: Pos,
        base: HashSet<Uuid>,
    },
    /// Dragging a link out of concept `from`'s handle: a requires-link from
    /// the one under the concept, a related link from the one on its right
    /// (`kind`). `to` is the pointer (graph units); `target` the other
    /// concept under it, if any.
    Link {
        kind: EdgeKind,
        from: Uuid,
        to: Pos,
        target: Option<Uuid>,
    },
}

actions!(
    nella,
    [
        /// Deletes the selected concepts (with their links) or link.
        DeleteSelection,
        /// Selects every concept of the open map.
        SelectAllConcepts,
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
        KeyBinding::new("ctrl-a", SelectAllConcepts, Some(CANVAS_CONTEXT)),
    ]);
}

/// A concept's title cut to fit a menu entry.
fn short_title(title: &str) -> String {
    const MAX: usize = 24;
    let title = title.trim();
    if title.chars().count() <= MAX {
        title.to_string()
    } else {
        let cut: String = title.chars().take(MAX).collect();
        format!("{}…", cut.trim_end())
    }
}

/// What is selected on the canvas: concepts, or one link, never both.
#[derive(Default)]
struct Selection {
    nodes: HashSet<Uuid>,
    link: Option<Uuid>,
}

impl Selection {
    fn node(id: Uuid) -> Self {
        Self {
            nodes: HashSet::from([id]),
            link: None,
        }
    }

    fn link(id: Uuid) -> Self {
        Self {
            nodes: HashSet::new(),
            link: Some(id),
        }
    }

    /// Ctrl+click: adds the concept, or removes it if it was selected.
    fn toggle(&mut self, id: Uuid) {
        self.link = None;
        if !self.nodes.remove(&id) {
            self.nodes.insert(id);
        }
    }

    /// Drops whatever is no longer in the map.
    fn retain_existing(&mut self, graph: &MapGraph) {
        self.nodes.retain(|&id| graph.node(id).is_some());
        self.link = self
            .link
            .filter(|&id| graph.edges().iter().any(|e| e.id == id));
    }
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
    /// Which side each concept's related-link handle is on: the side the
    /// pointer was last nearer to while over that concept.
    handle_sides: HashMap<Uuid, graph_view::HandleSide>,
    selected: Selection,
    drag: Option<Drag>,
    renaming: Option<Renaming>,
    /// The panel for the one selected concept; kept in step with the map
    /// by `Editor::sync_detail`.
    detail: Option<Detail>,
    /// Where the canvas was last right-clicked (graph units), for the
    /// menu's "Add concept here".
    menu_at: Pos,
    /// The auto-layout being computed, if any. Dropped (and so cancelled)
    /// with the map when another one is opened.
    layout_task: Option<Task<()>>,
    /// The AI request in flight, if any (one at a time). Dropped with the
    /// map, so an answer for a map that was closed is ignored.
    generating: Option<Generating>,
    /// The review screen, if one is open; it replaces the graph. Dropped
    /// with the map.
    review: Option<Reviewing>,
    /// A follow-up card being answered; like `review` it replaces the
    /// graph. Dropped with the map.
    card_review: Option<CardReview>,
    /// A study session (everything due in a row), if one is running; the
    /// review and card screens open from it one after the other. Dropped
    /// with the map.
    study: Option<Study>,
    /// The misconception cards of the map (cleared ones too), filled
    /// together with `cards` (`nella_core::card`).
    follow_ups: Vec<nella_core::card::Card>,
    /// The schedule of each reviewed concept, worked out from the saved
    /// reviews. `None` until `Editor::sync_cards` fills it; a new retention
    /// empties it again (every card changes). A saved review only adds its
    /// concept to `reviewed`, and `sync_cards` redoes that card.
    cards: Option<HashMap<Uuid, Card>>,
    /// Every saved review of the map, newest first, kept in step with the
    /// database so that `sync_cards` doesn't read them all again after each
    /// review (about 70 ms for 28,000). `None` until `sync_cards` has read
    /// them.
    reviews: Option<Vec<Review>>,
    /// The concepts reviewed since `cards` were worked out.
    reviewed: Vec<Uuid>,
    /// Set when a card answer was saved: `sync_cards` redoes `follow_ups`
    /// and `pulled` (the cards of the schedule are unchanged).
    refresh: bool,
    /// The concepts whose newest review was not Again, filled together with
    /// `cards`. The skill-tree standing is worked out from it and the
    /// current links on every frame, so editing a link updates the map at
    /// once.
    passed: HashSet<Uuid>,
    /// Prerequisite → the dependents whose failed review pulled it in
    /// (`skill_tree::pulled_in`), filled with `cards`. It depends on the
    /// links as well as the reviews, so `links` remembers the links it was
    /// worked out for and `sync_cards` redoes it when they change.
    pulled: HashMap<Uuid, Vec<Uuid>>,
    /// `MapGraph::structure` when `follow_ups` and `pulled` were worked out.
    /// `sync_cards` redoes them when the graph's number is another, so a
    /// concept deleted or restored (undo) is picked up too. 0 before the
    /// first time (no graph has that number).
    structure: u64,
    /// Counts the times `sync_cards` replaced `passed`.
    passed_version: u64,
    /// `standings`, kept until the map's structure or `passed` changes.
    standings: RefCell<Option<KeptStandings>>,
    /// What `Scene::new` keeps from one redraw to the next.
    scene_cache: RefCell<SceneCache>,
}

/// The standings of a map with what they were worked out from.
struct KeptStandings {
    structure: u64,
    passed_version: u64,
    standings: Rc<HashMap<Uuid, Standing>>,
}

impl OpenMap {
    /// Open, locked or at risk for every concept. Empty (everything open)
    /// until `sync_cards` has read the reviews, so the map doesn't flash
    /// locked for a frame. Worked out again only when the concepts, key
    /// points or links or `passed` change (about 2 ms for 14,800 concepts,
    /// which a redraw would spend every time).
    fn standings(&self) -> Rc<HashMap<Uuid, Standing>> {
        if self.cards.is_none() {
            return Rc::default();
        }
        let (structure, passed_version) = (self.graph.structure(), self.passed_version);
        let mut kept = self.standings.borrow_mut();
        if let Some(k) = kept.as_ref()
            && (k.structure, k.passed_version) == (structure, passed_version)
        {
            return Rc::clone(&k.standings);
        }
        let standings = Rc::new(skill_tree::standings_from(&self.graph, &self.passed));
        *kept = Some(KeptStandings {
            structure,
            passed_version,
            standings: Rc::clone(&standings),
        });
        standings
    }

    fn new(graph: MapGraph) -> Self {
        Self {
            graph,
            history: History::new(),
            viewport: Viewport::default(),
            hovered: None,
            handle_sides: HashMap::new(),
            selected: Selection::default(),
            drag: None,
            renaming: None,
            detail: None,
            menu_at: (0., 0.),
            layout_task: None,
            generating: None,
            review: None,
            card_review: None,
            study: None,
            follow_ups: Vec::new(),
            cards: None,
            reviews: None,
            reviewed: Vec::new(),
            refresh: false,
            passed: HashSet::new(),
            pulled: HashMap::new(),
            structure: 0,
            passed_version: 0,
            standings: RefCell::new(None),
            scene_cache: RefCell::default(),
        }
    }

    /// The selected concepts with where they are, in map order.
    fn selected_nodes(&self) -> Vec<(Uuid, Pos)> {
        self.graph
            .nodes()
            .iter()
            .filter(|n| self.selected.nodes.contains(&n.id))
            .map(|n| (n.id, (n.x, n.y)))
            .collect()
    }

    /// The side of a concept's related-link handle.
    fn handle_side(&self, id: Uuid) -> graph_view::HandleSide {
        self.handle_sides.get(&id).copied().unwrap_or_default()
    }

    /// What a pick from the Auto-layout menu asks for: the selected concepts
    /// if there are two or more, else the whole map.
    fn layout_job(&self, choice: Choice) -> LayoutJob {
        let within = (self.selected.nodes.len() >= 2).then(|| self.selected.nodes.clone());
        LayoutJob { choice, within }
    }

    /// The concepts that show a link handle: the hovered one, and the
    /// selected one if it is the only one. None while dragging.
    fn handle_owners(&self) -> Vec<Uuid> {
        if self.drag.is_some() {
            return Vec::new();
        }
        let mut owners: Vec<Uuid> = self.hovered.into_iter().collect();
        if self.selected.nodes.len() == 1
            && let Some(&id) = self.selected.nodes.iter().next()
            && !owners.contains(&id)
        {
            owners.push(id);
        }
        owners
    }
}

/// Links as pairs of indices into a map's concepts.
type IndexPairs = Vec<(usize, usize)>;

/// What an auto-layout is computed from: the concepts in map order and the
/// links between them. Positions don't matter, as the layout replaces them.
#[derive(Default, PartialEq)]
struct Shape {
    nodes: Vec<Uuid>,
    links: Vec<(Uuid, Uuid)>,
    related: Vec<(Uuid, Uuid)>,
}

impl Shape {
    /// The concepts in `within` (all of them if `None`), in map order, and the
    /// links between two of them.
    fn of(graph: &MapGraph, within: Option<&HashSet<Uuid>>) -> Self {
        let keep = |id: &Uuid| within.is_none_or(|w| w.contains(id));
        let ends = |e: &Edge| keep(&e.from_node) && keep(&e.to_node);
        Self {
            nodes: graph.nodes().iter().map(|n| n.id).filter(keep).collect(),
            links: graph
                .requires_edges()
                .filter(|e| ends(e))
                .map(|e| (e.from_node, e.to_node))
                .collect(),
            related: graph
                .related_edges()
                .filter(|e| ends(e))
                .map(|e| (e.from_node, e.to_node))
                .collect(),
        }
    }

    /// The links as `(prerequisite, dependent)` indices into `nodes`, as
    /// `layout::layout` takes them, and the related links as index pairs.
    fn link_indices(&self) -> (IndexPairs, IndexPairs) {
        let index: HashMap<Uuid, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        let indices = |pairs: &[(Uuid, Uuid)]| -> IndexPairs {
            pairs
                .iter()
                .filter_map(|(a, b)| Some((*index.get(a)?, *index.get(b)?)))
                .collect()
        };
        (indices(&self.links), indices(&self.related))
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
    /// The AI key and model, read from `settings_path` at startup.
    settings: Settings,
    /// The settings file; `None` if the app couldn't find a folder for it.
    settings_path: Option<PathBuf>,
    /// Works out when concepts are due from their reviews.
    scheduler: Scheduler,
    /// Drawn LaTeX formulas, kept between frames (`crate::math`).
    math: MathCache,
    /// The performance overlay's timings, filled only while it is shown.
    meter: Rc<RefCell<Meter>>,
}

impl Editor {
    /// Lists the maps and opens the most recently changed one.
    pub fn new(
        store: Store,
        settings_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // A file that can't be read is not replaced until the user saves.
        let settings = match &settings_path {
            Some(path) => Settings::load(path).unwrap_or_else(|e| {
                report(
                    window,
                    cx,
                    format!(
                        "Couldn't read {}: {e}. Saving the settings will replace it.",
                        path.display()
                    ),
                );
                Settings::default()
            }),
            None => Settings::default(),
        };
        theme::apply(settings.theme(), window, cx);
        let scheduler = Scheduler::with_retention(settings.desired_retention());
        let mut editor = Self {
            store,
            maps: Vec::new(),
            open: None,
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            canvas_focus: cx.focus_handle(),
            settings,
            settings_path,
            scheduler,
            math: MathCache::default(),
            meter: Rc::default(),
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
                report(window, cx, "This map no longer exists.");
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
        // Clicking the sidebar focuses it; move on to the canvas, where the
        // keyboard shortcuts work.
        self.canvas_focus.focus(window, cx);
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
        open.selected = Selection::node(id);
        self.save_open(window, cx);
        self.start_rename(id, true, window, cx);
    }

    /// Opens the title field over concept `id` and puts the cursor in it.
    /// Enter (or clicking elsewhere) keeps the new title, Escape drops it.
    /// Finishes any other rename first.
    ///
    /// For a concept just added (`fresh`) the field starts empty and shows the
    /// placeholder title in grey, so typing needs no deleting; leaving it
    /// empty keeps that title. Otherwise the field holds the current title,
    /// selected so typing replaces it.
    fn start_rename(&mut self, id: Uuid, fresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        let Some(title) = self
            .open
            .as_ref()
            .and_then(|open| open.graph.node(id))
            .map(|node| node.title.clone())
        else {
            return;
        };
        let input = cx.new(|cx| {
            if fresh {
                InputState::new(window, cx).placeholder(title)
            } else {
                InputState::new(window, cx).default_value(title)
            }
        });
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
        // This usually runs inside a mouse-down on the canvas, and GPUI then
        // gives the canvas the focus (after our handler) unless told not to:
        // the field would lose the cursor the moment it opened.
        window.prevent_default();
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
        }
        // Each rename is its own step, even of the same concept, and a
        // concept added earlier no longer joins it.
        open.history.seal();
        if changed {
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
            // A later rename of a just-added concept is its own step.
            open.history.seal();
            self.canvas_focus.focus(window, cx);
            cx.notify();
        }
    }

    /// Deletes the selected concepts (with their links) or link: one undo
    /// step, then saves. Ends any drag, which might involve them.
    fn delete_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let ids: Vec<Uuid> = open
            .selected_nodes()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let removed = match std::mem::take(&mut open.selected).link {
            Some(id) => open.history.remove_edge(&mut open.graph, id),
            None => {
                if open.renaming.as_ref().is_some_and(|r| ids.contains(&r.id)) {
                    open.renaming = None;
                }
                if open.hovered.is_some_and(|id| ids.contains(&id)) {
                    open.hovered = None;
                }
                open.history.batch(&mut open.graph, |history, graph| {
                    let mut removed = false;
                    for &id in &ids {
                        removed |= history.remove_node(graph, id);
                    }
                    removed
                })
            }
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

    /// Ctrl+A on the canvas.
    fn select_all_action(&mut self, _: &SelectAllConcepts, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.selected = Selection {
                nodes: open.graph.nodes().iter().map(|n| n.id).collect(),
                link: None,
            };
            cx.notify();
        }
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
                open.selected.retain_existing(graph);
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
    /// (or nothing), so the menu that opens next offers the right items. A
    /// concept that is already selected keeps the whole selection, so the
    /// menu can delete it all.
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
        // Concepts first, as they paint over links.
        match graph_view::hit_test(&open.graph, &open.selected.nodes, at) {
            Some(id) if open.selected.nodes.contains(&id) => {}
            Some(id) => open.selected = Selection::node(id),
            None => {
                open.selected = graph_view::hit_link(
                    &open.graph,
                    link_options(&self.settings),
                    at,
                    open.viewport.zoom,
                )
                .map_or_else(Selection::default, Selection::link);
            }
        }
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
        if open.selected.link.is_some() {
            return menu.item(PopupMenuItem::new("Delete link").danger().on_click(delete));
        }
        let count = open.selected.nodes.len();
        match open.selected.nodes.iter().next() {
            Some(&id) if count == 1 => menu
                .item(PopupMenuItem::new("Rename").on_click(move |_, window, cx| {
                    editor
                        .update(cx, |this, cx| this.start_rename(id, false, window, cx))
                        .ok();
                }))
                .item(
                    PopupMenuItem::new("Delete concept")
                        .danger()
                        .on_click(delete),
                ),
            Some(_) => menu.item(
                PopupMenuItem::new(format!("Delete {count} concepts"))
                    .danger()
                    .on_click(delete),
            ),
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

    /// The header's "Auto-layout" menu: computes the chosen arrangement
    /// (`layout::arrange`) of the whole map, or of the selected concepts, on a
    /// background thread; `apply_layout` takes it from there.
    fn auto_layout(&mut self, job: LayoutJob, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        let Some(open) = &mut self.open else {
            return;
        };
        let shape = Shape::of(&open.graph, job.within.as_ref());
        let count = shape.nodes.len();
        let (links, related) = shape.link_indices();
        let spacing = Spacing {
            node_width: NODE_W,
            node_height: NODE_H,
            ..Spacing::default()
        };
        let (arrangement, groups) = match job.choice {
            Choice::Arrange(arrangement) => (arrangement, Vec::new()),
            Choice::Lanes(key) => {
                let groups = key.groups(open, now_millis());
                // The lanes of a few concepts: only theirs, in map order.
                let groups = match &job.within {
                    Some(within) => open
                        .graph
                        .nodes()
                        .iter()
                        .zip(groups)
                        .filter(|(n, _)| within.contains(&n.id))
                        .map(|(_, group)| group)
                        .collect(),
                    None => groups,
                };
                (Arrangement::ByGroup, groups)
            }
        };
        let task = cx.background_spawn(async move {
            layout::arrange_grouped(arrangement, count, &links, &related, &groups, &spacing)
        });
        open.layout_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.apply_layout(job, shape, result, window, cx)
            })
            .ok();
        }));
        cx.notify();
    }

    /// Moves every concept of the job to its computed place as one undo step
    /// and saves. A whole map is reset to the origin and the view too, so the
    /// layout's top-left is in sight; a few concepts keep their corner and the
    /// view. If concepts or links changed while the layout ran, starts over
    /// instead.
    fn apply_layout(
        &mut self,
        job: LayoutJob,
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
        if Shape::of(&open.graph, job.within.as_ref()) != shape {
            self.auto_layout(job, window, cx);
            return;
        }
        // A few concepts keep the corner they had; the whole map starts at
        // the origin.
        let (left, top) = corner_of(&open.graph, job.within.as_ref());
        // One step and one pass over the map (a `move_node` per concept looks
        // each up by scanning: about 300 ms for 14,800 concepts).
        let places: Vec<(Uuid, f32, f32)> = shape
            .nodes
            .iter()
            .zip(&positions)
            .map(|(&id, &(x, y))| (id, left + x, top + y))
            .collect();
        open.history.move_nodes(&mut open.graph, &places);
        // The view stays where it is for a few concepts.
        if job.within.is_none() {
            open.viewport = Viewport::default();
        }
        self.save_open(window, cx);
        cx.notify();
    }

    /// Left button down on the canvas. On a concept: opens its title field
    /// on a double-click; with Ctrl (Cmd on a Mac), adds it to the selection
    /// or removes it;
    /// otherwise selects it (unless it's already selected) and starts moving
    /// the selection. On empty space: with Ctrl, starts a selection box;
    /// otherwise clears the selection (or selects the link clicked) and
    /// starts panning, or adds a concept there on a double-click. Any open
    /// title field is finished first.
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
        // A handle (on the hovered or the selected concept) starts a link.
        let handle = open
            .handle_owners()
            .into_iter()
            .filter_map(|id| open.graph.node(id))
            .find_map(|node| {
                graph_view::handle_at(node, at, open.viewport.zoom, open.handle_side(node.id))
                    .map(|kind| (node.id, kind))
            });
        if let Some((from, kind)) = handle {
            open.drag = Some(Drag::Link {
                kind,
                from,
                to: at,
                target: None,
            });
            cx.notify();
            return;
        }
        let shift = event.modifiers.shift;
        // Ctrl on Linux and Windows, Cmd on a Mac (where Ctrl+click is a
        // right click).
        let multi = event.modifiers.secondary(cx);
        let hit = graph_view::hit_test(&open.graph, &open.selected.nodes, at);
        // Alt (with Shift: a related link) turns a drag that starts anywhere
        // on a concept into a link, so the small handles aren't the only way.
        if let (Some(from), Some(kind)) =
            (hit, graph_view::link_gesture(event.modifiers.alt, shift))
        {
            open.drag = Some(Drag::Link {
                kind,
                from,
                to: at,
                target: None,
            });
            cx.notify();
            return;
        }
        match hit {
            Some(id) if event.click_count == 2 => {
                self.start_rename(id, false, window, cx);
                return;
            }
            Some(id) if multi => open.selected.toggle(id),
            Some(id) => {
                if !open.selected.nodes.contains(&id) {
                    open.selected = Selection::node(id);
                }
                open.drag = Some(Drag::Nodes {
                    id,
                    start: at,
                    from: open.selected_nodes(),
                });
            }
            None if multi => {
                open.selected.link = None;
                open.drag = Some(Drag::SelectBox {
                    start: at,
                    end: at,
                    base: open.selected.nodes.clone(),
                });
            }
            None => {
                let link = graph_view::hit_link(
                    &open.graph,
                    link_options(&self.settings),
                    at,
                    open.viewport.zoom,
                );
                if link.is_none() && event.click_count == 2 {
                    self.add_concept(at, window, cx);
                    return;
                }
                // A link is selected by clicking it; dragging still pans.
                open.selected = link.map_or_else(Selection::default, Selection::link);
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
        // The handles stick out of their concept: keep that concept hovered
        // while the pointer is on one, or the handle would vanish.
        let on_its_handle = open
            .hovered
            .and_then(|id| open.graph.node(id))
            .is_some_and(|node| {
                graph_view::handle_at(node, at, open.viewport.zoom, open.handle_side(node.id))
                    .is_some()
            });
        let hovered = if on_its_handle {
            open.hovered
        } else {
            graph_view::hit_test(&open.graph, &open.selected.nodes, at)
        };
        // The related handle goes to the side the pointer is nearer to; on
        // the handle itself the side stays, so it can't jump away.
        let mut changed = hovered != open.hovered;
        open.hovered = hovered;
        if let Some(node) = hovered.and_then(|id| open.graph.node(id))
            && !on_its_handle
        {
            let side = graph_view::HandleSide::nearest(node, at);
            let id = node.id;
            if side != open.handle_side(id) {
                open.handle_sides.insert(id, side);
                changed = true;
            }
        }
        if changed {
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
            Some(Drag::Nodes { start, from, .. }) => {
                let at = open.viewport.to_graph(origin, event.position);
                let (dx, dy) = (at.0 - start.0, at.1 - start.1);
                for &(id, (x, y)) in from.iter() {
                    open.graph.move_node(id, x + dx, y + dy);
                }
            }
            Some(Drag::SelectBox { start, end, base }) => {
                *end = open.viewport.to_graph(origin, event.position);
                let mut nodes = base.clone();
                nodes.extend(graph_view::nodes_in_box(&open.graph, *start, *end));
                open.selected = Selection { nodes, link: None };
            }
            Some(Drag::Link {
                from, to, target, ..
            }) => {
                let at = open.viewport.to_graph(origin, event.position);
                *to = at;
                *target = graph_view::hit_test(&open.graph, &open.selected.nodes, at)
                    .filter(|id| id != from);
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

    /// Ends the current drag, if any. Moved concepts become one undo step
    /// and are saved; a click without movement selects just the concept
    /// clicked. A link dropped on another concept is added (one undo step,
    /// saved) or, if refused, the reason is shown. A selection box leaves
    /// its selection.
    fn finish_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(drag) = open.drag.take() else {
            return;
        };
        match drag {
            Drag::Nodes { id, from, .. } => {
                let graph = &open.graph;
                let moved = from
                    .iter()
                    .any(|&(n, p)| graph.node(n).is_some_and(|node| (node.x, node.y) != p));
                if moved {
                    open.history.batch(&mut open.graph, |history, graph| {
                        for &(n, p) in &from {
                            history.record_move(graph, n, p);
                        }
                    });
                    self.save_open(window, cx);
                } else {
                    // A click on one of several selected concepts.
                    open.selected = Selection::node(id);
                }
            }
            Drag::Link {
                kind,
                from,
                target: Some(to),
                ..
            } => {
                let added = match kind {
                    EdgeKind::Requires => open.history.add_requires(&mut open.graph, from, to),
                    EdgeKind::Related => open.history.add_related(&mut open.graph, from, to),
                };
                match added {
                    Ok(_) => self.save_open(window, cx),
                    Err(e) => report(window, cx, format!("Can't link these concepts: {e}.")),
                }
            }
            Drag::Link { target: None, .. } | Drag::Pan { .. } | Drag::SelectBox { .. } => {}
        }
        cx.notify();
    }

    /// Links two concepts from the header's Link menu: a requires-link with
    /// `from` as the prerequisite, or a related link.
    fn link_pair(
        &mut self,
        kind: EdgeKind,
        from: Uuid,
        to: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        let added = match kind {
            EdgeKind::Requires => open.history.add_requires(&mut open.graph, from, to),
            EdgeKind::Related => open.history.add_related(&mut open.graph, from, to),
        };
        match added {
            Ok(_) => self.save_open(window, cx),
            Err(e) => report(window, cx, format!("Can't link these concepts: {e}.")),
        }
        cx.notify();
    }

    /// The header's Color menu: sets (or with `None` clears) the color
    /// label of every selected concept, as one undo step.
    fn set_color(&mut self, tint: Option<Tint>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let ids: Vec<Uuid> = open.selected.nodes.iter().copied().collect();
        if ids.is_empty() {
            return;
        }
        open.history.batch(&mut open.graph, |history, graph| {
            for &id in &ids {
                history.set_color(graph, id, tint);
            }
        });
        self.save_open(window, cx);
        cx.notify();
    }

    fn reset_view(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.viewport = Viewport::default();
            cx.notify();
        }
    }

    /// The header's "Fit" button: zooms and pans to show every concept.
    fn fit_view(&mut self, cx: &mut Context<Self>) {
        let size = self.canvas_bounds.get().size;
        let Some(open) = &mut self.open else {
            return;
        };
        let nodes = open.graph.nodes();
        if nodes.is_empty() {
            return;
        }
        let (mut min, mut max) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
        for node in nodes {
            min = (min.0.min(node.x), min.1.min(node.y));
            max = (max.0.max(node.x + NODE_W), max.1.max(node.y + NODE_H));
        }
        let size = (f32::from(size.width), f32::from(size.height));
        open.viewport = Viewport::fit((min, max), size);
        cx.notify();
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
        let standings = open.standings();
        let shaky = nella_core::card::shaky(&open.follow_ups);
        // The titles of reviewed concepts fade with their recall. It is worked
        // out here, so it is as old as the last redraw (like the Due count).
        let now = now_millis();
        let recall: HashMap<Uuid, f32> = open
            .cards
            .iter()
            .flatten()
            .map(|(&id, card)| (id, self.scheduler.recall(card, now)))
            .collect();
        let marks = Marks {
            standings,
            shaky: &shaky,
            recall: &recall,
            hovered: open.hovered,
            selected: &open.selected.nodes,
            selected_link: open.selected.link,
            handles: open.handle_owners(),
            handle_sides: &open.handle_sides,
            link: match &open.drag {
                Some(Drag::Link {
                    kind,
                    from,
                    to,
                    target,
                }) => Some(LinkPreview {
                    kind: *kind,
                    from: *from,
                    to: *to,
                    target: target.map(|t| {
                        let check = match kind {
                            EdgeKind::Requires => open.graph.check_requires(*from, t),
                            EdgeKind::Related => open.graph.check_related(*from, t),
                        };
                        (t, check.is_ok())
                    }),
                }),
                _ => None,
            },
            selection_box: match &open.drag {
                Some(Drag::SelectBox { start, end, .. }) => Some((*start, *end)),
                _ => None,
            },
            renaming: open.renaming.as_ref().map(|r| r.id),
        };
        let scene = Scene::new(
            &open.graph,
            &mut open.scene_cache.borrow_mut(),
            open.viewport,
            &marks,
            link_options(&self.settings),
            Colors::new(theme),
        )
        .with_overlay(
            self.settings
                .performance_overlay()
                .then(|| Overlay::new(self.meter.clone(), &self.store)),
        );
        let selected = match open.selected.nodes.len() {
            0 | 1 => String::new(),
            n => format!(" · {n} selected"),
        };
        let summary = match (open.graph.nodes().len(), open.graph.edges().len()) {
            (0, _) => "No concepts yet: double-click the canvas to add one".to_string(),
            (nodes, edges) => format!(
                "{nodes} concept{} · {edges} link{}{selected} · {:.0}%",
                if nodes == 1 { "" } else { "s" },
                if edges == 1 { "" } else { "s" },
                open.viewport.zoom * 100.
            ),
        };
        let canvas_bounds = self.canvas_bounds.clone();
        let editor = cx.entity().downgrade();
        let menu_editor = editor.clone();
        let export_editor = editor.clone();
        let link_editor = editor.clone();
        let color_editor = editor.clone();
        let layout_editor = editor.clone();
        let nothing_selected = open.selected.nodes.is_empty();
        // The two selected concepts, in map order, for the Link menu.
        let pair: Vec<(Uuid, String)> = if open.selected.nodes.len() == 2 {
            open.graph
                .nodes()
                .iter()
                .filter(|n| open.selected.nodes.contains(&n.id))
                .map(|n| (n.id, short_title(&n.title)))
                .collect()
        } else {
            Vec::new()
        };

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_wrap()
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
                    .child(self.study_button(open, cx))
                    .child(self.due_button(open, cx))
                    .child(self.stats_button(cx))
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
                        Button::new("link-pair")
                            .ghost()
                            .label("Link")
                            .disabled(pair.len() != 2)
                            .dropdown_menu(move |menu, _, _| {
                                let [(a, a_name), (b, b_name)] = match pair.as_slice() {
                                    [first, second] => [first.clone(), second.clone()],
                                    _ => return menu,
                                };
                                let item = |label: String, kind: EdgeKind, from: Uuid, to: Uuid| {
                                    let editor = link_editor.clone();
                                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                                        editor
                                            .update(cx, |this, cx| {
                                                this.link_pair(kind, from, to, window, cx)
                                            })
                                            .ok();
                                    })
                                };
                                menu.item(item(
                                    format!("{b_name} requires {a_name}"),
                                    EdgeKind::Requires,
                                    a,
                                    b,
                                ))
                                .item(item(
                                    format!("{a_name} requires {b_name}"),
                                    EdgeKind::Requires,
                                    b,
                                    a,
                                ))
                                .item(item(
                                    format!("{a_name} and {b_name} are related"),
                                    EdgeKind::Related,
                                    a,
                                    b,
                                ))
                            }),
                    )
                    .child(
                        Button::new("color")
                            .ghost()
                            .label("Color")
                            .disabled(nothing_selected)
                            .dropdown_menu(move |menu, _, _| {
                                let item = |tint: Option<Tint>| {
                                    let label = match tint {
                                        Some(t) => {
                                            let name = t.name();
                                            let mut chars = name.chars();
                                            chars
                                                .next()
                                                .map(|c| c.to_uppercase().chain(chars).collect())
                                                .unwrap_or_default()
                                        }
                                        None => "No color".to_string(),
                                    };
                                    let editor = color_editor.clone();
                                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                                        editor
                                            .update(cx, |this, cx| this.set_color(tint, window, cx))
                                            .ok();
                                    })
                                };
                                Tint::ALL
                                    .into_iter()
                                    .fold(menu, |menu, t| menu.item(item(Some(t))))
                                    .item(item(None))
                            }),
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
                            .label(match open.selected.nodes.len() {
                                0 | 1 => "Auto-layout".to_string(),
                                n => format!("Auto-layout selection ({n})"),
                            })
                            .disabled(open.graph.nodes().is_empty() || open.layout_task.is_some())
                            .dropdown_menu(move |menu, _, _| {
                                ARRANGEMENTS.into_iter().fold(menu, |menu, (kind, label)| {
                                    let editor = layout_editor.clone();
                                    menu.item(PopupMenuItem::new(label).on_click(
                                        move |_, window, cx| {
                                            editor
                                                .update(cx, |this, cx| {
                                                    let Some(open) = &this.open else {
                                                        return;
                                                    };
                                                    let job = open.layout_job(kind);
                                                    this.auto_layout(job, window, cx)
                                                })
                                                .ok();
                                        },
                                    ))
                                })
                            }),
                    )
                    .child(
                        Button::new("fit-view")
                            .ghost()
                            .label("Fit")
                            .disabled(open.graph.nodes().is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.fit_view(cx))),
                    )
                    .child(
                        Button::new("reset-view")
                            .ghost()
                            .label("Reset view")
                            .on_click(cx.listener(|this, _, _, cx| this.reset_view(cx))),
                    )
                    .child(Button::new("export").ghost().label("Export").dropdown_menu(
                        move |menu, _, _| {
                            let item = |label: &'static str, format: ExportFormat| {
                                let editor = export_editor.clone();
                                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                                    editor
                                        .update(cx, |this, cx| this.export_open(format, window, cx))
                                        .ok();
                                })
                            };
                            menu.item(item("JSON (lossless backup)…", ExportFormat::Json))
                                .item(item("CSV (title, requires, notes)…", ExportFormat::Csv))
                                .item(item(
                                    "Reviews as CSV (for analysis)…",
                                    ExportFormat::Reviews,
                                ))
                        },
                    )),
            )
            .child(
                h_flex()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("graph-canvas")
                            .key_context(CANVAS_CONTEXT)
                            .track_focus(&self.canvas_focus)
                            .relative()
                            .flex_1()
                            .h_full()
                            .overflow_hidden()
                            .on_action(cx.listener(Self::delete_action))
                            .on_action(cx.listener(Self::select_all_action))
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
                                        window.with_content_mask(
                                            Some(ContentMask { bounds }),
                                            |window| scene.paint(bounds, window, cx),
                                        );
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
                                Some(editor) => {
                                    editor.read(cx).canvas_menu(menu, menu_editor.clone())
                                }
                                None => menu,
                            }),
                    )
                    .children(self.detail_panel(open, cx)),
            )
    }
}

/// Shows a notification: an error when given plain text, otherwise e.g. a
/// `Notification::success`. Deferred, because the window's notification
/// layer doesn't exist yet while the editor is being built.
fn report(window: &mut Window, cx: &mut App, note: impl Into<Notification>) {
    let note = note.into();
    window.defer(cx, move |window, cx| window.push_notification(note, cx));
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_detail(window, cx);
        self.sync_cards(window, cx);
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

        let sidebar = Sidebar::new("maps")
            .collapsible(false)
            .header(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Maps"))
                    .child(
                        h_flex()
                            .child(Button::new("import").ghost().label("Import…").on_click(
                                cx.listener(|this, _, window, cx| this.import_file(window, cx)),
                            ))
                            .child(Button::new("new-map").ghost().label("New map").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.name_dialog(NameAction::Create, window, cx)
                                }),
                            )),
                    ),
            )
            .child(SidebarMenu::new().children(items))
            .footer(
                Button::new("settings")
                    .ghost()
                    .label("Settings…")
                    .on_click(cx.listener(|this, _, window, cx| this.settings_dialog(window, cx))),
            );

        let main = match &self.open {
            Some(open) => match (&open.review, &open.card_review) {
                (Some(review), _) => self
                    .review_pane(review, &open.graph.map().name, cx)
                    .into_any_element(),
                (None, Some(card)) => self
                    .card_pane(card, &open.graph.map().name, cx)
                    .into_any_element(),
                (None, None) => self.graph_pane(open, cx).into_any_element(),
            },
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

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .children(title_bar::bar(window))
            .child(
                h_flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(sidebar)
                    .child(div().flex_1().h_full().overflow_hidden().child(main)),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use nella_core::Uuid;
    use nella_core::layout::Arrangement;
    use nella_core::model::MapGraph;

    use super::{Choice, OpenMap, Selection, Shape, corner_of};

    /// A requires b requires c, and c is related to d.
    fn map() -> (MapGraph, [Uuid; 4]) {
        let mut graph = MapGraph::new("Test");
        let a = graph.add_node("A", 50., 80.);
        let b = graph.add_node("B", 10., 200.);
        let c = graph.add_node("C", 300., 20.);
        let d = graph.add_node("D", 0., 0.);
        graph.add_requires(a, b).unwrap();
        graph.add_requires(b, c).unwrap();
        graph.add_related(c, d).unwrap();
        (graph, [a, b, c, d])
    }

    #[test]
    fn a_whole_map_shape_has_every_concept_and_link() {
        let (graph, ids) = map();
        let shape = Shape::of(&graph, None);
        assert_eq!(shape.nodes, ids);
        assert_eq!(shape.link_indices(), (vec![(0, 1), (1, 2)], vec![(2, 3)]));
    }

    #[test]
    fn a_selection_shape_keeps_map_order_and_only_the_links_between_its_concepts() {
        let (graph, [a, b, c, d]) = map();
        // Picked in another order than the map's.
        let within = HashSet::from([d, c, b]);
        let shape = Shape::of(&graph, Some(&within));
        assert_eq!(shape.nodes, [b, c, d]);
        // The link from a, outside the selection, is left out, and the rest
        // count from the first concept of the selection.
        assert_eq!(shape.link_indices(), (vec![(0, 1)], vec![(1, 2)]));

        let apart = HashSet::from([a, c]);
        let shape = Shape::of(&graph, Some(&apart));
        assert_eq!(shape.nodes, [a, c]);
        assert_eq!(shape.link_indices(), (vec![], vec![]));
    }

    #[test]
    fn a_selection_keeps_the_corner_of_its_box() {
        let (graph, [a, b, c, _]) = map();
        let within = HashSet::from([a, b, c]);
        assert_eq!(corner_of(&graph, Some(&within)), (10., 20.));
        assert_eq!(corner_of(&graph, None), (0., 0.));
        assert_eq!(corner_of(&graph, Some(&HashSet::new())), (0., 0.));
    }

    #[test]
    fn the_menu_lays_out_the_selection_only_from_two_concepts_up() {
        let (graph, [a, b, _, _]) = map();
        let mut open = OpenMap::new(graph);
        let choice = Choice::Arrange(Arrangement::Tree);
        assert!(open.layout_job(choice).within.is_none());
        open.selected = Selection::node(a);
        assert!(open.layout_job(choice).within.is_none());
        open.selected = Selection {
            nodes: HashSet::from([a, b]),
            link: None,
        };
        let job = open.layout_job(choice);
        assert_eq!(job.choice, choice);
        assert_eq!(job.within, Some(HashSet::from([a, b])));
    }
}
