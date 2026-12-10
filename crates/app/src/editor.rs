//! The main window: a sidebar of maps and the open map.

use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use nella_core::Uuid;
use nella_core::history::History;
use nella_core::model::{Map, MapGraph};
use nella_core::store::Store;

/// The map being edited, with its undo steps.
struct OpenMap {
    graph: MapGraph,
    history: History,
}

impl OpenMap {
    fn new(graph: MapGraph) -> Self {
        Self {
            graph,
            history: History::new(),
        }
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
}

impl Editor {
    /// Lists the maps and opens the most recently changed one.
    pub fn new(store: Store, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut editor = Self {
            store,
            maps: Vec::new(),
            open: None,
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
        if self.is_open(id) {
            return;
        }
        self.load_map(id, window, cx);
        cx.notify();
    }

    fn create_map(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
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
            Some(open) => v_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .text_xl()
                        .child(SharedString::from(open.graph.map().name.clone())),
                )
                .child(SharedString::from(format!(
                    "{} concepts, {} links",
                    open.graph.nodes().len(),
                    open.graph.edges().len()
                ))),
            None => v_flex()
                .gap_2()
                .items_center()
                .child("Create a map to start.")
                .child(
                    Button::new("first-map")
                        .primary()
                        .label("New map")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.name_dialog(NameAction::Create, window, cx)
                        })),
                ),
        };

        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(sidebar)
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .items_center()
                    .justify_center()
                    .child(main),
            )
    }
}
