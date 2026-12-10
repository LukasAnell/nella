//! Past reviews of one concept: the "History" button in the detail panel and
//! the list it opens (newest first, each with its rating, your answer and
//! the mark you gave every key point). Nothing is changed here; the records
//! come from `Store::reviews_for_node` and are never edited.

use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use nella_core::model::{Millis, now_millis};
use nella_core::review::{Mark, Review};

use super::due::span;
use super::review::{MARKS, rating_name};
use super::{Editor, report};

/// The symbol of a mark, as on the review screen.
fn mark_symbol(mark: Mark) -> &'static str {
    MARKS
        .iter()
        .find(|&&(m, _, _)| m == mark)
        .map_or("?", |&(_, symbol, _)| symbol)
}

/// One review as a block: rating and age, the answer, the marks.
fn entry(review: &Review, now: Millis, muted: Hsla) -> Div {
    let age = (now - review.finished).max(0);
    let when = if age < 60_000 {
        "just now".to_string()
    } else {
        format!("{} ago", span(age))
    };
    let title = format!(
        "{} · {when}{}",
        rating_name(review.rating),
        if review.gave_up { " · gave up" } else { "" }
    );
    let answer = if review.answer.trim().is_empty() {
        div().text_color(muted).child(if review.gave_up {
            "(gave up, nothing written)"
        } else {
            "(nothing written)"
        })
    } else {
        div().child(SharedString::from(review.answer.clone()))
    };
    let marks = review.marks.iter().map(|m| {
        let note = m.note.as_ref().map(|note| {
            div()
                .text_sm()
                .text_color(muted)
                .child(SharedString::from(format!("You wrote: {note}")))
        });
        h_flex()
            .gap_2()
            .items_start()
            .child(div().w(px(16.)).child(mark_symbol(m.mark)))
            .child(
                v_flex()
                    .flex_1()
                    .child(SharedString::from(m.text.clone()))
                    .children(note),
            )
    });
    v_flex()
        .gap_1()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(SharedString::from(title)),
        )
        .child(div().text_sm().text_color(muted).child("Your answer"))
        .child(answer)
        .child(div().text_sm().text_color(muted).child("Key points"))
        .child(v_flex().gap_1().children(marks))
}

impl Editor {
    /// The panel's "History" button: lists the past reviews of the concept in
    /// the panel. The list is read from the database when the dialog opens.
    pub(super) fn show_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(detail) = &open.detail else {
            return;
        };
        let title = open
            .graph
            .node(detail.node)
            .map(|n| n.title.clone())
            .unwrap_or_default();
        let reviews = match self.store.reviews_for_node(detail.node) {
            Ok(reviews) => reviews,
            Err(e) => {
                report(window, cx, format!("Couldn't load the past reviews: {e}"));
                return;
            }
        };
        let now = now_millis();
        window.open_dialog(cx, move |dialog, _, cx| {
            let muted = cx.theme().muted_foreground;
            let list = if reviews.is_empty() {
                v_flex().child(div().child("No reviews saved yet."))
            } else {
                v_flex()
                    .gap_4()
                    .children(reviews.iter().map(|r| entry(r, now, muted)))
            };
            dialog
                .title(SharedString::from(format!("Past reviews: {title}")))
                .w(px(600.))
                .child(
                    div()
                        .id("history-list")
                        .max_h(px(480.))
                        .overflow_y_scroll()
                        .child(list),
                )
                .footer(
                    DialogFooter::new().child(
                        Button::new("close-history")
                            .label("Close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
        });
    }
}
