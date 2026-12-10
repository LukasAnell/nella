//! Colour themes: two palettes, Night Market and Tsukimi, each with a light
//! and a dark theme. The colours are JSON theme files in `crates/app/themes/`
//! (gpui-component's `ThemeSet` format), built into the program; this module
//! registers them and switches between them. Everything on screen reads the
//! theme (`cx.theme()`), so a switch needs no other code.

use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry};
use gpui_kit::*;
use nella_core::settings::{Appearance, Palette};

const NIGHT_MARKET: &str = include_str!("../themes/night-market.json");
const TSUKIMI: &str = include_str!("../themes/tsukimi.json");

/// The name a palette's themes start with ("Night Market Light", …).
fn name(palette: Palette) -> &'static str {
    match palette {
        Palette::NightMarket => "Night Market",
        Palette::Tsukimi => "Tsukimi",
    }
}

/// What is applied now, kept so a change of the system's appearance knows
/// whether to follow it.
#[derive(Clone, Copy)]
struct Chosen {
    appearance: Appearance,
}

impl Global for Chosen {}

/// Registers the built-in themes. Call once, after `gpui_kit::init`.
pub fn install(cx: &mut App) -> Result<(), String> {
    let registry = ThemeRegistry::global_mut(cx);
    for (what, json) in [("Night Market", NIGHT_MARKET), ("Tsukimi", TSUKIMI)] {
        registry
            .load_themes_from_str(json)
            .map_err(|e| format!("the {what} theme file is broken: {e}"))?;
    }
    Ok(())
}

/// Switches to `palette` in `appearance`; for `System`, the appearance of
/// `window` decides. Does nothing if the palette's themes were not installed.
pub fn apply(palette: Palette, appearance: Appearance, window: &Window, cx: &mut App) {
    let registry = ThemeRegistry::global(cx);
    let find = |mode: &str| {
        let name = SharedString::from(format!("{} {mode}", name(palette)));
        registry.themes().get(&name).cloned()
    };
    let (Some(light), Some(dark)) = (find("Light"), find("Dark")) else {
        return;
    };
    let mode = match appearance {
        Appearance::System => ThemeMode::from(window.appearance()),
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
    };
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
    // `change` loads the theme of `mode` even if the mode stays the same, so
    // the swapped themes above take effect.
    Theme::change(mode, None, cx);
    cx.set_global(Chosen { appearance });
}

/// Follows the system's light or dark setting, if that is what was chosen.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    if cx.has_global::<Chosen>() && cx.global::<Chosen>().appearance == Appearance::System {
        let mode = ThemeMode::from(window.appearance());
        Theme::change(mode, Some(window), cx);
    }
}

/// Follows the system's light or dark setting whenever it changes (if that
/// is what was chosen). Call once for the window.
pub fn watch_system(window: &mut Window) {
    window.observe_window_appearance(follow_system).detach();
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::{ThemeMode, ThemeRegistry};

    use super::{NIGHT_MARKET, TSUKIMI};

    #[test]
    fn each_palette_file_has_a_light_and_a_dark_theme() {
        for (set, json) in [("Night Market", NIGHT_MARKET), ("Tsukimi", TSUKIMI)] {
            let mut registry = ThemeRegistry::default();
            registry.load_themes_from_str(json).unwrap();
            let themes = registry.themes();
            assert_eq!(themes.len(), 2, "{set}");
            let light = &themes[format!("{set} Light").as_str()];
            let dark = &themes[format!("{set} Dark").as_str()];
            assert_eq!(light.mode, ThemeMode::Light, "{set}");
            assert_eq!(dark.mode, ThemeMode::Dark, "{set}");
        }
    }
}
