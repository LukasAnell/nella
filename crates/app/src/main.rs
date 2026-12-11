// A release build on Windows is a window app, without a console behind it.
// Debug builds keep the console, so `cargo run` still shows panics and prints.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod editor;
mod graph_view;
mod math;
mod overlay;
mod theme;
mod title_bar;

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::*;
use nella_core::settings::ThemeChoice;
use nella_core::store::Store;

use editor::Editor;

/// The database file: `$XDG_DATA_HOME/nella/nella.db`, usually
/// `~/.local/share/nella/nella.db`. Creates the folder if needed.
fn db_path() -> Result<PathBuf, String> {
    let dir = dirs::data_dir()
        .ok_or("can't find the data folder (is $HOME set?)")?
        .join("nella");
    std::fs::create_dir_all(&dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    Ok(dir.join("nella.db"))
}

/// The settings file: `$XDG_CONFIG_HOME/nella/settings.json`, usually
/// `~/.config/nella/settings.json`. The folder is created when settings are
/// saved. `None` if the config folder can't be found.
fn settings_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("nella").join("settings.json"))
}

fn open_store() -> Result<Store, String> {
    let path = db_path()?;
    Store::open(&path).map_err(|e| format!("can't open {}: {e}", path.display()))
}

/// The window icon: `assets/icon.png`, drawn by `assets/make_icon.py`. Only X11
/// takes it from the window options; on Wayland the icon comes from a
/// `nella.desktop` file that matches `APP_ID`.
fn window_icon() -> Option<Arc<::image::RgbaImage>> {
    match ::image::load_from_memory(include_bytes!("../assets/icon.png")) {
        Ok(icon) => Some(Arc::new(icon.to_rgba8())),
        Err(e) => {
            eprintln!("nella: can't read the window icon: {e}");
            None
        }
    }
}

/// The application ID that Wayland and X11 desktops use to group windows and
/// find the `.desktop` file (and so the icon).
const APP_ID: &str = "nella";

/// Shown instead of the editor when the database can't be opened.
struct StartupError(SharedString);

impl Render for StartupError {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .children(title_bar::bar(window))
            .child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child("Couldn't open the database")
                    .child(self.0.clone()),
            )
    }
}

fn main() {
    // `Assets` bundles the icons components draw; without it they render blank.
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            if let Err(e) = theme::install(cx) {
                eprintln!("nella: {e}");
            }
            editor::bind_keys(cx);
            let options = WindowOptions {
                icon: window_icon(),
                app_id: Some(APP_ID.into()),
                ..title_bar::window_options()
            };
            match open_store() {
                Ok(store) => gpui_kit::open_window(options, cx, move |window, cx| {
                    let editor = cx.new(|cx| Editor::new(store, settings_path(), window, cx));
                    theme::watch_system(window);
                    editor
                })
                .detach_and_log_err(cx),
                Err(message) => gpui_kit::open_window(options, cx, move |window, cx| {
                    theme::apply(ThemeChoice::default(), window, cx);
                    cx.new(|_| StartupError(message.into()))
                })
                .detach_and_log_err(cx),
            }
        });
}
