//! The settings dialog: the theme, the Gemini API key and model name, the
//! review options, and the notice about what Google does with free-tier
//! requests. The values and the file they are stored in are
//! `nella_core::settings`; this module is the dialog and the lookup Generate
//! uses.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::*;
use nella_core::schedule::Scheduler;
use nella_core::settings::{
    LinkEnds, LinkStyle, MAX_NEW_PER_SESSION, MAX_RETENTION_PERCENT, MAX_TIMER_MINUTES,
    MIN_RETENTION_PERCENT, ThemeChoice,
};
use nella_core::study::DEFAULT_NEW_PER_SESSION;

use super::{Editor, report};
use crate::theme;

/// What the dialog edits. Cloned into the field handlers and the buttons.
#[derive(Clone)]
struct Fields {
    key: Entity<InputState>,
    model: Entity<InputState>,
    /// Minutes as typed; blank or 0 means no timer.
    timer: Entity<InputState>,
    /// Retention in percent as typed; blank means the default (90).
    retention: Entity<InputState>,
    /// New concepts per study session as typed; blank means the default.
    new_per_session: Entity<InputState>,
    /// The checkbox. The dialog is rebuilt on every frame, so the state is
    /// kept here, outside the builder.
    allow_paste: Rc<Cell<bool>>,
    /// The chosen theme, kept like `allow_paste`.
    theme: Rc<Cell<ThemeChoice>>,
    /// The chosen link style, kept like `allow_paste`.
    link_style: Rc<Cell<LinkStyle>>,
    /// The chosen link ends, kept like `allow_paste`.
    link_ends: Rc<Cell<LinkEnds>>,
    /// Whether the performance overlay is shown, kept like `allow_paste`.
    performance_overlay: Rc<Cell<bool>>,
}

/// The themes in the order the dialog lists them, with their labels.
const THEMES: [(ThemeChoice, &str); 5] = [
    (ThemeChoice::System, "Follow the system (light or dark)"),
    (ThemeChoice::Light, "Light"),
    (ThemeChoice::Dark, "Dark"),
    (ThemeChoice::NightMarket, "Night Market"),
    (ThemeChoice::Tsukimi, "Tsukimi"),
];

/// The link styles in the order the dialog lists them, with their labels.
const LINK_STYLES: [(LinkStyle, &str); 3] = [
    (LinkStyle::Straight, "Straight"),
    (LinkStyle::Curved, "Curved"),
    (LinkStyle::Boxy, "Boxy"),
];

/// The choices of where links meet a concept, with their labels.
const LINK_ENDS: [(LinkEnds, &str); 4] = [
    (LinkEnds::Anywhere, "Any side (the nearest)"),
    (LinkEnds::TopBottom, "Top and bottom only"),
    (LinkEnds::Sides, "Left and right only"),
    (LinkEnds::BottomToTop, "Always bottom to top"),
];

/// Environment variable with the Gemini API key: used when Settings has none.
const KEY_VAR: &str = "GEMINI_API_KEY";
/// Environment variable with the Gemini model name: used when Settings has
/// none.
const MODEL_VAR: &str = "NELLA_GEMINI_MODEL";

/// The value of an environment variable, if it is set and not blank.
fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

impl Editor {
    /// The Gemini API key: Settings first, then the environment.
    pub(super) fn gemini_api_key(&self) -> Option<String> {
        self.settings
            .gemini_api_key()
            .map(str::to_string)
            .or_else(|| env_value(KEY_VAR))
    }

    /// The Gemini model name: Settings first, then the environment. There is
    /// no default, because model names change often.
    pub(super) fn gemini_model(&self) -> Option<String> {
        self.settings
            .gemini_model()
            .map(str::to_string)
            .or_else(|| env_value(MODEL_VAR))
    }

