use std::path::PathBuf;

use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::*;
use nella_core::store::Store;

/// The database file: `$XDG_DATA_HOME/nella/nella.db`, usually
/// `~/.local/share/nella/nella.db`. Creates the folder if needed.
fn db_path() -> Result<PathBuf, String> {
    let dir = dirs::data_dir()
        .ok_or("can't find the data folder (is $HOME set?)")?
        .join("nella");
    std::fs::create_dir_all(&dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    Ok(dir.join("nella.db"))
}

fn open_store() -> Result<(Store, PathBuf), String> {
    let path = db_path()?;
    let store = Store::open(&path).map_err(|e| format!("can't open {}: {e}", path.display()))?;
    Ok((store, path))
}

/// Placeholder until the editor exists: shows whether the database opened.
/// The spikes are in `examples/`.
struct Editor {
    store: Result<(Store, PathBuf), String>,
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status: SharedString = match &self.store {
            Ok((store, path)) => match store.list_maps() {
                Ok(maps) => format!("{} — maps: {}", path.display(), maps.len()).into(),
                Err(e) => format!("Couldn't list maps: {e}").into(),
            },
            Err(e) => format!("Couldn't open the database: {e}").into(),
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child("nella — editor coming soon")
            .child(status)
    }
}

fn main() {
    // `Assets` bundles the icons components draw; without it they render blank.
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("nella".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let store = open_store();
            gpui_kit::open_window(options, cx, move |_, cx| cx.new(|_| Editor { store }))
                .detach_and_log_err(cx);
        });
}
