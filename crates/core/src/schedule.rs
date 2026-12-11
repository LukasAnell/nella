//! Scheduling: when is a concept due again, and how well is it remembered?
//!
//! Nothing here is stored. A concept's state is worked out from its saved
//! reviews each time (oldest to newest, through FSRS), so the reviews stay
//! the only source of truth and a change of settings just recomputes.
//! Decision log 2026-12-10.

use std::collections::HashMap;
use std::fmt;

use fsrs::{FSRS, MemoryState};
use uuid::Uuid;

use crate::model::{MapGraph, Millis};
use crate::review::{Rating, Review};

/// The chance of remembering a concept that a review is scheduled for.
pub const DESIRED_RETENTION: f32 = 0.9;

/// The shortest gap between two reviews of one concept. FSRS-7 would ask
/// for a retry within seconds after a fail; an explanation is real effort
/// and the reference was just shown, so nella waits at least a day.
pub const MIN_INTERVAL_DAYS: f32 = 1.0;

const DAY_MILLIS: f64 = 86_400_000.0;

/// What scheduling a concept's reviews can fail with: FSRS refused a memory
/// state (not expected with finite timestamps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleError(String);

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "couldn't schedule the reviews: {}", self.0)
    }
}

impl std::error::Error for ScheduleError {}

/// Where a concept stands after its reviews.
#[derive(Debug, Clone, Copy)]
pub struct Card {
    memory: MemoryState,
    /// When the newest review was saved.
    pub last_review: Millis,
    /// When the next review is due (at least `MIN_INTERVAL_DAYS` later).
    pub due: Millis,
    /// How many reviews went in.
    pub reviews: u32,
}

impl Card {
    /// FSRS stability: the days it takes for the chance of recalling the
    /// concept to fall from 100 % to 90 %.
    pub fn stability(&self) -> f32 {
        self.memory.stability
    }

    /// FSRS difficulty, from 1 (easy) to 10 (hard).
    pub fn difficulty(&self) -> f32 {
        self.memory.difficulty
    }
}

/// Whether a concept is up for review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Never reviewed.
    New,
    /// Reviewed, and the due time has come.
    Due,
    /// Reviewed, and not due yet.
    Waiting,
}

/// One concept's scheduling state; `card` is `None` if it was never reviewed.
#[derive(Debug, Clone, Copy)]
pub struct ConceptSchedule {
    pub node_id: Uuid,
    pub card: Option<Card>,
}

impl ConceptSchedule {
    pub fn status(&self, now: Millis) -> Status {
        match &self.card {
            None => Status::New,
            Some(card) if now >= card.due => Status::Due,
            Some(_) => Status::Waiting,
        }
    }
}

/// The lowest and highest retention a [`Scheduler`] is built with.
pub const MIN_RETENTION: f32 = 0.70;
pub const MAX_RETENTION: f32 = 0.97;

/// Works out cards from reviews. Holds the FSRS model (default parameters)
/// and the retention to schedule for.
pub struct Scheduler {
    fsrs: FSRS,
    retention: f32,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    /// Schedules for `DESIRED_RETENTION`.
    pub fn new() -> Self {
        Self::with_retention(DESIRED_RETENTION)
    }

    /// Schedules for a `retention` between 0 and 1 (the chance of
    /// remembering a concept when it comes due), cut to
    /// `MIN_RETENTION..=MAX_RETENTION`. Changing it only changes the cards
    /// worked out from now on; reviews are not touched.
    pub fn with_retention(retention: f32) -> Self {
        Self {
            fsrs: FSRS::default(),
            retention: retention.clamp(MIN_RETENTION, MAX_RETENTION),
        }
    }

    /// The card for one concept from all of its reviews, in any order.
    /// `None` if there are none. All of `reviews` must be of the same
    /// concept; this doesn't check.
    pub fn card(&self, reviews: &[Review]) -> Result<Option<Card>, ScheduleError> {
        let mut sorted: Vec<&Review> = reviews.iter().collect();
        sorted.sort_by_key(|r| (r.finished, r.id));

        let mut memory: Option<MemoryState> = None;
        let mut previous: Option<Millis> = None;
        let mut interval = MIN_INTERVAL_DAYS;
        for review in &sorted {
            let elapsed = previous.map_or(0., |p| days_between(p, review.finished));
            let next = self
                .fsrs
                .next_states_with_elapsed_days(memory, self.retention, elapsed)
                .map_err(|e| ScheduleError(e.to_string()))?;
            let item = match review.rating {
                Rating::Again => next.again,
                Rating::Hard => next.hard,
                Rating::Good => next.good,
                Rating::Easy => next.easy,
            };
            memory = Some(item.memory);
            interval = item.interval;
            previous = Some(review.finished);
        }

        let (Some(memory), Some(last_review)) = (memory, previous) else {
            return Ok(None);
        };
        let wait = f64::from(interval.max(MIN_INTERVAL_DAYS)) * DAY_MILLIS;
        Ok(Some(Card {
            memory,
            last_review,
            due: last_review + wait.round() as Millis,
            reviews: sorted.len() as u32,
        }))
    }

