//! The title bar the app draws itself, for both windows (the editor and the
//! start-up error).

use gpui_kit::component::TitleBar;
use gpui_kit::*;

/// The base options of every window: the app draws the bar (the system one is
/// hidden on Windows and macOS) and, on Linux, asks for client-side
/// decorations, so the compositor draws no bar of its own. The window title
/// stays "nella" for the taskbar and the window switcher.
pub fn window_options() -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("nella".into()),
            ..TitleBar::title_bar_options()
        }),
        window_decorations: Some(WindowDecorations::Client),
        ..TitleBar::window_options()
    }
}

/// The bar to draw above a window's content: minimize, maximize and close
/// (on Windows and Linux; macOS keeps its own buttons), and the window moves
/// when it is dragged. `None` when the system already draws a bar: a Linux
/// window that got server-side decorations (an X11 desktop without a
/// compositor, or one that refused ours).
pub fn bar(window: &Window) -> Option<TitleBar> {
    let system_bar =
        cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Server);
    if system_bar {
        return None;
    }
    Some(TitleBar::new().child(div().font_weight(FontWeight::SEMIBOLD).child("nella")))
}
