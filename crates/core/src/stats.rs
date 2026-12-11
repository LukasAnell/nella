//! Statistics: counts, streaks and a forecast, for the Stats dialog.
//!
//! Like scheduling, nothing here is stored. Every function works out its
//! answer from the saved reviews, the schedule and the skill tree each time
//! it is called, so there is no second copy that could drift.
//!
//! Days are *local* days. The core has no clock or time-zone code, so each
//! function that groups by day takes the offset from UTC in minutes (east is
//! positive) and the front end supplies it.

use std::collections::{BTreeMap, HashMap};

use uuid::Uuid;

use crate::model::Millis;
use crate::review::Review;
use crate::schedule::{ConceptSchedule, Status};
use crate::skill_tree::{Standing, State};

const DAY_MILLIS: Millis = 86_400_000;
const MINUTE_MILLIS: Millis = 60_000;

/// The longest a single review counts towards the time spent. A review is
/// timed from the prompt to the save, so one left open overnight would
/// otherwise add the whole night.
pub const MAX_REVIEW_MILLIS: Millis = 3_600_000;

/// The local day a time falls on, as days since 1970-01-01 (day 0 is the
/// first day of 1970 in that offset). `utc_offset_minutes` is east of UTC.
pub fn day_of(time: Millis, utc_offset_minutes: i32) -> i64 {
    (time + Millis::from(utc_offset_minutes) * MINUTE_MILLIS).div_euclid(DAY_MILLIS)
}

/// Totals for one map.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Overview {
    /// Concepts that can be reviewed (they have key points).
    pub concepts: usize,
    /// Of those: never reviewed, due now, and reviewed but not due yet.
    pub new: usize,
    pub due: usize,
    pub waiting: usize,
    /// Of those: held back by a prerequisite, and passed but now at risk
    /// (see `skill_tree::State`).
    pub locked: usize,
    pub at_risk: usize,
    /// All the reviews given, including ones of concepts deleted since.
    pub reviews: usize,
    /// How many reviews got each rating: Again, Hard, Good, Easy.
    pub ratings: [usize; 4],
    /// Reviews where "I don't know where to start" was pressed.
    pub gave_up: usize,
    /// Time from prompt to save, added up; each review counts at most
    /// [`MAX_REVIEW_MILLIS`]. Reviews imported from Anki carry the time
    /// Anki recorded for the card, which is a flip of one card, not an
    /// explanation, so it is not comparable with a review made in nella.
    pub time_spent: Millis,
    /// Local days with at least one review.
    pub active_days: usize,
    /// Days in a row with a review, up to today. Today may still be empty:
    /// the streak only breaks when a whole day goes by.
    pub streak: u32,
    pub longest_streak: u32,
    /// When the oldest and the newest review were saved.
    pub first_review: Option<Millis>,
    pub last_review: Option<Millis>,
}

/// The [`Overview`] of a map. `schedules` and `standings` are the map's
/// (see `Scheduler::for_map` and `skill_tree::standings`); `reviews` are all
/// of its reviews in any order.
pub fn overview(
    schedules: &[ConceptSchedule],
    standings: &HashMap<Uuid, Standing>,
    reviews: &[Review],
    now: Millis,
    utc_offset_minutes: i32,
) -> Overview {
    let mut out = Overview {
        concepts: schedules.len(),
        reviews: reviews.len(),
        ..Overview::default()
    };

    for schedule in schedules {
        match schedule.status(now) {
            Status::New => out.new += 1,
            Status::Due => out.due += 1,
            Status::Waiting => out.waiting += 1,
        }
        match standings.get(&schedule.node_id).map(|s| s.state) {
            Some(State::Locked) => out.locked += 1,
            Some(State::AtRisk) => out.at_risk += 1,
            _ => {}
        }
    }

    for review in reviews {
        out.ratings[usize::from(review.rating.number()) - 1] += 1;
        if review.gave_up {
            out.gave_up += 1;
        }
        out.time_spent += (review.finished - review.started).clamp(0, MAX_REVIEW_MILLIS);
        out.first_review = Some(
            out.first_review
                .map_or(review.finished, |t| t.min(review.finished)),
        );
        out.last_review = Some(
            out.last_review
                .map_or(review.finished, |t| t.max(review.finished)),
        );
    }

    let days = review_days(reviews, utc_offset_minutes);
    out.active_days = days.len();
    let (streak, longest) = streaks(&days, day_of(now, utc_offset_minutes));
    out.streak = streak;
    out.longest_streak = longest;
    out
}

