//! Misconception cards: a follow-up for every key point you marked ⚠.
//!
//! Nothing about a card is stored except your answers ([`CardAnswer`]). Like
//! scheduling and the skill tree, the cards are worked out from the saved
//! reviews each time, so undo, delete and import need no extra care. Design:
//! `docs/review-design.md` → *Misconceptions*; decision log 2026-12-10.
//!
//! The rules:
//!
//! - Every ⚠ mark makes one card for that key point. If a later review marks
//!   the same key point ⚠ again, the card from that review replaces the old
//!   one and the count starts over. A later review marking it ✓ changes
//!   nothing: the card has to be answered.
//! - A card is due [`GAP`] after its last event: the ⚠ review, or your latest
//!   answer.
//! - A ✓ answer counts only if it comes at least [`GAP`] after the previous
//!   counted one; a ✗ answer resets the count. A card is *cleared* after
//!   [`CLEAR_AFTER`] counted ✓ answers in a row.
//! - A concept is *shaky* while any of its cards is not cleared. That is a
//!   mark to show, nothing more: it never changes whether the concept is
//!   passed, locked or at risk.

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use crate::model::{MapGraph, Millis, now_millis};
use crate::review::{Mark, Review};

/// How long a card waits after its last event, and the least time between
/// two ✓ answers that both count: 24 hours (not calendar days, so no time
/// zones are needed here).
pub const GAP: Millis = 86_400_000;

/// How many ✓ answers in a row clear a card.
pub const CLEAR_AFTER: u32 = 2;

/// One answer to a card, saved once and never changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardAnswer {
    pub id: Uuid,
    pub map_id: Uuid,
    /// The concept the card belongs to. The record stays if the concept is
    /// deleted, like a review.
    pub node_id: Uuid,
    /// The review whose ⚠ mark made the card, with `key_point_id`: together
    /// they say which card this answers.
    pub review_id: Uuid,
    pub key_point_id: Uuid,
    /// What was typed.
    pub answer: String,
    /// The self-grade: ✓ (`true`) or ✗.
    pub correct: bool,
    pub answered: Millis,
    pub created: Millis,
}

impl CardAnswer {
    /// An answer to `card`, given now.
    pub fn new(card: &Card, answer: impl Into<String>, correct: bool) -> Self {
        let now = now_millis();
        Self {
            id: Uuid::now_v7(),
            map_id: card.map_id,
            node_id: card.node_id,
            review_id: card.review_id,
            key_point_id: card.key_point_id,
            answer: answer.into(),
            correct,
            answered: now,
            created: now,
        }
    }
}

/// The follow-up for one ⚠ mark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub map_id: Uuid,
    pub node_id: Uuid,
    /// The review that marked the key point ⚠.
    pub review_id: Uuid,
    pub key_point_id: Uuid,
    /// The key point's wording at review time.
    pub text: String,
    /// What was written about the mark, if anything.
    pub note: Option<String>,
    /// The other concept the mark was said to be mixed up with, if one was
    /// picked. The concept may be gone from the map by now.
    pub mixed_up_with: Option<Uuid>,
    /// When that review was saved.
    pub flagged: Millis,
    /// ✓ answers counted so far in the current run (a ✗ resets it).
    pub correct_in_a_row: u32,
    /// When the card is next due. Meaningless once cleared.
    pub due: Millis,
    pub cleared: bool,
}

impl Card {
    /// Not cleared, and due at `now`.
    pub fn is_due(&self, now: Millis) -> bool {
        !self.cleared && now >= self.due
    }
}

/// Every card of `graph`'s concepts, cleared ones included, oldest ⚠ first.
/// `reviews` and `answers` are the map's, in any order; those of deleted
/// concepts (not in `graph`) are ignored.
pub fn cards(graph: &MapGraph, reviews: &[Review], answers: &[CardAnswer]) -> Vec<Card> {
    // The newest ⚠ review of each key point makes its card.
    let mut newest: HashMap<(Uuid, Uuid), (&Review, usize)> = HashMap::new();
    for review in reviews {
        if graph.node(review.node_id).is_none() {
            continue;
        }
        for (position, mark) in review.marks.iter().enumerate() {
            if mark.mark != Mark::Wrong {
                continue;
            }
            let key = (review.node_id, mark.key_point_id);
            let replace = newest
                .get(&key)
                .is_none_or(|(old, _)| (review.finished, review.id) > (old.finished, old.id));
            if replace {
                newest.insert(key, (review, position));
            }
        }
    }

    let mut by_card: HashMap<(Uuid, Uuid), Vec<&CardAnswer>> = HashMap::new();
    for answer in answers {
        by_card
            .entry((answer.review_id, answer.key_point_id))
            .or_default()
            .push(answer);
    }

    let mut cards: Vec<Card> = newest
        .into_values()
        .map(|(review, position)| {
            let mark = &review.marks[position];
            let mut own = by_card
                .remove(&(review.id, mark.key_point_id))
                .unwrap_or_default();
            own.sort_by_key(|a| (a.answered, a.id));

            let mut in_a_row = 0;
            let mut last_counted: Option<Millis> = None;
            let mut last_event = review.finished;
            for answer in own {
                last_event = last_event.max(answer.answered);
                if !answer.correct {
                    in_a_row = 0;
                    last_counted = None;
                } else if last_counted.is_none_or(|t| answer.answered - t >= GAP) {
                    in_a_row += 1;
                    last_counted = Some(answer.answered);
                }
            }
            Card {
                map_id: review.map_id,
                node_id: review.node_id,
                review_id: review.id,
                key_point_id: mark.key_point_id,
                text: mark.text.clone(),
                note: mark.note.clone(),
                mixed_up_with: mark.mixed_up_with,
                flagged: review.finished,
                correct_in_a_row: in_a_row,
                due: last_event.saturating_add(GAP),
                cleared: in_a_row >= CLEAR_AFTER,
            }
        })
        .collect();
    cards.sort_by_key(|c| (c.flagged, c.review_id, c.key_point_id));
    cards
}

