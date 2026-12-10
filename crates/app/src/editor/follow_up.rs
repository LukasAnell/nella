//! Follow-up cards for ⚠ marks: you are shown what you wrote was wrong, explain
//! why from memory, see the key point and grade yourself ✓ or ✗. The rules (when
//! a card is due, when it is cleared) and the stored answers are in
//! `nella_core` (`card`, `Store::add_card_answer`); this module only holds what
//! is on screen.
//!
//! Like a review, the screen replaces the graph and works on a copy of the
//! card taken at the start.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use nella_core::Uuid;
use nella_core::card::{CLEAR_AFTER, Card as FollowUp, CardAnswer};

use crate::math;

use super::{Editor, Selection, report};

/// A card being answered. Dropped with the map when another one is opened.
pub(super) struct CardReview {
    /// The card as it was when the screen opened.
    card: FollowUp,
    /// The concept's title.
    title: String,
    stage: Stage,
    /// What you type; read-only after the reveal.
    answer: Entity<TextareaState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Your note is shown; you explain why it was wrong.
    Answer,
    /// The key point is shown; you grade yourself.
    Reveal,
}

/// Width limit of the text column, in pixels.
const COLUMN_WIDTH: f32 = 720.;

impl Editor {
    /// Opens the card made by the ⚠ mark on `key_point` in review `review`,
    /// if it is still there and not cleared.
    pub(super) fn begin_card_review(
        &mut self,
        review: Uuid,
        key_point: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        if open.review.is_some() || open.card_review.is_some() {
            return;
        }
        let Some(card) = open
            .follow_ups
            .iter()
            .find(|c| c.review_id == review && c.key_point_id == key_point && !c.cleared)
            .cloned()
        else {
            return;
        };
        let title = open
            .graph
            .node(card.node_id)
            .map(|n| n.title.clone())
            .unwrap_or_default();
        let answer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 16)
                .placeholder("Explain it from memory…")
        });
        answer.update(cx, |state, cx| state.focus(window, cx));
        open.selected = Selection::node(card.node_id);
        open.card_review = Some(CardReview {
            card,
            title,
            stage: Stage::Answer,
            answer,
        });
        cx.notify();
    }

    /// "Show the key point": ends the explaining.
    fn reveal_card(&mut self, cx: &mut Context<Self>) {
        if let Some(card) = self.open.as_mut().and_then(|o| o.card_review.as_mut()) {
            card.stage = Stage::Reveal;
            cx.notify();
        }
    }

    /// Leaves the card screen without saving.
    fn close_card_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.card_review = None;
        }
        self.canvas_focus.focus(window, cx);
        cx.notify();
    }

    /// "Cancel": asks first if there is anything to lose.
    fn cancel_card_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.open.as_ref().and_then(|o| o.card_review.as_ref()) else {
            return;
        };
        if card.stage == Stage::Answer && card.answer.read(cx).value().trim().is_empty() {
            self.close_card_review(window, cx);
            return;
        }
        let editor = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let editor = editor.clone();
            alert
                .confirm()
                .title("Discard this answer?")
                .description("Nothing is saved: the card stays due.")
                .ok_text("Discard")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    editor
                        .update(cx, |this, cx| this.close_card_review(window, cx))
                        .ok();
                    true
                })
        });
    }

    /// Saves the answer with your grade and returns to the graph. Only after
    /// the reveal.
    fn grade_card(&mut self, correct: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.open.as_ref().and_then(|o| o.card_review.as_ref()) else {
            return;
        };
        if shown.stage != Stage::Reveal {
            return;
        }
        let record = CardAnswer::new(
            &shown.card,
            shown.answer.read(cx).value().to_string(),
            correct,
        );
        // A card is only offered when it is due, so a right answer is
        // always counted (at least a day after the last one).
        let counted = shown.card.correct_in_a_row + 1;
        let message = if !correct {
            "Marked wrong. The card comes back in a day and the count starts over.".to_string()
        } else if counted >= CLEAR_AFTER {
            "Marked right. This card is cleared.".to_string()
        } else {
            format!("Marked right ({counted} of {CLEAR_AFTER}). The card comes back in a day.")
        };
        if let Err(e) = self.store.add_card_answer(&record) {
            report(window, cx, format!("Couldn't save the answer: {e}"));
            return;
        }
        // The answer changes the cards; `sync_cards` works them out again.
        if let Some(open) = &mut self.open {
            open.cards = None;
        }
        self.close_card_review(window, cx);
        report(window, cx, Notification::success(message));
    }

    /// The card screen, in place of the graph.
    pub(super) fn card_pane(
        &self,
        shown: &CardReview,
        map_name: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let heading = move |text: &'static str| div().text_sm().text_color(muted).child(text);

        let (prompt, question) = match &shown.card.note {
            Some(note) => (
                format!("In a review of “{}” you wrote: “{note}”", shown.title),
                "Why is that wrong? Explain what is actually true.",
            ),
            None => (
                format!(
                    "In a review of “{}” you marked something you said as wrong, \
                     but wrote no note.",
                    shown.title
                ),
                "What did you get wrong, and what is actually true?",
            ),
        };

        let body = match shown.stage {
            Stage::Answer => v_flex()
                .gap_3()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(SharedString::from(prompt)),
                )
                .child(heading(question))
                .child(self.answer_input(&shown.answer))
                .child(
                    h_flex().child(
                        Button::new("reveal-card")
                            .primary()
                            .label("Show the key point")
                            .on_click(cx.listener(|this, _, _, cx| this.reveal_card(cx))),
                    ),
                ),
            Stage::Reveal => {
                let written = shown.answer.read(cx).value();
                v_flex()
                    .gap_3()
                    .child(heading("You wrote"))
                    .child(SharedString::from(
                        shown
                            .card
                            .note
                            .clone()
                            .unwrap_or_else(|| "(no note)".into()),
                    ))
                    .child(heading("Your explanation"))
                    .child(if written.trim().is_empty() {
                        div().text_color(muted).child("(nothing written)")
                    } else {
                        div().child(self.answer_input(&shown.answer).readonly(true))
                    })
                    .child(heading("The key point"))
                    // Markdown, with `$…$` and `$$…$$` drawn as formulas.
                    .child(
                        TextView::markdown(
                            "card-key-point",
                            SharedString::from(shown.card.text.clone()),
                        )
                        .markdown_extensions(math::extensions(&self.math))
                        .selectable(true),
                    )
                    .child(heading("Did you have it right?"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("card-right")
                                    .primary()
                                    .label("Right ✓")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.grade_card(true, window, cx)
                                    })),
                            )
                            .child(
                                Button::new("card-wrong")
                                    .outline()
                                    .label("Wrong ✗")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.grade_card(false, window, cx)
                                    })),
                            ),
                    )
            }
        };

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(SharedString::from(shown.title.clone())),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(format!("Follow-up · {map_name}")),
                    )
                    .child(div().flex_1())
                    .child(Button::new("cancel-card").ghost().label("Cancel").on_click(
                        cx.listener(|this, _, window, cx| this.cancel_card_review(window, cx)),
                    )),
            )
            .child(
                div()
                    .id("card-body")
                    .flex_1()
                    .w_full()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(COLUMN_WIDTH))
                            .mx_auto()
                            .p_4()
                            .child(body),
                    ),
            )
    }
}
