//! The settings dialog: the Gemini API key and model name, and the notice
//! about what Google does with free-tier requests. The values and the file
//! they are stored in are `nella_core::settings`; this module is the dialog
//! and the lookup Generate uses.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::*;

use super::{Editor, report};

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

    /// Writes the dialog's two fields to the settings file. Returns `false`
    /// (and keeps the dialog open) if that fails; the settings in use change
    /// only after the file was written.
    fn save_settings(
        &mut self,
        key: &Entity<InputState>,
        model: &Entity<InputState>,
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
        let mut settings = self.settings.clone();
        let (key, model) = (key.read(cx).value(), model.read(cx).value());
        settings.set_gemini(&key, &model);
        if let Err(e) = settings.save(path) {
            report(window, cx, format!("Couldn't save the settings: {e}"));
            return false;
        }
        self.settings = settings;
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
        // Enter in either field does the same as the Save button.
        for field in [&key, &model] {
            let (key, model) = (key.clone(), model.clone());
            cx.subscribe_in(
                field,
                window,
                move |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. })
                        && this.save_settings(&key, &model, window, cx)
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
            let (key_for_ok, model_for_ok, editor) = (key.clone(), model.clone(), editor.clone());
            dialog
                .title("Settings")
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Gemini API key"),
                        )
                        .child(Input::new(&key).mask_toggle())
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Gemini model name"),
                        )
                        .child(Input::new(&model))
                        .child(note(location.clone()))
                        .child(note(from_environment.clone()))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Free tier"))
                        .child(note(
                            "Generate sends the concept's title, the map's name and its \
                             prerequisites' titles to Google. On Google's free tier, Google may \
                             use what you send to improve its products; on the paid tier it does \
                             not. Check Google's current terms for your key."
                                .to_string(),
                        )),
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
                                        this.save_settings(&key_for_ok, &model_for_ok, window, cx)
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