/// The concepts with a card that is not cleared.
pub fn shaky(cards: &[Card]) -> HashSet<Uuid> {
    cards
        .iter()
        .filter(|c| !c.cleared)
        .map(|c| c.node_id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::Rating;

    use Mark::{Covered, Missed, Partial, Wrong};

    /// A map with one concept with two key points.
    fn graph() -> MapGraph {
        let mut g = MapGraph::new("Linear algebra");
        let id = g.add_node("Matrices", 0., 0.);
        g.add_key_point(id, "Rows × columns").unwrap();
        g.add_key_point(id, "Columns are images of the basis vectors")
            .unwrap();
        g
    }

    /// A review of the concept finished at `finished`, with one mark per key
    /// point and a note on every ⚠.
    fn review(g: &MapGraph, finished: Millis, marks: &[Mark]) -> Review {
        let notes: Vec<Option<String>> = marks
            .iter()
            .map(|m| (*m == Wrong).then(|| "I mixed it up".to_string()))
            .collect();
        let mut r = Review::new(&g.nodes()[0], 0, "", false, marks, Rating::Again)
            .unwrap()
            .with_notes(&notes)
            .unwrap();
        r.finished = finished;
        r
    }

    /// An answer to `card` at `answered`.
    fn answer(card: &Card, answered: Millis, correct: bool) -> CardAnswer {
        let mut a = CardAnswer::new(card, "because", correct);
        a.answered = answered;
        a
    }

    fn only(cards: Vec<Card>) -> Card {
        assert_eq!(cards.len(), 1, "{cards:?}");
        cards.into_iter().next().unwrap()
    }

    #[test]
    fn a_wrong_mark_makes_a_card_and_the_others_do_not() {
        let g = graph();
        assert!(cards(&g, &[review(&g, 5, &[Covered, Partial])], &[]).is_empty());
        assert!(cards(&g, &[review(&g, 5, &[Missed, Covered])], &[]).is_empty());

        let card = only(cards(&g, &[review(&g, 5, &[Covered, Wrong])], &[]));
        assert_eq!(card.node_id, g.nodes()[0].id);
        assert_eq!(card.key_point_id, g.nodes()[0].key_points[1].id);
        assert_eq!(card.text, "Columns are images of the basis vectors");
        assert_eq!(card.note.as_deref(), Some("I mixed it up"));
        assert_eq!(card.flagged, 5);
        assert_eq!(card.correct_in_a_row, 0);
        assert!(!card.cleared);
    }

    #[test]
    fn a_card_remembers_the_concept_it_was_mixed_up_with() {
        let g = graph();
        let other = Uuid::now_v7();
        let r = review(&g, 5, &[Covered, Wrong])
            .with_mixed_up_with(&[None, Some(other)])
            .unwrap();
        assert_eq!(only(cards(&g, &[r], &[])).mixed_up_with, Some(other));
        let plain = review(&g, 5, &[Covered, Wrong]);
        assert_eq!(only(cards(&g, &[plain], &[])).mixed_up_with, None);
    }

    #[test]
    fn two_wrong_marks_make_two_cards() {
        let g = graph();
        assert_eq!(cards(&g, &[review(&g, 5, &[Wrong, Wrong])], &[]).len(), 2);
    }

    #[test]
    fn a_card_is_due_a_day_after_the_review() {
        let g = graph();
        let card = only(cards(&g, &[review(&g, 1_000, &[Wrong, Covered])], &[]));
        assert_eq!(card.due, 1_000 + GAP);
        assert!(!card.is_due(1_000 + GAP - 1));
        assert!(card.is_due(1_000 + GAP));
    }

    #[test]
    fn one_right_answer_is_not_enough_and_moves_the_due_time() {
        let g = graph();
        let r = review(&g, 0, &[Wrong, Covered]);
        let first = only(cards(&g, std::slice::from_ref(&r), &[]));
        let a = answer(&first, GAP, true);
        let card = only(cards(&g, &[r], &[a]));
        assert_eq!(card.correct_in_a_row, 1);
        assert!(!card.cleared);
        assert_eq!(card.due, 2 * GAP);
        assert!(!card.is_due(2 * GAP - 1));
        assert_eq!(shaky(&[card]), HashSet::from([g.nodes()[0].id]));
    }

    #[test]
    fn two_right_answers_a_day_apart_clear_the_card() {
        let g = graph();
        let r = review(&g, 0, &[Wrong, Covered]);
        let first = only(cards(&g, std::slice::from_ref(&r), &[]));
        let answers = [answer(&first, GAP, true), answer(&first, 2 * GAP, true)];
        let card = only(cards(&g, &[r], &answers));
        assert_eq!(card.correct_in_a_row, 2);
        assert!(card.cleared);
        assert!(!card.is_due(100 * GAP));
        assert!(shaky(&[card]).is_empty());
    }

    #[test]
    fn the_order_the_answers_come_in_does_not_matter() {
        let g = graph();
        let r = review(&g, 0, &[Wrong, Covered]);
        let first = only(cards(&g, std::slice::from_ref(&r), &[]));
        let answers = [answer(&first, 2 * GAP, true), answer(&first, GAP, true)];
        assert!(only(cards(&g, &[r], &answers)).cleared);
    }

    #[test]
    fn a_wrong_answer_resets_the_count() {
        let g = graph();
        let r = review(&g, 0, &[Wrong, Covered]);
        let first = only(cards(&g, std::slice::from_ref(&r), &[]));
        let answers = [
            answer(&first, GAP, true),
            answer(&first, 2 * GAP, false),
            answer(&first, 3 * GAP, true),
        ];
        let card = only(cards(&g, std::slice::from_ref(&r), &answers));
        assert_eq!(card.correct_in_a_row, 1);
        assert!(!card.cleared);
        assert_eq!(card.due, 4 * GAP);

        let mut more = answers.to_vec();
        more.push(answer(&first, 4 * GAP, true));
        assert!(only(cards(&g, &[r], &more)).cleared);
    }

    #[test]
    fn two_right_answers_within_a_day_count_once() {
        let g = graph();
        let r = review(&g, 0, &[Wrong, Covered]);
        let first = only(cards(&g, std::slice::from_ref(&r), &[]));
        let answers = [
            answer(&first, GAP, true),
            answer(&first, GAP + GAP / 2, true),
        ];
        let card = only(cards(&g, &[r], &answers));
        assert_eq!(card.correct_in_a_row, 1);
        assert!(!card.cleared);
        // The extra answer still counts as an event for the due time.
        assert_eq!(card.due, GAP + GAP / 2 + GAP);
    }

    #[test]
    fn a_new_wrong_mark_replaces_the_card_and_restarts_the_count() {
        let g = graph();
        let old = review(&g, 0, &[Wrong, Covered]);
        let first = only(cards(&g, std::slice::from_ref(&old), &[]));
        let answers = [answer(&first, GAP, true)];

        let newer = review(&g, 5 * GAP, &[Wrong, Covered]);
        let card = only(cards(&g, &[old, newer.clone()], &answers));
        assert_eq!(card.review_id, newer.id);
        assert_eq!(card.correct_in_a_row, 0);
        assert_eq!(card.due, 6 * GAP);
    }

    #[test]
    fn a_later_review_marking_it_covered_does_not_clear_the_card() {
        let g = graph();
        let old = review(&g, 0, &[Wrong, Covered]);
        let later = review(&g, 5 * GAP, &[Covered, Covered]);
        let card = only(cards(&g, &[old.clone(), later], &[]));
        assert_eq!(card.review_id, old.id);
        assert!(!card.cleared);
    }

    #[test]
    fn answers_belong_to_their_own_card() {
        let g = graph();
        let r = review(&g, 0, &[Wrong, Wrong]);
        let all = cards(&g, std::slice::from_ref(&r), &[]);
        assert_eq!(all.len(), 2);
        let answers = [answer(&all[0], GAP, true), answer(&all[0], 2 * GAP, true)];
        let after = cards(&g, &[r], &answers);
        assert_eq!(after.iter().filter(|c| c.cleared).count(), 1);
        assert_eq!(after.iter().filter(|c| !c.cleared).count(), 1);
    }

    #[test]
    fn cards_of_a_deleted_concept_are_ignored() {
        let mut g = graph();
        let r = review(&g, 0, &[Wrong, Covered]);
        let id = g.nodes()[0].id;
        g.remove_node(id);
        assert!(cards(&g, &[r], &[]).is_empty());
    }

    #[test]
    fn a_card_keeps_the_wording_from_review_time() {
        let mut g = graph();
        let r = review(&g, 0, &[Wrong, Covered]);
        let (node, kp) = (g.nodes()[0].id, g.nodes()[0].key_points[0].id);
        g.set_key_point(node, kp, "Something else entirely");
        let card = only(cards(&g, &[r], &[]));
        assert_eq!(card.text, "Rows × columns");
    }

    #[test]
    fn only_concepts_with_an_open_card_are_shaky() {
        let g = graph();
        let r = review(&g, 0, &[Wrong, Covered]);
        assert!(shaky(&cards(&g, &[review(&g, 0, &[Covered, Covered])], &[])).is_empty());
        assert_eq!(
            shaky(&cards(&g, &[r], &[])),
            HashSet::from([g.nodes()[0].id])
        );
    }
}