    /// Writes the dialog's fields to the settings file. Returns `false` (and
    /// keeps the dialog open) if a value is invalid or the file can't be
    /// written; the settings in use change only after the file was written.
    fn save_settings(
        &mut self,
        fields: &Fields,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(path) = &self.settings_path else {
            report(
                window,
                cx,
                "Can't find the settings folder (is $HOME set?), so nothing was saved.",
            );
            return false;
        };
        let minutes = fields.timer.read(cx).value();
        let minutes = minutes.trim();
        let timer = if minutes.is_empty() {
            None
        } else {
            match minutes.parse::<u32>() {
                Ok(m) if m <= MAX_TIMER_MINUTES => Some(m),
                _ => {
                    report(
                        window,
                        cx,
                        format!(
                            "The timer length must be a whole number of minutes from 0 to \
                             {MAX_TIMER_MINUTES} (0 or empty: no timer)."
                        ),
                    );
                    return false;
                }
            }
        };
        let percent = fields.retention.read(cx).value();
        let percent = percent.trim().trim_end_matches('%').trim();
        let retention = if percent.is_empty() {
            None
        } else {
            match percent.parse::<u32>() {
                Ok(p) if (MIN_RETENTION_PERCENT..=MAX_RETENTION_PERCENT).contains(&p) => Some(p),
                _ => {
                    report(
                        window,
                        cx,
                        format!(
                            "The retention must be a whole number from {MIN_RETENTION_PERCENT} to \
                             {MAX_RETENTION_PERCENT} (empty: 90)."
                        ),
                    );
                    return false;
                }
            }
        };
        let count = fields.new_per_session.read(cx).value();
        let count = count.trim();
        let new_per_session = if count.is_empty() {
            None
        } else {
            match count.parse::<u32>() {
                Ok(n) if n <= MAX_NEW_PER_SESSION => Some(n),
                _ => {
                    report(
                        window,
                        cx,
                        format!(
                            "New concepts per study session must be a whole number from 0 to \
                             {MAX_NEW_PER_SESSION} (empty: the default)."
                        ),
                    );
                    return false;
                }
            }
        };
        let mut settings = self.settings.clone();
        let (key, model) = (fields.key.read(cx).value(), fields.model.read(cx).value());
        settings.set_gemini(&key, &model);
        settings.set_allow_paste(fields.allow_paste.get());
        settings.set_review_timer_minutes(timer);
        settings.set_retention_percent(retention);
        settings.set_new_per_session(new_per_session);
        settings.set_theme(fields.theme.get());
        settings.set_link_style(fields.link_style.get());
        settings.set_link_ends(fields.link_ends.get());
        settings.set_performance_overlay(fields.performance_overlay.get());
        if let Err(e) = settings.save(path) {
            report(window, cx, format!("Couldn't save the settings: {e}"));
            return false;
        }
        self.settings = settings;
        theme::apply(self.settings.theme(), window, cx);
        // A new retention changes every due date: schedule again from the
        // saved reviews (`sync_cards` does it on the next frame).
        self.scheduler = Scheduler::with_retention(self.settings.desired_retention());
        if let Some(open) = &mut self.open {
            open.cards = None;
        }
        cx.notify();
        report(window, cx, Notification::success("Settings saved."));
        true
    }

