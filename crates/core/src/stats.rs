//! Statistics: counts, streaks and a forecast, for the Stats dialog.
//!
//! Like scheduling, nothing here is stored. Every function works out its
//! answer from the saved reviews, the schedule and the skill tree each time
//! it is called, so there is no second copy that could drift.
//!
//! Days are *local* days. The core has no clock or time-zone code, so each
//! function that groups by day takes the offset from UTC in minutes (east is
//! positive) and the front end supplies it.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use uuid::Uuid;

use crate::model::{MapGraph, Millis};
use crate::review::{Mark, Rating, Review, suggest_rating};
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
    /// Reviews that look replayed from another app (see [`is_replayed`]).
    pub replayed: usize,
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
        if is_replayed(review) {
            out.replayed += 1;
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

/// The weekday of a day number from [`day_of`]: 0 for Monday up to 6 for
/// Sunday. Day 0, 1970-01-01, was a Thursday.
pub fn weekday(day: i64) -> usize {
    (day + 3).rem_euclid(7) as usize
}

/// The calendar date `(year, month, day)` of a day number from [`day_of`].
/// The month is 1 to 12. Proleptic Gregorian, like the rest of the world's
/// software; no time-zone or date library is needed for this.
pub fn civil_date(day: i64) -> (i64, u32, u32) {
    // Howard Hinnant's "civil from days", with days counted from 0000-03-01.
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let date = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = (if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    }) as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, date)
}

/// A calendar of review counts, one column per week, for a heatmap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    /// The day number of the Monday that starts the first column.
    pub first_day: i64,
    /// Oldest week first, the last one containing today. Each column is
    /// Monday to Sunday: the number of reviews that day, or `None` for a day
    /// after today.
    pub weeks: Vec<[Option<u32>; 7]>,
}

impl Calendar {
    /// The day number of the cell in column `week`, row `weekday`.
    pub fn day_at(&self, week: usize, weekday: usize) -> i64 {
        self.first_day + 7 * week as i64 + weekday as i64
    }

    /// The day with the most reviews and its count; the earliest if several
    /// tie. `None` if no day has a review.
    pub fn busiest(&self) -> Option<(i64, u32)> {
        let mut best: Option<(i64, u32)> = None;
        for (week, column) in self.weeks.iter().enumerate() {
            for (weekday, count) in column.iter().enumerate() {
                let count = count.unwrap_or(0);
                if count > best.map_or(0, |(_, most)| most) {
                    best = Some((self.day_at(week, weekday), count));
                }
            }
        }
        best
    }
}

/// The [`Calendar`] of the last `weeks` weeks, up to and including the week
/// of `today` (a day number from [`day_of`]), from [`daily_counts`]. Counts
/// outside those weeks are left out.
pub fn calendar(daily: &[(i64, u32)], today: i64, weeks: usize) -> Calendar {
    let counts: HashMap<i64, u32> = daily.iter().copied().collect();
    let this_monday = today - weekday(today) as i64;
    let first_day = this_monday - 7 * weeks.saturating_sub(1) as i64;
    let mut out = Calendar {
        first_day,
        weeks: Vec::with_capacity(weeks),
    };
    for week in 0..weeks {
        let mut column = [None; 7];
        for (row, cell) in column.iter_mut().enumerate() {
            let day = out.day_at(week, row);
            if day <= today {
                *cell = Some(counts.get(&day).copied().unwrap_or(0));
            }
        }
        out.weeks.push(column);
    }
    out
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

/// Whether a review looks replayed from another app rather than made in
/// nella: nothing was typed, and it wasn't a give-up. The Anki converter
/// writes reviews like this, with a mark on every key point made up from the
/// rating, so their marks say nothing about single key points.
///
/// This is a guess from the record itself: there is no "source" field. A
/// review made in nella with the reference shown before anything was typed
/// looks the same, and counts as replayed.
pub fn is_replayed(review: &Review) -> bool {
    !review.gave_up && review.answer.trim().is_empty()
}

/// A review where you really tried: something was typed and it wasn't a
/// give-up (which fills every mark and the rating for you). Only these say
/// anything about your own marks and ratings.
fn is_attempt(review: &Review) -> bool {
    !review.gave_up && !review.answer.trim().is_empty()
}

/// How one key point has fared across the reviews made in nella.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeakPoint {
    pub node_id: Uuid,
    pub key_point_id: Uuid,
    /// The key point's wording now.
    pub text: String,
    /// How many reviews marked it, and with what.
    pub attempts: u32,
    pub covered: u32,
    pub partial: u32,
    pub missed: u32,
    pub wrong: u32,
    /// When the newest review that marked it was saved.
    pub last: Millis,
}

