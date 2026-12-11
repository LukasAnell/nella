//! Study sessions: the header's "Study" button goes through everything that
//! is due in a row, one review or follow-up card after the other. What is
//! next, and the tally at the end, are `nella_core::study`; this module opens
//! the screens (the review and card screens of `review.rs` and
//! `follow_up.rs`, unchanged) and moves on after each save.
//!
//! The session lives in `OpenMap::study` and goes with the map. While it
//! runs, those two screens show a "Skip" button (leave this one for now) and
//! "Cancel" reads "Stop session". Saving a review or an answer moves on to
//! the next item, worked out again from the saved reviews, so a failed review
//! that pulls a prerequisite in changes what comes next.

use std::collections::HashMap;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use nella_core::Uuid;
use nella_core::model::now_millis;
use nella_core::review::Rating;
use nella_core::schedule::Card;
use nella_core::skill_tree::Standing;
use nella_core::study::{DEFAULT_NEW_PER_SESSION, Inputs, Item, Session, Summary};

use super::due::span;
use super::{Editor, OpenMap, report};

/// A session in progress. Dropped with the map when another one is opened.
pub(super) struct Study {
    session: Session,
    /// What is on screen now.
    current: Option<Item>,
    /// The concept on screen had never been reviewed (it counts against the
    /// session's cap of new concepts once it is saved).
    current_is_new: bool,
}

/// What the queue is worked out from, for the open map.
fn inputs<'a>(
    open: &'a OpenMap,
    cards: &'a HashMap<Uuid, Card>,
    standings: &'a HashMap<Uuid, Standing>,
) -> Inputs<'a> {
    Inputs {
        graph: &open.graph,
        cards,
        standings,
        pulled: &open.pulled,
        follow_ups: &open.follow_ups,
    }
}

/// "5 reviews (1 Again, 0 Hard, 3 Good, 1 Easy), 2 follow-up cards (1 right)
/// in 12 min" for the end of a session; "nothing" if nothing was done.
pub(super) fn summary_text(summary: &Summary) -> String {
    let mut parts = Vec::new();
    if summary.reviews > 0 {
        parts.push(format!(
            "{} review{} ({} Again, {} Hard, {} Good, {} Easy)",
            summary.reviews,
            if summary.reviews == 1 { "" } else { "s" },
            summary.again,
            summary.hard,
            summary.good,
            summary.easy,
        ));
    }
    if summary.cards > 0 {
        parts.push(format!(
            "{} follow-up card{} ({} right)",
            summary.cards,
            if summary.cards == 1 { "" } else { "s" },
            summary.cards_right,
        ));
    }
    if parts.is_empty() {
        return "nothing".to_string();
    }
    format!("{} in {}", parts.join(", "), span(summary.elapsed))
}

impl Editor {
    /// The map header's "Study (n)" button: n is how many items a session
    /// would take right now. Disabled while there is nothing to do.
    pub(super) fn study_button(&self, open: &OpenMap, cx: &mut Context<Self>) -> Button {
        let now = now_millis();
        let waiting = match &open.cards {
            Some(cards) => {
                let standings = open.standings();
                Session::new(now, DEFAULT_NEW_PER_SESSION)
                    .queue(&inputs(open, cards, &standings), now)
                    .len()
            }
            None => 0,
        };
        Button::new("study")
            .ghost()
            .label(format!("Study ({waiting})"))
            .tooltip(
                "Go through everything that is due, one after another: concepts, then \
                 follow-up cards, then a few new concepts",
            )
            .disabled(waiting == 0)
            .on_click(cx.listener(|this, _, window, cx| this.start_study(window, cx)))
    }

    /// Starts a session and opens its first item.
    fn start_study(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        if open.study.is_some() || open.review.is_some() || open.card_review.is_some() {
            return;
        }
        open.study = Some(Study {
            session: Session::new(now_millis(), DEFAULT_NEW_PER_SESSION),
            current: None,
            current_is_new: false,
        });
        self.study_next(window, cx);
    }

