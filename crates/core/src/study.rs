//! Study sessions: go through everything that is due in a row.
//!
//! Nothing here is stored. A [`Session`] only remembers what happened since
//! it started (what was skipped, how many new concepts were taken, how the
//! reviews were rated); what is due is worked out again from the schedule
//! each time, so a failed review that pulls a prerequisite in, or a pass
//! that unlocks a dependent, changes the queue at once. Decision log
//! 2026-12-11.
//!
//! The queue, in this order:
//!
//! 1. concepts that are due, most overdue first;
//! 2. prerequisites pulled in by a failed review (`skill_tree::pulled_in`);
//! 3. follow-up cards for ⚠ marks that are due, most overdue first;
//! 4. concepts never reviewed, in map order, at most
//!    [`DEFAULT_NEW_PER_SESSION`] (or the cap given) per session.
//!
//! Locked concepts are left out: the soft lock still lets you review one by
//! hand, but a session doesn't ask about it.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use crate::card::Card as FollowUp;
use crate::model::{MapGraph, Millis};
use crate::review::Rating;
use crate::schedule::{Card, Status, concepts};
use crate::skill_tree::{Standing, State};

/// How many concepts that were never reviewed one session takes, unless the
/// caller gives another cap.
pub const DEFAULT_NEW_PER_SESSION: usize = 10;

/// One thing to do in a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Item {
    /// Review a concept.
    Concept(Uuid),
    /// Answer the follow-up card made by the ⚠ mark on `key_point_id` in
    /// review `review_id`.
    FollowUp { review_id: Uuid, key_point_id: Uuid },
}

/// What the queue is worked out from. All of it is current state of the open
/// map; the front end already keeps these.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub graph: &'a MapGraph,
    /// The schedule of each reviewed concept (`Scheduler::cards`).
    pub cards: &'a HashMap<Uuid, Card>,
    /// Open, locked or at risk (`skill_tree::standings_from`).
    pub standings: &'a HashMap<Uuid, Standing>,
    /// Prerequisite → the dependents whose failed review pulled it in
    /// (`skill_tree::pulled_in`).
    pub pulled: &'a HashMap<Uuid, Vec<Uuid>>,
    /// Every follow-up card of the map, cleared ones included
    /// (`card::cards`).
    pub follow_ups: &'a [FollowUp],
}

/// A session in progress.
#[derive(Debug, Clone)]
pub struct Session {
    new_cap: usize,
    started: Millis,
    /// New concepts reviewed so far, counted against `new_cap`.
    new_taken: usize,
    /// Left out for the rest of this session.
    skipped: HashSet<Item>,
    ratings: [usize; 4],
    cards: usize,
    cards_right: usize,
}

/// What a session came to; see [`Session::summary`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    /// Concept reviews saved.
    pub reviews: usize,
    pub again: usize,
    pub hard: usize,
    pub good: usize,
    pub easy: usize,
    /// Follow-up cards answered, and how many of them were right.
    pub cards: usize,
    pub cards_right: usize,
    /// From the start of the session to now, breaks included.
    pub elapsed: Millis,
}

impl Summary {
    /// Everything done, reviews and cards together.
    pub fn total(&self) -> usize {
        self.reviews + self.cards
    }
}

impl Session {
    /// A session that starts at `now` and takes at most `new_cap` concepts
    /// that were never reviewed.
    pub fn new(now: Millis, new_cap: usize) -> Self {
        Self {
            new_cap,
            started: now,
            new_taken: 0,
            skipped: HashSet::new(),
            ratings: [0; 4],
            cards: 0,
            cards_right: 0,
        }
    }