impl WeakPoint {
    /// How far short of ✓ the point falls, from 0 (always covered) to 1
    /// (always missed or wrong). A ~ counts half. 0 for no attempts.
    pub fn shortfall(&self) -> f32 {
        if self.attempts == 0 {
            return 0.;
        }
        ((self.missed + self.wrong) as f32 + 0.5 * self.partial as f32) / self.attempts as f32
    }
}

/// The key points of `graph` that are not always ✓, most short of it first
/// (ties: more attempts first). Only reviews made in nella count (see
/// [`is_replayed`]), and only points marked at least `min_attempts` times
/// (at least once). Marks on key points that are gone from the map are
/// ignored.
pub fn weak_points(graph: &MapGraph, reviews: &[Review], min_attempts: u32) -> Vec<WeakPoint> {
    let mut points: HashMap<Uuid, WeakPoint> = HashMap::new();
    for node in graph.nodes() {
        for key_point in &node.key_points {
            points.insert(
                key_point.id,
                WeakPoint {
                    node_id: node.id,
                    key_point_id: key_point.id,
                    text: key_point.text.clone(),
                    attempts: 0,
                    covered: 0,
                    partial: 0,
                    missed: 0,
                    wrong: 0,
                    last: 0,
                },
            );
        }
    }

    for review in reviews.iter().filter(|r| is_attempt(r)) {
        for mark in &review.marks {
            let Some(point) = points.get_mut(&mark.key_point_id) else {
                continue;
            };
            point.attempts += 1;
            match mark.mark {
                Mark::Covered => point.covered += 1,
                Mark::Partial => point.partial += 1,
                Mark::Missed => point.missed += 1,
                Mark::Wrong => point.wrong += 1,
            }
            point.last = point.last.max(review.finished);
        }
    }

    let mut weak: Vec<WeakPoint> = points
        .into_values()
        .filter(|p| p.attempts >= min_attempts.max(1) && p.shortfall() > 0.)
        .collect();
    weak.sort_by(|a, b| {
        b.shortfall()
            .total_cmp(&a.shortfall())
            .then(b.attempts.cmp(&a.attempts))
            .then(a.key_point_id.cmp(&b.key_point_id))
    });
    weak
}

/// One concept that was said to be mixed up with another, and how often.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confusion {
    /// The concept being reviewed when the ⚠ was given.
    pub node_id: Uuid,
    /// The concept it was mixed up with. Either may be gone from the map.
    pub other_id: Uuid,
    pub count: u32,
    /// When the newest such review was saved.
    pub last: Millis,
}

/// The pairs named on ⚠ marks, most often first (ties: newest first). A pair
/// has a direction: A mixed up with B is not B mixed up with A. ⚠ marks that
/// didn't name a concept are not here; they show as `wrong` in
/// [`weak_points`].
pub fn confusions(reviews: &[Review]) -> Vec<Confusion> {
    let mut pairs: HashMap<(Uuid, Uuid), Confusion> = HashMap::new();
    for review in reviews {
        for mark in &review.marks {
            let (Mark::Wrong, Some(other_id)) = (mark.mark, mark.mixed_up_with) else {
                continue;
            };
            let pair = pairs
                .entry((review.node_id, other_id))
                .or_insert(Confusion {
                    node_id: review.node_id,
                    other_id,
                    count: 0,
                    last: 0,
                });
            pair.count += 1;
            pair.last = pair.last.max(review.finished);
        }
    }

    let mut all: Vec<Confusion> = pairs.into_values().collect();
    all.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then(b.last.cmp(&a.last))
            .then(a.node_id.cmp(&b.node_id))
            .then(a.other_id.cmp(&b.other_id))
    });
    all
}

