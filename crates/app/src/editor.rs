//! The main window: a sidebar of maps and the open map.

use std::cell::Cell;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use nella_core::Uuid;
use nella_core::model::{Map, MapGraph};
use nella_core::store::Store;

pub struct Editor {
    store: Store,
    /// All maps, sorted by name.
    maps: Vec<Map>,
    /// The map shown on the right, if any.
    open: Option<MapGraph>,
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
            let recent = editor.maps.iter().max_by_key(|m| m.updated).map(|m| m.id);
            if let Some(id) = recent {
                editor.load_map(id, window, cx);
            }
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

    fn load_map(&mut self, id: Uuid, window: &mut Window, cx: &mut App) {
        match self.store.load_map(id) {
            Ok(Some(graph)) => self.open = Some(graph),
            Ok(None) => {
                report(window, cx, "This map no longer exists.".into());
                self.load_list(window, cx);
            }
            Err(e) => report(window, cx, format!("Couldn't open the map: {e}")),
        }
    }

    fn open_map(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|g| g.map().id == id) {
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
        self.open = Some(graph);
        self.load_list(window, cx);
        cx.notify();
    }

    /// Creates a map named after the dialog's field. Returns `false` (and
    /// changes nothing) if the name is blank, so the dialog stays open.
    fn submit_new_map(
        &mut self,
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let name = input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return false;
        }
        self.create_map(name, window, cx);
        true
    }

    fn new_map_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value("Untitled map"));
        // Enter in the field does the same as the Create button.
        cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && this.submit_new_map(input, window, cx)
                {
                    window.close_dialog(cx);
                }
            },
        )
        .detach();

        let editor = cx.entity().downgrade();
        // The builder may run again while the dialog is open; select the
        // default name only the first time, so typing replaces it.
        let first_build = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first_build.replace(false) {
                input.update(cx, |state, cx| state.select_all(window, cx));
            }
            let (input_for_ok, editor) = (input.clone(), editor.clone());
            dialog.title("New map").child(Input::new(&input)).footer(
                DialogFooter::new()
                    .child(
                        Button::new("cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(Button::new("create").primary().label("Create").on_click(
                        move |_, window, cx| {
                            let created = editor
                                .update(cx, |this, cx| {
                                    this.submit_new_map(&input_for_ok, window, cx)
                                })
                                .unwrap_or(false);
                            if created {
                                window.close_dialog(cx);
                            }
                        },
                    )),
            )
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
        let open_id = self.open.as_ref().map(|g| g.map().id);
        let items: Vec<SidebarMenuItem> = self
            .maps
            .iter()
            .map(|map| {
                let id = map.id;
                SidebarMenuItem::new(map.name.clone())
                    .active(open_id == Some(id))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_map(id, window, cx)))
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
                    .child(Button::new("new-map").ghost().label("New map").on_click(
                        cx.listener(|this, _, window, cx| this.new_map_dialog(window, cx)),
                    )),
            )
            .child(SidebarMenu::new().children(items));

        let main = match &self.open {
            Some(graph) => v_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .text_xl()
                        .child(SharedString::from(graph.map().name.clone())),
                )
                .child(SharedString::from(format!(
                    "{} concepts, {} links",
                    graph.nodes().len(),
                    graph.edges().len()
                ))),
            None => v_flex()
                .gap_2()
                .items_center()
                .child("Create a map to start.")
                .child(
                    Button::new("first-map")
                        .primary()
                        .label("New map")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.new_map_dialog(window, cx)),
                        ),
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