    /// What is left to do, in the order described at the top of this module.
    pub fn queue(&self, inputs: &Inputs, now: Millis) -> Vec<Item> {
        let locked = |id: &Uuid| {
            inputs
                .standings
                .get(id)
                .is_some_and(|s| s.state == State::Locked)
        };
        // (how overdue, concept) for the due ones; the other two keep map
        // order.
        let mut due: Vec<(Millis, Uuid)> = Vec::new();
        let mut pulled: Vec<Uuid> = Vec::new();
        let mut new: Vec<Uuid> = Vec::new();
        for concept in concepts(inputs.graph, inputs.cards) {
            let id = concept.node_id;
            if locked(&id) || self.skipped.contains(&Item::Concept(id)) {
                continue;
            }
            match (concept.status(now), concept.card) {
                (Status::Due, Some(card)) => due.push((now - card.due, id)),
                (Status::Waiting, _) if inputs.pulled.contains_key(&id) => pulled.push(id),
                (Status::New, _) => new.push(id),
                _ => {}
            }
        }
        // A stable sort: concepts equally overdue stay in map order.
        due.sort_by_key(|&(overdue, _)| Reverse(overdue));

        let mut cards: Vec<(Millis, Item)> = inputs
            .follow_ups
            .iter()
            .filter(|c| c.is_due(now))
            .map(|c| {
                let item = Item::FollowUp {
                    review_id: c.review_id,
                    key_point_id: c.key_point_id,
                };
                (now - c.due, item)
            })
            .filter(|(_, item)| !self.skipped.contains(item))
            .collect();
        cards.sort_by_key(|&(overdue, _)| Reverse(overdue));

        new.truncate(self.new_cap.saturating_sub(self.new_taken));

        due.into_iter()
            .map(|(_, id)| Item::Concept(id))
            .chain(pulled.into_iter().map(Item::Concept))
            .chain(cards.into_iter().map(|(_, item)| item))
            .chain(new.into_iter().map(Item::Concept))
            .collect()
    }

    /// The next thing to do, or `None` when the queue is empty.
    pub fn next(&self, inputs: &Inputs, now: Millis) -> Option<Item> {
        self.queue(inputs, now).into_iter().next()
    }

    /// Leaves `item` out for the rest of the session. It isn't saved
    /// anywhere: it is due again next time.
    pub fn skip(&mut self, item: Item) {
        self.skipped.insert(item);
    }

    /// A concept review was saved with `rating`; `was_new` if the concept
    /// had never been reviewed before (it counts against the cap).
    pub fn record_review(&mut self, rating: Rating, was_new: bool) {
        self.ratings[rating.number() as usize - 1] += 1;
        if was_new {
            self.new_taken += 1;
        }
    }

    /// A follow-up card was answered.
    pub fn record_answer(&mut self, correct: bool) {
        self.cards += 1;
        if correct {
            self.cards_right += 1;
        }
    }