/// How often the rating you gave differs from the one the marks suggest
/// (`review::suggest_rating`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Overrides {
    /// Same rating as suggested.
    pub agreed: u32,
    /// A better rating than suggested (Easy is never suggested, so every
    /// Easy lands here).
    pub easier: u32,
    /// A worse rating than suggested.
    pub harder: u32,
}

impl Overrides {
    pub fn total(&self) -> u32 {
        self.agreed + self.easier + self.harder
    }
}

/// The [`Overrides`] of the reviews you really made: not give-ups (the
/// rating is filled in for you) and not replayed ones (their marks are made
/// up from the rating, so they always agree, apart from Easy).
pub fn rating_overrides(reviews: &[Review]) -> Overrides {
    let mut out = Overrides::default();
    for review in reviews.iter().filter(|r| is_attempt(r)) {
        let marks: Vec<Mark> = review.marks.iter().map(|m| m.mark).collect();
        let Some(suggested) = suggest_rating(&marks) else {
            continue;
        };
        match review.rating.number().cmp(&suggested.number()) {
            Ordering::Equal => out.agreed += 1,
            Ordering::Greater => out.easier += 1,
            Ordering::Less => out.harder += 1,
        }
    }
    out
}

/// The gaps between two reviews of a concept that [`true_retention`] groups
/// together: the first and the last whole day of each group, the last one
/// open-ended.
const RETENTION_GAPS: [(u32, Option<u32>); 8] = [
    (0, Some(0)),
    (1, Some(1)),
    (2, Some(3)),
    (4, Some(7)),
    (8, Some(14)),
    (15, Some(30)),
    (31, Some(90)),
    (91, None),
];

/// How many reviews that came after a gap of about the same length were
/// passed, i.e. how often the concept was still remembered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionBucket {
    /// The shortest gap in this group, in whole days.
    pub from_days: u32,
    /// The longest gap in this group, in whole days; `None` for no limit.
    pub to_days: Option<u32>,
    /// Reviews that came after such a gap.
    pub reviews: u32,
    /// Of those, rated Hard, Good or Easy (anything but Again).
    pub passed: u32,
}

impl RetentionBucket {
    /// The share passed, 0 to 1; 0 if there are no reviews.
    pub fn rate(&self) -> f32 {
        if self.reviews == 0 {
            0.
        } else {
            self.passed as f32 / self.reviews as f32
        }
    }
}

/// How often a concept was still remembered when it was reviewed again,
/// by the length of the gap since its previous review ("true retention").
///
/// Every review except a concept's first counts once, in the group of its
/// gap (whole days, rounded down); it is *passed* unless it was rated Again.
/// Only the rating and the time are read, never the marks, so imported
/// (replayed) reviews and give-ups count like any other. Groups with no
/// review are left out, shortest gap first. The expected rate is the
/// desired retention, but only for a review made when the schedule asked for
/// it: one made early or late has a different chance.
pub fn true_retention(reviews: &[Review]) -> Vec<RetentionBucket> {
    let mut by_concept: HashMap<Uuid, Vec<&Review>> = HashMap::new();
    for review in reviews {
        by_concept.entry(review.node_id).or_default().push(review);
    }

    let mut buckets: Vec<RetentionBucket> = RETENTION_GAPS
        .iter()
        .map(|&(from_days, to_days)| RetentionBucket {
            from_days,
            to_days,
            reviews: 0,
            passed: 0,
        })
        .collect();
    for own in by_concept.values_mut() {
        own.sort_by_key(|r| (r.finished, r.id));
        for pair in own.windows(2) {
            let gap = ((pair[1].finished - pair[0].finished).max(0) / DAY_MILLIS) as u32;
            if let Some(bucket) = buckets
                .iter_mut()
                .find(|b| gap >= b.from_days && b.to_days.is_none_or(|to| gap <= to))
            {
                bucket.reviews += 1;
                if pair[1].rating != Rating::Again {
                    bucket.passed += 1;
                }
            }
        }
    }
    buckets.retain(|b| b.reviews > 0);
    buckets
}

/// How much of the map rests on one concept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependents {
    pub node_id: Uuid,
    /// Concepts that list this one as a direct prerequisite.
    pub direct: u32,
    /// Concepts that need this one, directly or through others (`direct`
    /// included, each counted once).
    pub all: u32,
}