    /// The sidebar's "Settings…" button.
    pub(super) fn settings_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_rename(window, cx);
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Paste your Gemini API key")
                .default_value(
                    self.settings
                        .gemini_api_key()
                        .unwrap_or_default()
                        .to_string(),
                )
        });
        // The key is hidden on screen; the eye button in the field shows it.
        key.update(cx, |state, cx| state.set_masked(true, window, cx));
        let model = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Gemini model name")
                .default_value(self.settings.gemini_model().unwrap_or_default().to_string())
        });
        let timer = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Minutes, empty or 0 for no timer")
                .default_value(
                    self.settings
                        .review_timer_minutes()
                        .map(|m| m.to_string())
                        .unwrap_or_default(),
                )
        });
        let retention = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Percent, empty for 90")
                .default_value(
                    self.settings
                        .retention_percent()
                        .map(|p| p.to_string())
                        .unwrap_or_default(),
                )
        });
        let new_per_session = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(format!("Empty for {DEFAULT_NEW_PER_SESSION}"))
                .default_value(
                    self.settings
                        .new_per_session()
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                )
        });
        let fields = Fields {
            key,
            model,
            timer,
            retention,
            new_per_session,
            allow_paste: Rc::new(Cell::new(self.settings.allow_paste())),
            theme: Rc::new(Cell::new(self.settings.theme())),
            link_style: Rc::new(Cell::new(self.settings.link_style())),
            link_ends: Rc::new(Cell::new(self.settings.link_ends())),
            performance_overlay: Rc::new(Cell::new(self.settings.performance_overlay())),
        };
        // Enter in any field does the same as the Save button.
        for field in [
            &fields.key,
            &fields.model,
            &fields.timer,
            &fields.retention,
            &fields.new_per_session,
        ] {
            let fields = fields.clone();
            cx.subscribe_in(
                field,
                window,
                move |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. })
                        && this.save_settings(&fields, window, cx)
                    {
                        window.close_dialog(cx);
                    }
                },
            )
            .detach();
        }

        let location = match &self.settings_path {
            Some(path) => format!(
                "Saved as plain text in {}, readable only by your user account.",
                path.display()
            ),
            None => "There is no settings folder, so settings can't be saved.".to_string(),
        };
        let from_environment = format!(
            "A field left empty falls back to the {KEY_VAR} / {MODEL_VAR} environment variable."
        );
        let editor = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;
            let note = move |text: String| div().text_sm().text_color(muted).child(text);
            let (fields_for_ok, editor) = (fields.clone(), editor.clone());
            let paste_state = fields.allow_paste.clone();
            let theme_state = fields.theme.clone();
            let link_state = fields.link_style.clone();
            let ends_state = fields.link_ends.clone();
            let overlay_state = fields.performance_overlay.clone();
            dialog
                .title("Settings")
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Theme"))
                        .child(
                            RadioGroup::vertical("theme")
                                .children(THEMES.map(|(_, label)| label))
                                .selected_index(
                                    THEMES
                                        .iter()
                                        .position(|(theme, _)| *theme == theme_state.get()),
                                )
                                .on_click({
                                    let theme_state = theme_state.clone();
                                    move |ix, window, _| {
                                        theme_state.set(THEMES[*ix].0);
                                        // The dialog is rebuilt on a redraw.
                                        window.refresh();
                                    }
                                }),
                        )
                        .child(note("Applied when you save.".to_string()))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Links"))
                        .child(
                            RadioGroup::horizontal("link-style")
                                .children(LINK_STYLES.map(|(_, label)| label))
                                .selected_index(
                                    LINK_STYLES
                                        .iter()
                                        .position(|(style, _)| *style == link_state.get()),
                                )
                                .on_click({
                                    let link_state = link_state.clone();
                                    move |ix, window, _| {
                                        link_state.set(LINK_STYLES[*ix].0);
                                        // The dialog is rebuilt on a redraw.
                                        window.refresh();
                                    }
                                }),
                        )
                        .child(
                            RadioGroup::vertical("link-ends")
                                .children(LINK_ENDS.map(|(_, label)| label))
                                .selected_index(
                                    LINK_ENDS
                                        .iter()
                                        .position(|(ends, _)| *ends == ends_state.get()),
                                )
                                .on_click({
                                    let ends_state = ends_state.clone();
                                    move |ix, window, _| {
                                        ends_state.set(LINK_ENDS[*ix].0);
                                        // The dialog is rebuilt on a redraw.
                                        window.refresh();
                                    }
                                }),
                        )
                        .child(note(
                            "The shape of a link, and which sides of a concept it may use."
                                .to_string(),
                        ))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Gemini API key"),
                        )
                        .child(Input::new(&fields.key).mask_toggle())
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Gemini model name"),
                        )
                        .child(Input::new(&fields.model))
                        .child(note(location.clone()))
                        .child(note(from_environment.clone()))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Reviews"))
                        .child(
                            Checkbox::new("allow-paste")
                                .label("Allow pasting into review answers")
                                .checked(paste_state.get())
                                .on_click({
                                    let paste_state = paste_state.clone();
                                    move |checked, window, _| {
                                        paste_state.set(*checked);
                                        // The dialog is rebuilt on a redraw.
                                        window.refresh();
                                    }
                                }),
                        )
                        .child(note(
                            "Off by default: a review is meant to come from memory, so pasting \
                             into the answer box does nothing."
                                .to_string(),
                        ))
                        .child(div().child("Review timer (minutes)"))
                        .child(Input::new(&fields.timer))
                        .child(note(format!(
                            "Counts down while you explain (up to {MAX_TIMER_MINUTES}). At zero \
                             it says time is up and nothing else happens."
                        )))
                        .child(div().child("Retention (percent)"))
                        .child(Input::new(&fields.retention))
                        .child(note(format!(
                            "How likely you should still remember a concept when it comes due, \
                             from {MIN_RETENTION_PERCENT} to {MAX_RETENTION_PERCENT}. Higher \
                             means more frequent reviews. Changing it moves every due date; no \
                             review is lost."
                        )))
                        .child(div().child("New concepts per study session"))
                        .child(Input::new(&fields.new_per_session))
                        .child(note(format!(
                            "How many concepts you have never reviewed a study session takes, \
                             from 0 to {MAX_NEW_PER_SESSION}. 0 means none; empty means the \
                             default."
                        )))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Performance"))
                        .child(
                            Checkbox::new("performance-overlay")
                                .label("Show the performance overlay")
                                .checked(overlay_state.get())
                                .on_click({
                                    let overlay_state = overlay_state.clone();
                                    move |checked, window, _| {
                                        overlay_state.set(*checked);
                                        // The dialog is rebuilt on a redraw.
                                        window.refresh();
                                    }
                                }),
                        )
                        .child(note(
                            "A small box over the map with the frame time and how much is \
                             drawn. Off by default; it costs nothing while off."
                                .to_string(),
                        ))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Free tier"))
                        .child(note(
                            "Generate sends the concept's title, the map's name and its \
                             prerequisites' titles to Google. \"Grade with AI\" in a review also \
                             sends your typed answer, the reference and the key points. On \
                             Google's free tier, Google may use what you send to improve its \
                             products; on the paid tier it does not. Check Google's current \
                             terms for your key."
                                .to_string(),
                        ))
                        .child(note(format!("nella {}", env!("CARGO_PKG_VERSION")))),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("save").primary().label("Save").on_click(
                            move |_, window, cx| {
                                let done = editor
                                    .update(cx, |this, cx| {
                                        this.save_settings(&fields_for_ok, window, cx)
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
}