/// How many reviews were saved on each local day, oldest day first. Days
/// without a review are left out. For a calendar heatmap.
pub fn daily_counts(reviews: &[Review], utc_offset_minutes: i32) -> Vec<(i64, u32)> {
    let mut counts: BTreeMap<i64, u32> = BTreeMap::new();
    for review in reviews {
        *counts
            .entry(day_of(review.finished, utc_offset_minutes))
            .or_default() += 1;
    }
    counts.into_iter().collect()
}

/// How many concepts come due, from now on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forecast {
    /// Already due (including overdue). New concepts are not counted: they
    /// have no due time.
    pub due_now: u32,
    /// Coming due on each local day from today: `per_day[0]` is the rest of
    /// today, `per_day[1]` tomorrow, and so on. Concepts due later than the
    /// last day are left out.
    pub per_day: Vec<u32>,
}

/// The [`Forecast`] for the next `days` local days (today counts as one).
pub fn forecast(
    schedules: &[ConceptSchedule],
    now: Millis,
    days: usize,
    utc_offset_minutes: i32,
) -> Forecast {
    let today = day_of(now, utc_offset_minutes);
    let mut out = Forecast {
        due_now: 0,
        per_day: vec![0; days],
    };
    for card in schedules.iter().filter_map(|s| s.card) {
        if card.due <= now {
            out.due_now += 1;
            continue;
        }
        // The card is due after `now`, so this is never negative.
        let index = day_of(card.due, utc_offset_minutes) - today;
        if let Some(slot) = usize::try_from(index)
            .ok()
            .and_then(|i| out.per_day.get_mut(i))
        {
            *slot += 1;
        }
    }
    out
}

/// The local days with a review, oldest first, each once.
fn review_days(reviews: &[Review], utc_offset_minutes: i32) -> Vec<i64> {
    let mut days: Vec<i64> = reviews
        .iter()
        .map(|r| day_of(r.finished, utc_offset_minutes))
        .collect();
    days.sort_unstable();
    days.dedup();
    days
}

