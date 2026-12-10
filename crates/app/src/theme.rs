//! Colour themes: Light and Dark (our own softer ones, `Soft Light` and
//! `Soft Dark` in `soft.json`), Follow the system (those two, switching with
//! the desktop), and the two palettes Night Market and Tsukimi. All are JSON
//! theme files in `crates/app/themes/` (gpui-component's `ThemeSet` format),
//! built into the program; this module registers them and switches between
//! everything.
//! Everything on screen reads the theme (`cx.theme()`), so a switch needs no
//! other code.

use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry};
use gpui_kit::*;
use nella_core::settings::ThemeChoice;

const NIGHT_MARKET: &str = include_str!("../themes/night-market.json");
const TSUKIMI: &str = include_str!("../themes/tsukimi.json");
const SOFT: &str = include_str!("../themes/soft.json");

/// What is applied now, kept so a change of the system's appearance knows
/// whether to follow it.
#[derive(Clone, Copy)]
struct Chosen(ThemeChoice);

impl Global for Chosen {}

/// Registers the palettes. Call once, after `gpui_kit::init`.
pub fn install(cx: &mut App) -> Result<(), String> {
    let registry = ThemeRegistry::global_mut(cx);
    for (what, json) in [
        ("Night Market", NIGHT_MARKET),
        ("Tsukimi", TSUKIMI),
        ("Soft Light and Dark", SOFT),
    ] {
        registry
            .load_themes_from_str(json)
            .map_err(|e| format!("the {what} theme file is broken: {e}"))?;
    }
    Ok(())
}

/// Switches to `choice`; for `System`, the appearance of `window` decides.
/// A palette that was not installed leaves the theme as it is.
pub fn apply(choice: ThemeChoice, window: &Window, cx: &mut App) {
    let registry = ThemeRegistry::global(cx);
    let palette = |name: &str| registry.themes().get(&SharedString::from(name)).cloned();
    // Our softer Light and Dark; the library's own (pure white, near black)
    // only if the file was not installed.
    let plain_light =
        palette("Soft Light").unwrap_or_else(|| registry.default_light_theme().clone());
    let plain_dark = palette("Soft Dark").unwrap_or_else(|| registry.default_dark_theme().clone());
    // The themes for the light and the dark slot, and which one to show.
    let (light, dark, mode) = match choice {
        ThemeChoice::System => (
            plain_light,
            plain_dark,
            ThemeMode::from(window.appearance()),
        ),
        ThemeChoice::Light => (plain_light, plain_dark, ThemeMode::Light),
        ThemeChoice::Dark => (plain_light, plain_dark, ThemeMode::Dark),
        ThemeChoice::NightMarket | ThemeChoice::Tsukimi => {
            let name = if choice == ThemeChoice::NightMarket {
                "Night Market"
            } else {
                "Tsukimi"
            };
            let Some(theme) = palette(name) else {
                return;
            };
            (plain_light, theme, ThemeMode::Dark)
        }
    };
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
    // `change` loads the theme of `mode` even if the mode stays the same, so
    // the swapped themes above take effect.
    Theme::change(mode, None, cx);
    cx.set_global(Chosen(choice));
}

/// Follows the system's light or dark setting, if that is what was chosen.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    if cx.has_global::<Chosen>() && cx.global::<Chosen>().0 == ThemeChoice::System {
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

    use super::{NIGHT_MARKET, SOFT, TSUKIMI};

    #[test]
    fn each_palette_file_has_one_dark_theme_of_its_name() {
        for (name, json) in [("Night Market", NIGHT_MARKET), ("Tsukimi", TSUKIMI)] {
            let mut registry = ThemeRegistry::default();
            registry.load_themes_from_str(json).unwrap();
            let themes = registry.themes();
            assert_eq!(themes.len(), 1, "{name}");
            assert_eq!(themes[name].mode, ThemeMode::Dark, "{name}");
        }
    }

    #[test]
    fn the_soft_file_has_a_light_and_a_dark_theme() {
        let mut registry = ThemeRegistry::default();
        registry.load_themes_from_str(SOFT).unwrap();
        let themes = registry.themes();
        assert_eq!(themes.len(), 2);
        assert_eq!(themes["Soft Light"].mode, ThemeMode::Light);
        assert_eq!(themes["Soft Dark"].mode, ThemeMode::Dark);
    }
}