/// The concepts other concepts need, the one with the most dependents first
/// (ties: more direct ones first, then map order). Concepts nothing needs are
/// left out. Purely about the links: reviews don't matter, and a concept
/// without key points counts like any other.
pub fn dependents(graph: &MapGraph) -> Vec<Dependents> {
    let mut next: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for edge in graph.requires_edges() {
        next.entry(edge.from_node).or_default().push(edge.to_node);
    }

    let mut all: Vec<Dependents> = graph
        .nodes()
        .iter()
        .filter_map(|node| {
            let direct = next.get(&node.id)?;
            // Walk the links forward; a concept reached by two routes counts
            // once.
            let mut seen: HashSet<Uuid> = HashSet::new();
            let mut stack: Vec<Uuid> = direct.clone();
            while let Some(id) = stack.pop() {
                if seen.insert(id) {
                    stack.extend(next.get(&id).into_iter().flatten().copied());
                }
            }
            Some(Dependents {
                node_id: node.id,
                direct: direct.len() as u32,
                all: seen.len() as u32,
            })
        })
        .collect();
    // A stable sort keeps map order among equals.
    all.sort_by(|a, b| b.all.cmp(&a.all).then(b.direct.cmp(&a.direct)));
    all
}

/// A prerequisite that holds other concepts back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    pub node_id: Uuid,
    /// Concepts it keeps locked (not passed themselves).
    pub locked: u32,
    /// Concepts it puts at risk (passed, but this one is not now).
    pub at_risk: u32,
}

/// The prerequisites that hold the most concepts back, from `standings` (see
/// `skill_tree::standings`): most locked first (ties: more at risk, then map
/// order). Only direct prerequisites count, as in the skill tree itself, so a
/// concept three steps down is counted for the prerequisite next to it, not
/// for the one at the root. Concepts that hold nothing back are left out.
pub fn blockers(graph: &MapGraph, standings: &HashMap<Uuid, Standing>) -> Vec<Blocker> {
    let mut counts: HashMap<Uuid, (u32, u32)> = HashMap::new();
    for standing in standings.values() {
        for &prerequisite in &standing.blocked_by {
            let count = counts.entry(prerequisite).or_default();
            match standing.state {
                State::Locked => count.0 += 1,
                State::AtRisk => count.1 += 1,
                State::Open => {}
            }
        }
    }

    let mut all: Vec<Blocker> = graph
        .nodes()
        .iter()
        .filter_map(|node| {
            let &(locked, at_risk) = counts.get(&node.id)?;
            Some(Blocker {
                node_id: node.id,
                locked,
                at_risk,
            })
        })
        .collect();
    all.sort_by(|a, b| b.locked.cmp(&a.locked).then(b.at_risk.cmp(&a.at_risk)));
    all
}