    pub fn summary(&self, now: Millis) -> Summary {
        let [again, hard, good, easy] = self.ratings;
        Summary {
            reviews: again + hard + good + easy,
            again,
            hard,
            good,
            easy,
            cards: self.cards,
            cards_right: self.cards_right,
            elapsed: (now - self.started).max(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::Review;
    use crate::schedule::Scheduler;
    use crate::skill_tree::{passed_concepts, standings_from};

    const DAY: Millis = 86_400_000;
    const NOW: Millis = 100 * DAY;

    fn review(node_id: Uuid, finished: Millis, rating: Rating) -> Review {
        Review {
            id: Uuid::now_v7(),
            map_id: Uuid::nil(),
            node_id,
            started: finished,
            finished,
            answer: String::new(),
            gave_up: false,
            rating,
            marks: Vec::new(),
            created: finished,
            updated: finished,
        }
    }

    fn follow_up(due: Millis) -> FollowUp {
        FollowUp {
            map_id: Uuid::nil(),
            node_id: Uuid::nil(),
            review_id: Uuid::now_v7(),
            key_point_id: Uuid::now_v7(),
            text: String::new(),
            note: None,
            mixed_up_with: None,
            flagged: 0,
            correct_in_a_row: 0,
            due,
            cleared: false,
        }
    }

    /// A map of concepts "A", "B", ... each with one key point.
    fn map(titles: &[&str]) -> (MapGraph, Vec<Uuid>) {
        let mut g = MapGraph::new("Test");
        let ids: Vec<Uuid> = titles
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let id = g.add_node(*t, 0., i as f32 * 100.);
                g.add_key_point(id, "A point").unwrap();
                id
            })
            .collect();
        (g, ids)
    }

    /// The queue of `graph` at `NOW` for a fresh session with `cap` new
    /// concepts, from `reviews` and `follow_ups`.
    fn queue_of(
        graph: &MapGraph,
        reviews: &[Review],
        follow_ups: &[FollowUp],
        pulled: &HashMap<Uuid, Vec<Uuid>>,
        cap: usize,
    ) -> Vec<Item> {
        let cards = Scheduler::new().cards(reviews).unwrap();
        let standings = standings_from(graph, &passed_concepts(reviews));
        let inputs = Inputs {
            graph,
            cards: &cards,
            standings: &standings,
            pulled,
            follow_ups,
        };
        Session::new(NOW, cap).queue(&inputs, NOW)
    }

    fn concept(id: Uuid) -> Item {
        Item::Concept(id)
    }

    #[test]
    fn due_concepts_come_first_and_the_most_overdue_leads() {
        let (g, ids) = map(&["A", "B", "C"]);
        let reviews = [
            review(ids[0], NOW - 30 * DAY, Rating::Good),
            review(ids[1], NOW - 60 * DAY, Rating::Good),
        ];
        let queue = queue_of(&g, &reviews, &[], &HashMap::new(), 10);
        assert_eq!(queue, [concept(ids[1]), concept(ids[0]), concept(ids[2])]);
    }

    #[test]
    fn a_concept_that_is_not_due_yet_is_left_out() {
        let (g, ids) = map(&["A"]);
        let reviews = [review(ids[0], NOW - DAY / 24, Rating::Good)];
        assert!(queue_of(&g, &reviews, &[], &HashMap::new(), 10).is_empty());
    }

    #[test]
    fn new_concepts_stop_at_the_cap() {
        let (g, ids) = map(&["A", "B", "C", "D"]);
        let queue = queue_of(&g, &[], &[], &HashMap::new(), 2);
        assert_eq!(queue, [concept(ids[0]), concept(ids[1])]);
        assert!(queue_of(&g, &[], &[], &HashMap::new(), 0).is_empty());
    }

    #[test]
    fn reviewing_a_new_concept_uses_up_the_cap() {
        let (g, ids) = map(&["A", "B", "C"]);
        let mut session = Session::new(NOW, 2);
        let cards = HashMap::new();
        let standings = standings_from(&g, &HashSet::new());
        let pulled = HashMap::new();
        let inputs = Inputs {
            graph: &g,
            cards: &cards,
            standings: &standings,
            pulled: &pulled,
            follow_ups: &[],
        };
        assert_eq!(session.queue(&inputs, NOW).len(), 2);
        session.record_review(Rating::Good, true);
        // The review itself isn't in `cards` here, so only the cap shrinks.
        assert_eq!(session.queue(&inputs, NOW), [concept(ids[0])]);
        session.record_review(Rating::Good, true);
        assert!(session.queue(&inputs, NOW).is_empty());
    }

    #[test]
    fn a_review_of_an_old_concept_does_not_use_up_the_cap() {
        let mut session = Session::new(NOW, 1);
        session.record_review(Rating::Good, false);
        assert_eq!(session.new_taken, 0);
    }

    #[test]
    fn locked_concepts_are_left_out() {
        // A requires B: B is locked until A is passed.
        let (mut g, ids) = map(&["A", "B"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        let queue = queue_of(&g, &[], &[], &HashMap::new(), 10);
        assert_eq!(queue, [concept(ids[0])]);

        // Once A is passed (and not due), B is open and new.
        let reviews = [review(ids[0], NOW - DAY / 24, Rating::Good)];
        let queue = queue_of(&g, &reviews, &[], &HashMap::new(), 10);
        assert_eq!(queue, [concept(ids[1])]);
    }

    #[test]
    fn a_locked_concept_that_is_due_is_left_out_too() {
        // Both were failed (Again), B earlier: B is due but locked by A.
        let (mut g, ids) = map(&["A", "B"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        let reviews = [
            review(ids[1], NOW - 40 * DAY, Rating::Again),
            review(ids[0], NOW - 30 * DAY, Rating::Again),
        ];
        let queue = queue_of(&g, &reviews, &[], &HashMap::new(), 10);
        assert_eq!(queue, [concept(ids[0])]);
    }

    #[test]
    fn an_at_risk_concept_that_is_due_stays_in() {
        // B was passed, then A (its prerequisite) was failed: B is at risk,
        // which blocks nothing, so it is still reviewed when due.
        let (mut g, ids) = map(&["A", "B"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        let reviews = [
            review(ids[1], NOW - 40 * DAY, Rating::Good),
            review(ids[0], NOW - 30 * DAY, Rating::Again),
        ];
        let queue = queue_of(&g, &reviews, &[], &HashMap::new(), 10);
        assert_eq!(queue, [concept(ids[1]), concept(ids[0])]);
    }

    #[test]
    fn a_pulled_in_prerequisite_comes_after_the_due_ones() {
        let (g, ids) = map(&["A", "B", "C"]);
        // A and B were reviewed an hour ago (waiting); C is due.
        let reviews = [
            review(ids[0], NOW - DAY / 24, Rating::Good),
            review(ids[1], NOW - DAY / 24, Rating::Good),
            review(ids[2], NOW - 30 * DAY, Rating::Good),
        ];
        let pulled = HashMap::from([(ids[1], vec![ids[2]])]);
        let queue = queue_of(&g, &reviews, &[], &pulled, 10);
        assert_eq!(queue, [concept(ids[2]), concept(ids[1])]);
    }

    #[test]
    fn follow_up_cards_come_after_concepts_and_before_new_ones() {
        let (g, ids) = map(&["A", "B"]);
        let reviews = [review(ids[0], NOW - 30 * DAY, Rating::Good)];
        let older = follow_up(NOW - 5 * DAY);
        let newer = follow_up(NOW - DAY);
        let later = follow_up(NOW + DAY);
        let mut cleared = follow_up(NOW - 9 * DAY);
        cleared.cleared = true;
        let cards = [newer.clone(), older.clone(), later, cleared];
        let queue = queue_of(&g, &reviews, &cards, &HashMap::new(), 10);
        let item = |c: &FollowUp| Item::FollowUp {
            review_id: c.review_id,
            key_point_id: c.key_point_id,
        };
        assert_eq!(
            queue,
            [concept(ids[0]), item(&older), item(&newer), concept(ids[1])]
        );
    }

    #[test]
    fn a_skipped_item_is_left_out_for_the_session() {
        let (g, ids) = map(&["A", "B"]);
        let card = follow_up(NOW - DAY);
        let cards = HashMap::new();
        let standings = standings_from(&g, &HashSet::new());
        let pulled = HashMap::new();
        let follow_ups = [card.clone()];
        let inputs = Inputs {
            graph: &g,
            cards: &cards,
            standings: &standings,
            pulled: &pulled,
            follow_ups: &follow_ups,
        };
        // The card comes first: new concepts are last in the queue.
        let item = Item::FollowUp {
            review_id: card.review_id,
            key_point_id: card.key_point_id,
        };
        let mut session = Session::new(NOW, 10);
        assert_eq!(session.next(&inputs, NOW), Some(item));
        session.skip(item);
        assert_eq!(session.next(&inputs, NOW), Some(concept(ids[0])));
        session.skip(concept(ids[0]));
        assert_eq!(session.next(&inputs, NOW), Some(concept(ids[1])));
        session.skip(concept(ids[1]));
        assert_eq!(session.next(&inputs, NOW), None);
    }

    #[test]
    fn concepts_without_key_points_are_not_in_the_queue() {
        let mut g = MapGraph::new("Test");
        g.add_node("Empty", 0., 0.);
        assert!(queue_of(&g, &[], &[], &HashMap::new(), 10).is_empty());
    }

    #[test]
    fn the_summary_counts_ratings_cards_and_time() {
        let mut session = Session::new(NOW, 10);
        session.record_review(Rating::Again, false);
        session.record_review(Rating::Good, true);
        session.record_review(Rating::Good, false);
        session.record_review(Rating::Easy, false);
        session.record_answer(true);
        session.record_answer(false);
        let summary = session.summary(NOW + 90_000);
        assert_eq!(
            summary,
            Summary {
                reviews: 4,
                again: 1,
                hard: 0,
                good: 2,
                easy: 1,
                cards: 2,
                cards_right: 1,
                elapsed: 90_000,
            }
        );
        assert_eq!(summary.total(), 6);
    }

    #[test]
    fn the_elapsed_time_is_never_negative() {
        let session = Session::new(NOW, 10);
        assert_eq!(session.summary(NOW - 5).elapsed, 0);
    }
}