    /// The estimated chance, 0 to 1, of recalling the concept at `now`.
    pub fn recall(&self, card: &Card, now: Millis) -> f32 {
        self.fsrs
            .current_retrievability(card.memory, days_between(card.last_review, now))
    }

    /// The card of every concept that has reviews, by concept ID, from the
    /// reviews of a whole map in any order. Includes concepts that have
    /// since been deleted; [`concepts`] leaves them out.
    pub fn cards(&self, reviews: &[Review]) -> Result<HashMap<Uuid, Card>, ScheduleError> {
        let mut by_node: HashMap<Uuid, Vec<Review>> = HashMap::new();
        for review in reviews {
            by_node
                .entry(review.node_id)
                .or_default()
                .push(review.clone());
        }
        let mut cards = HashMap::new();
        for (node_id, own) in by_node {
            if let Some(card) = self.card(&own)? {
                cards.insert(node_id, card);
            }
        }
        Ok(cards)
    }

    /// [`cards`](Self::cards) and [`concepts`] in one step.
    pub fn for_map(
        &self,
        graph: &MapGraph,
        reviews: &[Review],
    ) -> Result<Vec<ConceptSchedule>, ScheduleError> {
        Ok(concepts(graph, &self.cards(reviews)?))
    }
}

/// Every concept of `graph` that has key points (the only ones that can be
/// reviewed), in map order, with its card from `cards`.
pub fn concepts(graph: &MapGraph, cards: &HashMap<Uuid, Card>) -> Vec<ConceptSchedule> {
    graph
        .nodes()
        .iter()
        .filter(|n| !n.key_points.is_empty())
        .map(|n| ConceptSchedule {
            node_id: n.id,
            card: cards.get(&n.id).copied(),
        })
        .collect()
}