/// The longest run of concepts that each need the one before, from the one to
/// learn first to the one to learn last. If several are equally long, the one
/// that ends at the earliest concept in map order. Empty when the map has no
/// requires-link. Purely about the links.
pub fn longest_chain(graph: &MapGraph) -> Vec<Uuid> {
    let mut next: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut waiting: HashMap<Uuid, usize> = HashMap::new();
    for edge in graph.requires_edges() {
        next.entry(edge.from_node).or_default().push(edge.to_node);
        *waiting.entry(edge.to_node).or_default() += 1;
    }

    // For each concept: the length of the longest chain ending in it, and the
    // concept before it on that chain. Worked out from the roots on, each
    // concept once all its prerequisites are done (links never form a cycle).
    let mut best: HashMap<Uuid, (u32, Option<Uuid>)> = HashMap::new();
    let mut queue: VecDeque<Uuid> = graph
        .nodes()
        .iter()
        .map(|n| n.id)
        .filter(|id| !waiting.contains_key(id))
        .collect();
    for &id in &queue {
        best.insert(id, (1, None));
    }
    while let Some(id) = queue.pop_front() {
        let length = best[&id].0;
        for &to in next.get(&id).into_iter().flatten() {
            let entry = best.entry(to).or_insert((0, None));
            if length + 1 > entry.0 {
                *entry = (length + 1, Some(id));
            }
            let left = waiting
                .get_mut(&to)
                .expect("a concept with a prerequisite is waiting for it");
            *left -= 1;
            if *left == 0 {
                queue.push_back(to);
            }
        }
    }

    let mut end: Option<(Uuid, u32)> = None;
    for node in graph.nodes() {
        if let Some(&(length, _)) = best.get(&node.id)
            && end.is_none_or(|(_, longest)| length > longest)
        {
            end = Some((node.id, length));
        }
    }
    let Some((mut id, length)) = end else {
        return Vec::new();
    };
    if length < 2 {
        return Vec::new();
    }
    let mut chain = vec![id];
    while let Some(&(_, Some(before))) = best.get(&id) {
        chain.push(before);
        id = before;
    }
    chain.reverse();
    chain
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
    use crate::review::ReviewMark;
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
    fn day_numbers_turn_into_weekdays_and_dates() {
        // 1970-01-01 was a Thursday, 2000-01-01 a Saturday, 2026-12-11 a
        // Friday; 0 is Monday and 6 Sunday.
        assert_eq!((weekday(0), weekday(10_957), weekday(20_798)), (3, 5, 4));
        assert_eq!(weekday(-1), 2);

        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(-1), (1969, 12, 31));
        assert_eq!(civil_date(10_957), (2000, 1, 1));
        assert_eq!(civil_date(19_782), (2024, 2, 29));
        assert_eq!(civil_date(19_783), (2024, 3, 1));
        assert_eq!(civil_date(20_798), (2026, 12, 11));
    }

    #[test]
    fn a_calendar_has_a_column_per_week_and_no_future_days() {
        // 20798 is a Friday, so the last column's Saturday and Sunday are
        // still to come, and its Monday is 20794.
        let daily = [(20_798, 3), (20_790, 1), (20_000, 9)];
        let calendar = calendar(&daily, 20_798, 2);

        assert_eq!(calendar.first_day, 20_787);
        assert_eq!(calendar.weeks.len(), 2);
        assert_eq!(calendar.day_at(1, 4), 20_798);
        // The first week is all past: Thursday 20790 had one review.
        assert_eq!(
            calendar.weeks[0],
            [
                Some(0),
                Some(0),
                Some(0),
                Some(1),
                Some(0),
                Some(0),
                Some(0)
            ]
        );
        assert_eq!(
            calendar.weeks[1],
            [Some(0), Some(0), Some(0), Some(0), Some(3), None, None]
        );
        // The count from long before the window is ignored.
        assert_eq!(calendar.busiest(), Some((20_798, 3)));
    }

    #[test]
    fn a_calendar_without_reviews_has_no_busiest_day() {
        let empty = calendar(&[], 20_798, 3);
        assert_eq!(empty.weeks.len(), 3);
        assert_eq!(empty.busiest(), None);
        assert!(calendar(&[], 20_798, 0).weeks.is_empty());
    }

    #[test]
    fn the_busiest_day_is_the_earliest_of_a_tie() {
        let calendar = calendar(&[(20_790, 4), (20_798, 4)], 20_798, 2);
        assert_eq!(calendar.busiest(), Some((20_790, 4)));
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
        // No answer was typed in the other two.
        assert_eq!(overview.replayed, 2);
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

    fn mark(key_point_id: Uuid, mark: Mark) -> ReviewMark {
        ReviewMark {
            key_point_id,
            text: "A point".into(),
            mark,
            note: None,
            mixed_up_with: None,
        }
    }

    /// A review where something was typed.
    fn attempt(node_id: Uuid, finished: Millis, rating: Rating, marks: Vec<ReviewMark>) -> Review {
        Review {
            answer: "my explanation".into(),
            marks,
            ..review(node_id, finished, rating)
        }
    }

    #[test]
    fn a_review_with_nothing_typed_looks_replayed_unless_it_gave_up() {
        let id = Uuid::now_v7();
        let typed = attempt(id, 0, Rating::Good, Vec::new());
        let blank = review(id, 0, Rating::Good);
        let gave_up = Review {
            gave_up: true,
            ..review(id, 0, Rating::Again)
        };
        let spaces = Review {
            answer: "  \n".into(),
            ..review(id, 0, Rating::Good)
        };
        assert!(!is_replayed(&typed));
        assert!(is_replayed(&blank));
        assert!(is_replayed(&spaces));
        assert!(!is_replayed(&gave_up));
    }

    #[test]
    fn weak_points_rank_by_how_far_short_they_fall() {
        let mut graph = MapGraph::new("Test");
        let node = graph.add_node("Vectors", 0., 0.);
        let first = graph.add_key_point(node, "Magnitude").unwrap();
        let second = graph.add_key_point(node, "Direction").unwrap();
        let solid = graph.add_key_point(node, "Notation").unwrap();
        let gone = Uuid::now_v7();

        let marks = |a, b| {
            vec![
                mark(first, a),
                mark(second, b),
                mark(solid, Mark::Covered),
                mark(gone, Mark::Missed),
            ]
        };
        let reviews = [
            attempt(node, DAY, Rating::Again, marks(Mark::Covered, Mark::Missed)),
            attempt(
                node,
                2 * DAY,
                Rating::Again,
                marks(Mark::Partial, Mark::Wrong),
            ),
            attempt(
                node,
                3 * DAY,
                Rating::Good,
                marks(Mark::Covered, Mark::Covered),
            ),
            // Replayed: its made-up marks must not count.
            Review {
                answer: String::new(),
                marks: marks(Mark::Missed, Mark::Missed),
                ..review(node, 4 * DAY, Rating::Again)
            },
        ];

        let weak = weak_points(&graph, &reviews, 1);
        // `solid` is always covered and `gone` is not in the map.
        assert_eq!(weak.len(), 2);
        assert_eq!(weak[0].key_point_id, second);
        assert_eq!(weak[0].text, "Direction");
        assert_eq!(weak[0].node_id, node);
        assert_eq!(
            (
                weak[0].attempts,
                weak[0].missed,
                weak[0].wrong,
                weak[0].covered
            ),
            (3, 1, 1, 1)
        );
        assert!((weak[0].shortfall() - 2. / 3.).abs() < 1e-6);
        assert_eq!(weak[0].last, 3 * DAY);
        assert_eq!(weak[1].key_point_id, first);
        assert!((weak[1].shortfall() - 1. / 6.).abs() < 1e-6);

        // Needing more attempts than there were leaves nothing.
        assert!(weak_points(&graph, &reviews, 4).is_empty());
    }

    #[test]
    fn confusions_count_named_pairs_in_one_direction() {
        let (a, b, c) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let wrong = |other: Option<Uuid>| ReviewMark {
            mixed_up_with: other,
            ..mark(Uuid::now_v7(), Mark::Wrong)
        };
        let reviews = [
            attempt(a, DAY, Rating::Again, vec![wrong(Some(b))]),
            attempt(a, 2 * DAY, Rating::Again, vec![wrong(Some(b)), wrong(None)]),
            attempt(a, 3 * DAY, Rating::Again, vec![wrong(Some(c))]),
            attempt(b, 4 * DAY, Rating::Again, vec![wrong(Some(a))]),
            // Not a ⚠: no pair.
            attempt(
                c,
                5 * DAY,
                Rating::Hard,
                vec![mark(Uuid::now_v7(), Mark::Partial)],
            ),
        ];

        let pairs = confusions(&reviews);
        assert_eq!(pairs.len(), 3);
        assert_eq!(
            (pairs[0].node_id, pairs[0].other_id, pairs[0].count),
            (a, b, 2)
        );
        assert_eq!(pairs[0].last, 2 * DAY);
        // One each: the newest first.
        assert_eq!((pairs[1].node_id, pairs[1].other_id), (b, a));
        assert_eq!((pairs[2].node_id, pairs[2].other_id), (a, c));
        assert!(confusions(&[]).is_empty());
    }

    #[test]
    fn overrides_compare_the_rating_with_the_one_the_marks_suggest() {
        let id = Uuid::now_v7();
        let p = Uuid::now_v7();
        let with = |rating, m| attempt(id, 0, rating, vec![mark(p, m)]);
        let reviews = [
            // Agreed: ✗ and Again; ~ and Hard.
            with(Rating::Again, Mark::Missed),
            with(Rating::Hard, Mark::Partial),
            // Easier: ✓ but Easy; ✗ but Hard.
            with(Rating::Easy, Mark::Covered),
            with(Rating::Hard, Mark::Wrong),
            // Harder: ✓ but Hard.
            with(Rating::Hard, Mark::Covered),
            // Left out: no marks, a give-up, and a replayed review.
            attempt(id, 0, Rating::Good, Vec::new()),
            Review {
                gave_up: true,
                marks: vec![mark(p, Mark::Missed)],
                ..review(id, 0, Rating::Again)
            },
            Review {
                marks: vec![mark(p, Mark::Covered)],
                ..review(id, 0, Rating::Easy)
            },
        ];

        let overrides = rating_overrides(&reviews);
        assert_eq!(
            overrides,
            Overrides {
                agreed: 2,
                easier: 2,
                harder: 1
            }
        );
        assert_eq!(overrides.total(), 5);
        assert_eq!(rating_overrides(&[]), Overrides::default());
    }

    #[test]
    fn dependents_count_everything_downstream_once() {
        let (mut graph, ids) = map_with(5);
        let [a, b, c, d, _e] = [ids[0], ids[1], ids[2], ids[3], ids[4]];
        // A diamond: d is reached from a by two routes. e is not linked.
        graph.add_requires(a, b).unwrap();
        graph.add_requires(a, c).unwrap();
        graph.add_requires(b, d).unwrap();
        graph.add_requires(c, d).unwrap();

        let found = dependents(&graph);
        let seen: Vec<(Uuid, u32, u32)> =
            found.iter().map(|x| (x.node_id, x.direct, x.all)).collect();
        // d and e have no dependents; b and c tie, so map order decides.
        assert_eq!(seen, [(a, 2, 3), (b, 1, 1), (c, 1, 1)]);
    }

    #[test]
    fn dependents_rank_by_how_many_rest_on_a_concept() {
        let (mut graph, ids) = map_with(5);
        // `a` has two direct dependents; `c` has one, but a chain behind it.
        graph.add_requires(ids[0], ids[1]).unwrap();
        graph.add_requires(ids[0], ids[4]).unwrap();
        graph.add_requires(ids[2], ids[3]).unwrap();
        graph.add_requires(ids[3], ids[1]).unwrap();

        let order: Vec<(Uuid, u32)> = dependents(&graph)
            .iter()
            .map(|x| (x.node_id, x.all))
            .collect();
        // a and c both have two dependents downstream, a has more direct
        // ones; d has one.
        assert_eq!(order, [(ids[0], 2), (ids[2], 2), (ids[3], 1)]);
    }

    #[test]
    fn a_map_without_links_has_no_dependents_and_no_chain() {
        let (graph, _) = map_with(3);
        assert!(dependents(&graph).is_empty());
        assert!(longest_chain(&graph).is_empty());
        let empty = MapGraph::new("Empty");
        assert!(dependents(&empty).is_empty());
        assert!(longest_chain(&empty).is_empty());
    }

    #[test]
    fn blockers_count_the_locked_and_at_risk_concepts_they_hold_back() {
        let (mut graph, ids) = map_with(6);
        let [a, b, c, d, e, f] = [ids[0], ids[1], ids[2], ids[3], ids[4], ids[5]];
        graph.add_requires(a, b).unwrap();
        graph.add_requires(a, c).unwrap();
        graph.add_requires(a, d).unwrap();
        graph.add_requires(e, f).unwrap();
        // c was passed before a was failed: at risk. b and d were never
        // reviewed: locked. e was never reviewed, so it locks f.
        let reviews = [review(c, 0, Rating::Good), review(a, DAY, Rating::Again)];
        let standings = standings(&graph, &reviews);

        let found = blockers(&graph, &standings);
        let seen: Vec<(Uuid, u32, u32)> = found
            .iter()
            .map(|x| (x.node_id, x.locked, x.at_risk))
            .collect();
        assert_eq!(seen, [(a, 2, 1), (e, 1, 0)]);
    }

    #[test]
    fn nothing_blocks_when_everything_is_passed() {
        let (mut graph, ids) = map_with(2);
        graph.add_requires(ids[0], ids[1]).unwrap();
        let reviews = [review(ids[0], 0, Rating::Good)];
        let standings = standings(&graph, &reviews);
        assert!(blockers(&graph, &standings).is_empty());
    }

    #[test]
    fn the_longest_chain_runs_from_the_first_concept_to_the_last() {
        let (mut graph, ids) = map_with(5);
        let [a, b, c, d, e] = [ids[0], ids[1], ids[2], ids[3], ids[4]];
        // a, b, c, d is the longest; a to d directly and e to d are shorter.
        graph.add_requires(a, b).unwrap();
        graph.add_requires(b, c).unwrap();
        graph.add_requires(c, d).unwrap();
        graph.add_requires(a, d).unwrap();
        graph.add_requires(e, d).unwrap();

        assert_eq!(longest_chain(&graph), [a, b, c, d]);
    }

    #[test]
    fn of_two_equal_chains_the_earlier_one_in_the_map_wins() {
        let (mut graph, ids) = map_with(4);
        graph.add_requires(ids[2], ids[3]).unwrap();
        graph.add_requires(ids[0], ids[1]).unwrap();
        assert_eq!(longest_chain(&graph), [ids[0], ids[1]]);
    }

    /// The groups as `(from, to, reviews, passed)`.
    fn gaps(buckets: &[RetentionBucket]) -> Vec<(u32, Option<u32>, u32, u32)> {
        buckets
            .iter()
            .map(|b| (b.from_days, b.to_days, b.reviews, b.passed))
            .collect()
    }

    #[test]
    fn retention_counts_each_review_after_the_first_by_its_gap() {
        let id = Uuid::now_v7();
        let reviews = [
            review(id, 0, Rating::Good),
            review(id, DAY, Rating::Good),
            review(id, 4 * DAY, Rating::Again),
            review(id, 14 * DAY, Rating::Hard),
        ];
        assert_eq!(
            gaps(&true_retention(&reviews)),
            [(1, Some(1), 1, 1), (2, Some(3), 1, 0), (8, Some(14), 1, 1)]
        );
    }

    #[test]
    fn a_first_review_has_no_gap_and_is_not_counted() {
        let id = Uuid::now_v7();
        assert!(true_retention(&[]).is_empty());
        assert!(true_retention(&[review(id, 0, Rating::Again)]).is_empty());
    }

    #[test]
    fn retention_keeps_concepts_apart_and_ignores_the_input_order() {
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        // Concept a is reviewed on days 0 and 2, b on days 1 and 5; neither
        // gap may be taken between a review of a and one of b.
        let reviews = [
            review(b, 5 * DAY, Rating::Good),
            review(a, 2 * DAY, Rating::Again),
            review(b, DAY, Rating::Good),
            review(a, 0, Rating::Good),
        ];
        assert_eq!(
            gaps(&true_retention(&reviews)),
            [(2, Some(3), 1, 0), (4, Some(7), 1, 1)]
        );
    }

    #[test]
    fn a_gap_is_rounded_down_to_whole_days() {
        let id = Uuid::now_v7();
        let reviews = [
            review(id, 0, Rating::Good),
            // 23 hours is still the first group; 3 days 23 hours is 3 days.
            review(id, 23 * HOUR, Rating::Good),
            review(id, 23 * HOUR + 3 * DAY + 23 * HOUR, Rating::Good),
        ];
        assert_eq!(
            gaps(&true_retention(&reviews)),
            [(0, Some(0), 1, 1), (2, Some(3), 1, 1)]
        );
    }

    #[test]
    fn the_longest_gaps_share_one_open_group() {
        let id = Uuid::now_v7();
        let reviews = [
            review(id, 0, Rating::Good),
            review(id, 91 * DAY, Rating::Again),
            review(id, 500 * DAY, Rating::Easy),
        ];
        let buckets = true_retention(&reviews);
        assert_eq!(gaps(&buckets), [(91, None, 2, 1)]);
        assert_eq!(buckets[0].rate(), 0.5);
    }

    #[test]
    fn retention_reads_the_rating_only() {
        let id = Uuid::now_v7();
        let mut gave_up = review(id, DAY, Rating::Again);
        gave_up.gave_up = true;
        // A give-up is rated Again, so it counts as not remembered.
        let reviews = [review(id, 0, Rating::Good), gave_up];
        assert_eq!(gaps(&true_retention(&reviews)), [(1, Some(1), 1, 0)]);
        let empty = RetentionBucket {
            from_days: 0,
            to_days: Some(0),
            reviews: 0,
            passed: 0,
        };
        assert_eq!(empty.rate(), 0.);
    }
}