/// The current and the longest run of consecutive days in `days` (sorted,
/// each once). The current run counts if it ends today or yesterday.
fn streaks(days: &[i64], today: i64) -> (u32, u32) {
    let mut longest = 0;
    let mut run = 0;
    let mut previous: Option<i64> = None;
    for &day in days {
        run = if previous == Some(day - 1) {
            run + 1
        } else {
            1
        };
        longest = longest.max(run);
        previous = Some(day);
    }
    // `run` is now the run that ends on the newest day.
    let current = match previous {
        Some(last) if today - last <= 1 => run,
        _ => 0,
    };
    (current, longest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MapGraph;
    use crate::review::Rating;
    use crate::schedule::Scheduler;
    use crate::skill_tree::standings;

    const DAY: Millis = 86_400_000;
    const HOUR: Millis = 3_600_000;
    const MINUTE: Millis = 60_000;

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

    /// A map of `n` unlinked concepts, each with one key point.
    fn map_with(n: usize) -> (MapGraph, Vec<Uuid>) {
        let mut graph = MapGraph::new("Test");
        let mut ids = Vec::new();
        for i in 0..n {
            let id = graph.add_node(format!("Concept {i}"), 0., i as f32 * 100.);
            graph.add_key_point(id, "A point").unwrap();
            ids.push(id);
        }
        (graph, ids)
    }

    #[test]
    fn a_day_is_counted_in_the_local_offset() {
        assert_eq!(day_of(0, 0), 0);
        assert_eq!(day_of(DAY - 1, 0), 0);
        // One hour east of UTC, the last hour of day 0 is already day 1.
        assert_eq!(day_of(DAY - 1, 60), 1);
        // West of UTC the start of day 1 is still day 0.
        assert_eq!(day_of(DAY, -60), 0);
        // Before 1970 rounds down, not towards zero.
        assert_eq!(day_of(-1, 0), -1);
    }

    #[test]
    fn reviews_are_counted_per_local_day() {
        let id = Uuid::now_v7();
        let reviews = [
            review(id, 3 * DAY + 23 * HOUR + 30 * MINUTE, Rating::Good),
            review(id, 4 * DAY + HOUR, Rating::Good),
            review(id, 4 * DAY + 2 * HOUR, Rating::Hard),
        ];
        assert_eq!(daily_counts(&reviews, 0), [(3, 1), (4, 2)]);
        // Two hours east, all three fall on day 4.
        assert_eq!(daily_counts(&reviews, 120), [(4, 3)]);
        assert!(daily_counts(&[], 0).is_empty());
    }

    #[test]
    fn a_streak_survives_today_but_not_a_missed_day() {
        let days = [1, 2, 3, 5, 6];
        assert_eq!(streaks(&days, 6), (2, 3));
        // Nothing yet today: yesterday's run still counts.
        assert_eq!(streaks(&days, 7), (2, 3));
        // A whole day without a review breaks it; the longest stays.
        assert_eq!(streaks(&days, 8), (0, 3));
        assert_eq!(streaks(&[10], 10), (1, 1));
        assert_eq!(streaks(&[], 10), (0, 0));
    }

    #[test]
    fn the_overview_counts_states_and_locks() {
        let (mut graph, ids) = map_with(2);
        let (a, b) = (ids[0], ids[1]);
        graph.add_requires(a, b).unwrap();
        // `a` failed, so it is due after a day and `b` is locked behind it.
        let reviews = [review(a, 0, Rating::Again)];
        let schedules = Scheduler::new().for_map(&graph, &reviews).unwrap();
        let standings = standings(&graph, &reviews);

        let overview = overview(&schedules, &standings, &reviews, 10 * DAY, 0);
        assert_eq!(overview.concepts, 2);
        assert_eq!((overview.new, overview.due, overview.waiting), (1, 1, 0));
        assert_eq!((overview.locked, overview.at_risk), (1, 0));
        assert_eq!(overview.reviews, 1);
        assert_eq!(overview.ratings, [1, 0, 0, 0]);
    }

    #[test]
    fn a_passed_concept_behind_a_failed_prerequisite_is_at_risk() {
        let (mut graph, ids) = map_with(2);
        let (a, b) = (ids[0], ids[1]);
        graph.add_requires(a, b).unwrap();
        let reviews = [
            review(a, 0, Rating::Good),
            review(b, DAY, Rating::Good),
            review(a, 3 * DAY, Rating::Again),
        ];
        let schedules = Scheduler::new().for_map(&graph, &reviews).unwrap();
        let standings = standings(&graph, &reviews);

        let overview = overview(&schedules, &standings, &reviews, 4 * DAY, 0);
        assert_eq!((overview.locked, overview.at_risk), (0, 1));
        assert_eq!(overview.ratings, [1, 0, 2, 0]);
        assert_eq!(overview.first_review, Some(0));
        assert_eq!(overview.last_review, Some(3 * DAY));
        // Reviews on days 0, 1 and 3, and now is day 4: the run is days 3
        // to 3 (yesterday counts), the longest is days 0 and 1.
        assert_eq!(overview.active_days, 3);
        assert_eq!((overview.streak, overview.longest_streak), (1, 2));
    }

    #[test]
    fn time_spent_counts_each_review_up_to_the_cap() {
        let id = Uuid::now_v7();
        let reviews = [
            Review {
                started: 10 * MINUTE,
                finished: 20 * MINUTE,
                ..review(id, 0, Rating::Good)
            },
            // Left open overnight: counts as the cap.
            Review {
                started: DAY,
                finished: DAY + 9 * HOUR,
                gave_up: true,
                ..review(id, 0, Rating::Again)
            },
            // A clock that went backwards counts as nothing.
            Review {
                started: 2 * DAY + MINUTE,
                finished: 2 * DAY,
                ..review(id, 0, Rating::Good)
            },
        ];
        let overview = overview(&[], &HashMap::new(), &reviews, 3 * DAY, 0);
        assert_eq!(overview.time_spent, 10 * MINUTE + MAX_REVIEW_MILLIS);
        assert_eq!(overview.gave_up, 1);
        assert_eq!(overview.ratings, [1, 0, 2, 0]);
    }

    #[test]
    fn an_empty_map_has_an_empty_overview() {
        let overview = overview(&[], &HashMap::new(), &[], DAY, 0);
        assert_eq!(overview, Overview::default());
    }

    #[test]
    fn the_forecast_sorts_cards_into_today_tomorrow_and_overdue() {
        let (graph, ids) = map_with(6);
        let now = 10 * DAY + 6 * HOUR;
        // A failed review is due exactly a day after it was saved.
        let reviews = [
            // Due at day 9: overdue.
            review(ids[0], 8 * DAY, Rating::Again),
            // Due at 10 days 12 hours: later today.
            review(ids[1], 9 * DAY + 12 * HOUR, Rating::Again),
            // Due on day 11, twice: tomorrow.
            review(ids[2], now, Rating::Again),
            review(ids[3], 10 * DAY, Rating::Again),
            // About five days out: past a two-day horizon.
            review(ids[4], 10 * DAY, Rating::Good),
            // ids[5] is new: not counted.
        ];
        let schedules = Scheduler::new().for_map(&graph, &reviews).unwrap();

        let forecast = forecast(&schedules, now, 2, 0);
        assert_eq!(forecast.due_now, 1);
        assert_eq!(forecast.per_day, [1, 2]);

        // A longer horizon picks up the Good one.
        let longer = super::forecast(&schedules, now, 10, 0);
        assert_eq!(longer.per_day.iter().sum::<u32>(), 4);
        assert_eq!(longer.per_day.len(), 10);
    }
}