/// Days from `from` to `to`, never negative.
fn days_between(from: Millis, to: Millis) -> f32 {
    (((to - from).max(0)) as f64 / DAY_MILLIS) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Millis = 86_400_000;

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

    fn card_of(reviews: &[Review]) -> Card {
        Scheduler::new().card(reviews).unwrap().unwrap()
    }

    #[test]
    fn no_reviews_give_no_card() {
        assert!(Scheduler::new().card(&[]).unwrap().is_none());
    }

    #[test]
    fn a_good_review_is_due_after_the_fsrs_interval() {
        let id = Uuid::now_v7();
        let card = card_of(&[review(id, 10 * DAY, Rating::Good)]);
        assert_eq!(card.reviews, 1);
        assert_eq!(card.last_review, 10 * DAY);
        // FSRS-7's first Good interval is about 4.8 days.
        let days = (card.due - card.last_review) as f64 / DAY as f64;
        assert!((4.0..6.0).contains(&days), "{days}");
    }

    #[test]
    fn a_failed_review_still_waits_the_minimum_interval() {
        let id = Uuid::now_v7();
        let card = card_of(&[review(id, 10 * DAY, Rating::Again)]);
        assert_eq!(card.due, 10 * DAY + DAY);
    }

    #[test]
    fn an_easier_rating_is_due_later() {
        let id = Uuid::now_v7();
        let due = |rating| card_of(&[review(id, 0, rating)]).due;
        assert!(due(Rating::Easy) > due(Rating::Good));
        assert!(due(Rating::Good) > due(Rating::Hard));
    }

    #[test]
    fn the_order_the_reviews_come_in_does_not_matter() {
        let id = Uuid::now_v7();
        let first = review(id, 0, Rating::Good);
        let second = review(id, 5 * DAY, Rating::Hard);
        let third = review(id, 9 * DAY, Rating::Good);
        let forward = card_of(&[first.clone(), second.clone(), third.clone()]);
        let shuffled = card_of(&[third, first, second]);
        assert_eq!(forward.due, shuffled.due);
        assert_eq!(forward.last_review, 9 * DAY);
        assert_eq!(forward.reviews, 3);
    }

    #[test]
    fn remembering_after_a_wait_lengthens_the_next_interval() {
        let id = Uuid::now_v7();
        let first = card_of(&[review(id, 0, Rating::Good)]);
        let second = card_of(&[
            review(id, 0, Rating::Good),
            review(id, first.due, Rating::Good),
        ]);
        assert!(second.due - second.last_review > first.due - first.last_review);
    }

    #[test]
    fn recall_is_about_the_target_when_due_and_falls_over_time() {
        let id = Uuid::now_v7();
        let scheduler = Scheduler::new();
        let card = card_of(&[review(id, 0, Rating::Good)]);
        assert!(scheduler.recall(&card, 0) > 0.99);
        let at_due = scheduler.recall(&card, card.due);
        assert!((at_due - DESIRED_RETENTION).abs() < 0.02, "{at_due}");
        assert!(scheduler.recall(&card, card.due + 10 * DAY) < at_due);
        // A time before the review is treated as the moment of the review.
        assert!(scheduler.recall(&card, -DAY) > 0.99);
    }

    #[test]
    fn a_higher_retention_asks_for_earlier_reviews() {
        let id = Uuid::now_v7();
        let reviews = [review(id, 0, Rating::Good)];
        let interval = |retention: f32| {
            let card = Scheduler::with_retention(retention)
                .card(&reviews)
                .unwrap()
                .unwrap();
            card.due - card.last_review
        };
        // Not strict between neighbours: the one-day minimum can level them.
        assert!(interval(0.75) > interval(0.95));
        assert!(interval(0.75) >= interval(0.9));
        assert!(interval(0.9) >= interval(0.95));
        // Out-of-range values are cut, not refused.
        assert_eq!(interval(0.1), interval(MIN_RETENTION));
        assert_eq!(interval(2.0), interval(MAX_RETENTION));
        assert_eq!(Scheduler::new().retention, DESIRED_RETENTION);
    }

    #[test]
    fn a_card_reports_its_stability_and_difficulty() {
        let id = Uuid::now_v7();
        let first = card_of(&[review(id, 0, Rating::Good)]);
        assert!(first.stability() > 0.);
        assert!((1.0..=10.0).contains(&first.difficulty()));
        // Remembering it after the wait makes the memory last longer.
        let second = card_of(&[
            review(id, 0, Rating::Good),
            review(id, first.due, Rating::Good),
        ]);
        assert!(second.stability() > first.stability());
    }

    #[test]
    fn a_concept_is_new_then_waiting_then_due() {
        let id = Uuid::now_v7();
        let new = ConceptSchedule {
            node_id: id,
            card: None,
        };
        assert_eq!(new.status(0), Status::New);

        let card = card_of(&[review(id, 0, Rating::Good)]);
        let reviewed = ConceptSchedule {
            node_id: id,
            card: Some(card),
        };
        assert_eq!(reviewed.status(card.due - 1), Status::Waiting);
        assert_eq!(reviewed.status(card.due), Status::Due);
        assert_eq!(reviewed.status(card.due + DAY), Status::Due);
    }

    #[test]
    fn a_map_is_scheduled_per_concept_and_skips_ones_without_key_points() {
        let mut g = MapGraph::new("Linear algebra");
        let vectors = g.add_node("Vectors", 0., 0.);
        let matrices = g.add_node("Matrices", 0., 100.);
        let notation = g.add_node("Notation", 0., 200.);
        g.add_key_point(vectors, "Magnitude and direction").unwrap();
        g.add_key_point(matrices, "Rows × columns").unwrap();
        let gone = Uuid::now_v7();

        let reviews = [
            review(matrices, 0, Rating::Good),
            review(gone, 0, Rating::Good),
            review(matrices, 5 * DAY, Rating::Easy),
        ];
        let schedule = Scheduler::new().for_map(&g, &reviews).unwrap();

        let ids: Vec<Uuid> = schedule.iter().map(|s| s.node_id).collect();
        assert_eq!(ids, [vectors, matrices]);
        assert!(!ids.contains(&notation));
        assert!(schedule[0].card.is_none());
        assert_eq!(schedule[1].card.unwrap().reviews, 2);
    }
}