    /// Opens the next item of the session, or ends it if nothing is left.
    /// Works from the schedule as it is now, so it first lets `sync_cards`
    /// read the review that was just saved.
    fn study_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_cards(window, cx);
        let now = now_millis();
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(mut study) = open.study.take() else {
            return;
        };
        let next = open.cards.as_ref().and_then(|cards| {
            let standings = open.standings();
            study.session.next(&inputs(open, cards, &standings), now)
        });
        let Some(item) = next else {
            self.finish_study(study, window, cx);
            return;
        };
        study.current = Some(item);
        study.current_is_new = match item {
            Item::Concept(id) => !open.cards.as_ref().is_some_and(|c| c.contains_key(&id)),
            Item::FollowUp { .. } => false,
        };
        open.study = Some(study);
        match item {
            Item::Concept(id) => self.begin_review_now(id, window, cx),
            Item::FollowUp {
                review_id,
                key_point_id,
            } => self.begin_card_review(review_id, key_point_id, window, cx),
        }
        // If the screen didn't open (the concept or card went away), stop
        // rather than leave a session with nothing on screen.
        let opened = self
            .open
            .as_ref()
            .is_some_and(|o| o.review.is_some() || o.card_review.is_some());
        if !opened {
            self.end_study(window, cx);
        }
    }

    /// A review of the session was saved: count it and open the next item.
    /// Does nothing outside a session.
    pub(super) fn study_after_review(
        &mut self,
        rating: Rating,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(study) = self.open.as_mut().and_then(|o| o.study.as_mut()) else {
            return;
        };
        study.session.record_review(rating, study.current_is_new);
        study.current = None;
        self.study_next(window, cx);
    }

    /// A follow-up card of the session was answered: count it and open the
    /// next item. Does nothing outside a session.
    pub(super) fn study_after_answer(
        &mut self,
        correct: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(study) = self.open.as_mut().and_then(|o| o.study.as_mut()) else {
            return;
        };
        study.session.record_answer(correct);
        study.current = None;
        self.study_next(window, cx);
    }

    /// "Skip": leaves what is on screen out of this session (it stays due)
    /// and opens the next item.
    pub(super) fn skip_study(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(study) = self.open.as_mut().and_then(|o| o.study.as_mut()) else {
            return;
        };
        if let Some(item) = study.current.take() {
            study.session.skip(item);
        }
        self.close_review(window, cx);
        self.close_card_review(window, cx);
        self.study_next(window, cx);
    }

    /// Ends the session, if there is one (also "Stop session" and a cancelled
    /// screen). Does nothing outside a session.
    pub(super) fn end_study(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(study) = self.open.as_mut().and_then(|o| o.study.take()) else {
            return;
        };
        self.finish_study(study, window, cx);
    }

    /// Tells what the session came to.
    fn finish_study(&mut self, study: Study, window: &mut Window, cx: &mut Context<Self>) {
        let summary = study.session.summary(now_millis());
        let text = if summary.total() == 0 {
            "Nothing to study right now.".to_string()
        } else {
            format!("Study session done: {}.", summary_text(&summary))
        };
        self.canvas_focus.focus(window, cx);
        report(window, cx, Notification::info(text));
        cx.notify();
    }

    /// Whether a session is running on the open map.
    pub(super) fn studying(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.study.is_some())
    }

    /// "3 done · 12 left" for the header of the review and card screens;
    /// `None` outside a session. "Left" includes the item on screen.
    pub(super) fn study_progress(&self) -> Option<String> {
        let open = self.open.as_ref()?;
        let study = open.study.as_ref()?;
        let cards = open.cards.as_ref()?;
        let now = now_millis();
        let standings = open.standings();
        let left = study
            .session
            .queue(&inputs(open, cards, &standings), now)
            .len();
        let done = study.session.summary(now).total();
        Some(format!("{done} done · {left} left"))
    }

    /// The "Skip" button of the review and card screens; `None` outside a
    /// session.
    pub(super) fn skip_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        self.studying().then(|| {
            Button::new("skip-study")
                .ghost()
                .small()
                .label("Skip")
                .tooltip("Leave this one for now: it stays due, and the session goes on")
                .on_click(cx.listener(|this, _, window, cx| this.skip_study(window, cx)))
        })
    }
}

#[cfg(test)]
mod tests {
    use nella_core::study::Summary;

    use super::summary_text;

    fn summary() -> Summary {
        Summary {
            reviews: 0,
            again: 0,
            hard: 0,
            good: 0,
            easy: 0,
            cards: 0,
            cards_right: 0,
            elapsed: 12 * 60_000,
        }
    }

    #[test]
    fn nothing_done_says_so() {
        assert_eq!(summary_text(&summary()), "nothing");
    }

    #[test]
    fn reviews_and_cards_are_counted_with_the_time() {
        let all = Summary {
            reviews: 5,
            again: 1,
            good: 3,
            easy: 1,
            cards: 2,
            cards_right: 1,
            ..summary()
        };
        assert_eq!(
            summary_text(&all),
            "5 reviews (1 Again, 0 Hard, 3 Good, 1 Easy), 2 follow-up cards (1 right) in 12 min"
        );
    }

    #[test]
    fn one_review_is_not_plural() {
        let one = Summary {
            reviews: 1,
            hard: 1,
            ..summary()
        };
        assert_eq!(
            summary_text(&one),
            "1 review (0 Again, 1 Hard, 0 Good, 0 Easy) in 12 min"
        );
        let card = Summary {
            cards: 1,
            cards_right: 1,
            ..summary()
        };
        assert_eq!(summary_text(&card), "1 follow-up card (1 right) in 12 min");
    }
}
