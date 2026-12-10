//! The skill tree: which concepts are open, locked or at risk.
//!
//! Nothing here is stored. Like scheduling, a concept's standing is worked
//! out from the map's requires-links and the saved reviews each time, so the
//! reviews stay the only source of truth and undo, delete and import need no
//! extra care. Decision log 2026-12-10.
//!
//! A concept is *passed* if its newest review was not rated Again. A concept
//! that can't be reviewed (no key points) is never a roadblock: it is left
//! out when looking at someone's prerequisites.
//!
//! Failure propagation ([`pulled_in`]) is derived the same way: a failed
//! review pulls its weakest prerequisite back into the due list until that
//! prerequisite has been reviewed again.

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use crate::model::{EdgeKind, MapGraph};
use crate::review::{Mark, Rating, Review};
use crate::schedule::{ScheduleError, Scheduler};

/// A failed review pulls in a prerequisite only if its estimated recall, at
/// the time of the review, was below this. FSRS-7's curve drops quickly at
/// first (about 0.95 after six hours for a new card) and then flattens, so
/// this means "not reviewed in the last few hours", longer for a well-learned
/// concept. A prerequisite already past its due date is in the Due list
/// anyway; the pull-in matters for ones that are still waiting.
pub const PULL_RECALL: f32 = 0.95;

/// Where a concept stands in the skill tree. The lock is soft: a locked
/// concept can still be reviewed, after a warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Every prerequisite is passed (or the concept has none).
    Open,
    /// A prerequisite isn't passed, and this concept hasn't been passed
    /// either (never reviewed, or its newest review was Again).
    Locked,
    /// This concept was passed, but a prerequisite is not passed now (it
    /// was failed since, or never reviewed). Shown as a warning, never
    /// scheduled.
    AtRisk,
}

/// One concept's state and the prerequisites that hold it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    pub state: State,
    /// The direct prerequisites that are not passed, in link order; empty
    /// when `state` is `Open`.
    pub blocked_by: Vec<Uuid>,
}

/// The standing of every concept of `graph`, by concept ID. `reviews` are
/// the map's reviews in any order, including ones of deleted concepts
/// (ignored).
pub fn standings(graph: &MapGraph, reviews: &[Review]) -> HashMap<Uuid, Standing> {
    standings_from(graph, &passed_concepts(reviews))
}

/// [`standings`] from an already worked-out `passed` set (see
/// [`passed_concepts`]). Cheap enough to call every frame, so a front end can
/// keep the set and recompute after every edit of the links.
pub fn standings_from(graph: &MapGraph, passed: &HashSet<Uuid>) -> HashMap<Uuid, Standing> {
    let reviewable: HashSet<Uuid> = graph
        .nodes()
        .iter()
        .filter(|n| !n.key_points.is_empty())
        .map(|n| n.id)
        .collect();

    let mut blocked_by: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for edge in graph.edges() {
        if edge.kind != EdgeKind::Requires {
            continue;
        }
        if reviewable.contains(&edge.from_node) && !passed.contains(&edge.from_node) {
            blocked_by
                .entry(edge.to_node)
                .or_default()
                .push(edge.from_node);
        }
    }

    graph
        .nodes()
        .iter()
        .map(|node| {
            let blocked_by = blocked_by.remove(&node.id).unwrap_or_default();
            let state = if blocked_by.is_empty() {
                State::Open
            } else if passed.contains(&node.id) {
                State::AtRisk
            } else {
                State::Locked
            };
            (node.id, Standing { state, blocked_by })
        })
        .collect()
}

/// The concepts whose newest review was not rated Again. Newest by finish
/// time, then ID, the same order scheduling uses.
pub fn passed_concepts(reviews: &[Review]) -> HashSet<Uuid> {
    let mut newest: HashMap<Uuid, &Review> = HashMap::new();
    for review in reviews {
        let replace = newest
            .get(&review.node_id)
            .is_none_or(|old| (review.finished, review.id) > (old.finished, old.id));
        if replace {
            newest.insert(review.node_id, review);
        }
    }
    newest
        .into_iter()
        .filter(|(_, r)| r.rating != Rating::Again)
        .map(|(id, _)| id)
        .collect()
}

/// Failure propagation. A concept whose newest review had a ✗ or ⚠ mark
/// pulls in *one* of its direct prerequisites: the one with the lowest
/// estimated recall when the review was saved, provided that is below
/// [`PULL_RECALL`] and the prerequisite has been reviewed, but not since
/// that failed review.
///
/// The result maps each pulled-in prerequisite to the dependents whose
/// failure pulled it in, in map order. A prerequisite stays pulled in until
/// it is reviewed again; if that review fails too, the same rule pulls in one
/// of its own prerequisites, one level at a time. A Hard review (only ~
/// marks) never propagates. Prerequisites that were never reviewed are not
/// candidates: they are already "not reviewed yet". The key-point →
/// prerequisite tag from the design is not built, so every miss uses this
/// fallback. Decision log 2026-12-10.
pub fn pulled_in(
    graph: &MapGraph,
    reviews: &[Review],
    scheduler: &Scheduler,
) -> Result<HashMap<Uuid, Vec<Uuid>>, ScheduleError> {
    let mut by_node: HashMap<Uuid, Vec<&Review>> = HashMap::new();
    for review in reviews {
        by_node.entry(review.node_id).or_default().push(review);
    }
    for own in by_node.values_mut() {
        own.sort_by_key(|r| (r.finished, r.id));
    }
    let mut prerequisites: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for edge in graph.edges() {
        if edge.kind == EdgeKind::Requires {
            prerequisites
                .entry(edge.to_node)
                .or_default()
                .push(edge.from_node);
        }
    }

    let mut pulled: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for node in graph.nodes() {
        let Some(failed) = by_node.get(&node.id).and_then(|own| own.last()) else {
            continue;
        };
        let missed = failed
            .marks
            .iter()
            .any(|m| matches!(m.mark, Mark::Missed | Mark::Wrong));
        if !missed {
            continue;
        }

        // The weakest prerequisite; on a tie the first in link order.
        let mut weakest: Option<(Uuid, f32)> = None;
        for &prerequisite in prerequisites.get(&node.id).into_iter().flatten() {
            let Some(own) = by_node.get(&prerequisite) else {
                continue;
            };
            let newest = own.last().expect("a node with reviews has a newest one");
            if (newest.finished, newest.id) > (failed.finished, failed.id) {
                continue;
            }
            let own: Vec<Review> = own.iter().map(|r| (*r).clone()).collect();
            let Some(card) = scheduler.card(&own)? else {
                continue;
            };
            let recall = scheduler.recall(&card, failed.finished);
            if weakest.is_none_or(|(_, lowest)| recall < lowest) {
                weakest = Some((prerequisite, recall));
            }
        }
        if let Some((prerequisite, recall)) = weakest
            && recall < PULL_RECALL
        {
            pulled.entry(prerequisite).or_default().push(node.id);
        }
    }
    Ok(pulled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Millis;
    use crate::review::ReviewMark;

    const DAY: Millis = 86_400_000;

    /// A review with one mark per entry of `marks`.
    fn marked(node_id: Uuid, finished: Millis, rating: Rating, marks: &[Mark]) -> Review {
        let mut r = review(node_id, finished, rating);
        r.marks = marks
            .iter()
            .map(|&mark| ReviewMark {
                key_point_id: Uuid::now_v7(),
                text: String::new(),
                mark,
                note: None,
                mixed_up_with: None,
            })
            .collect();
        r
    }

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

    /// Vectors → Matrices → Eigenvalues, every concept with a key point.
    fn chain() -> (MapGraph, Uuid, Uuid, Uuid) {
        let mut g = MapGraph::new("Linear algebra");
        let vectors = g.add_node("Vectors", 0., 0.);
        let matrices = g.add_node("Matrices", 0., 100.);
        let eigen = g.add_node("Eigenvalues", 0., 200.);
        for id in [vectors, matrices, eigen] {
            g.add_key_point(id, "A point").unwrap();
        }
        g.add_requires(vectors, matrices).unwrap();
        g.add_requires(matrices, eigen).unwrap();
        (g, vectors, matrices, eigen)
    }

    fn state_of(map: &HashMap<Uuid, Standing>, id: Uuid) -> State {
        map[&id].state
    }

    #[test]
    fn a_concept_without_prerequisites_is_open() {
        let (g, vectors, _, _) = chain();
        let all = standings(&g, &[]);
        assert_eq!(state_of(&all, vectors), State::Open);
        assert!(all[&vectors].blocked_by.is_empty());
    }

    #[test]
    fn a_concept_is_locked_until_its_prerequisite_is_passed() {
        let (g, vectors, matrices, eigen) = chain();
        let all = standings(&g, &[]);
        assert_eq!(state_of(&all, matrices), State::Locked);
        assert_eq!(all[&matrices].blocked_by, [vectors]);
        // Only direct prerequisites count: Eigenvalues waits for Matrices.
        assert_eq!(state_of(&all, eigen), State::Locked);
        assert_eq!(all[&eigen].blocked_by, [matrices]);

        let all = standings(&g, &[review(vectors, 0, Rating::Hard)]);
        assert_eq!(state_of(&all, matrices), State::Open);
        assert_eq!(state_of(&all, eigen), State::Locked);
    }

    #[test]
    fn a_failed_prerequisite_does_not_unlock() {
        let (g, vectors, matrices, _) = chain();
        let all = standings(&g, &[review(vectors, 0, Rating::Again)]);
        assert_eq!(state_of(&all, matrices), State::Locked);
    }

    #[test]
    fn only_the_newest_review_counts() {
        let (g, vectors, matrices, _) = chain();
        let day = 86_400_000;
        // Passed, then failed: locked again. Given out of order on purpose.
        let reviews = [
            review(vectors, 5 * day, Rating::Again),
            review(vectors, 0, Rating::Good),
        ];
        assert_eq!(state_of(&standings(&g, &reviews), matrices), State::Locked);
        // Failed, then passed: open.
        let reviews = [
            review(vectors, 0, Rating::Again),
            review(vectors, 5 * day, Rating::Good),
        ];
        assert_eq!(state_of(&standings(&g, &reviews), matrices), State::Open);
    }

    #[test]
    fn a_passed_concept_with_a_failed_prerequisite_is_at_risk() {
        let (g, vectors, matrices, eigen) = chain();
        let reviews = [
            review(vectors, 0, Rating::Good),
            review(matrices, 1, Rating::Good),
            review(vectors, 2, Rating::Again),
        ];
        let all = standings(&g, &reviews);
        assert_eq!(state_of(&all, matrices), State::AtRisk);
        assert_eq!(all[&matrices].blocked_by, [vectors]);
        // Eigenvalues' own prerequisite (Matrices) is still passed.
        assert_eq!(state_of(&all, eigen), State::Open);
    }

    #[test]
    fn failing_a_concept_with_a_failed_prerequisite_leaves_it_locked() {
        let (g, vectors, matrices, _) = chain();
        let reviews = [
            review(vectors, 0, Rating::Again),
            review(matrices, 1, Rating::Again),
        ];
        assert_eq!(state_of(&standings(&g, &reviews), matrices), State::Locked);
    }

    #[test]
    fn a_related_link_never_locks_or_pulls_in() {
        let (mut g, vectors, _, eigen) = chain();
        // Vectors and Eigenvalues are easy to mix up; neither is unlocked by
        // the other, in either direction.
        g.add_related(eigen, vectors).unwrap();
        let all = standings(&g, &[review(eigen, 0, Rating::Good)]);
        assert_eq!(state_of(&all, vectors), State::Open);
        assert!(all[&vectors].blocked_by.is_empty());
        // Eigenvalues stays locked by Matrices only.
        assert_eq!(all[&eigen].blocked_by.len(), 1);
    }

    #[test]
    fn every_unpassed_prerequisite_is_listed() {
        let mut g = MapGraph::new("Calculus");
        let limits = g.add_node("Limits", 0., 0.);
        let algebra = g.add_node("Algebra", 100., 0.);
        let derivatives = g.add_node("Derivatives", 50., 100.);
        for id in [limits, algebra, derivatives] {
            g.add_key_point(id, "A point").unwrap();
        }
        g.add_requires(limits, derivatives).unwrap();
        g.add_requires(algebra, derivatives).unwrap();

        let all = standings(&g, &[review(limits, 0, Rating::Good)]);
        assert_eq!(all[&derivatives].blocked_by, [algebra]);
        let all = standings(&g, &[]);
        assert_eq!(all[&derivatives].blocked_by, [limits, algebra]);
        let all = standings(
            &g,
            &[
                review(limits, 0, Rating::Good),
                review(algebra, 0, Rating::Easy),
            ],
        );
        assert_eq!(state_of(&all, derivatives), State::Open);
    }

    #[test]
    fn a_prerequisite_without_key_points_never_blocks() {
        let mut g = MapGraph::new("Notes");
        let heading = g.add_node("Heading only", 0., 0.);
        let topic = g.add_node("Topic", 0., 100.);
        g.add_key_point(topic, "A point").unwrap();
        g.add_requires(heading, topic).unwrap();
        assert_eq!(state_of(&standings(&g, &[]), topic), State::Open);
    }

    #[test]
    fn reviews_of_deleted_concepts_are_ignored() {
        let (g, _, matrices, _) = chain();
        let all = standings(&g, &[review(Uuid::now_v7(), 0, Rating::Good)]);
        assert_eq!(all.len(), 3);
        assert_eq!(state_of(&all, matrices), State::Locked);
    }

    fn pulled(g: &MapGraph, reviews: &[Review]) -> HashMap<Uuid, Vec<Uuid>> {
        pulled_in(g, reviews, &Scheduler::new()).unwrap()
    }

    #[test]
    fn a_failure_pulls_in_a_weak_prerequisite() {
        let (g, vectors, matrices, _) = chain();
        let reviews = [
            review(vectors, 0, Rating::Good),
            marked(
                matrices,
                30 * DAY,
                Rating::Again,
                &[Mark::Covered, Mark::Missed],
            ),
        ];
        let all = pulled(&g, &reviews);
        assert_eq!(all[&vectors], [matrices]);
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn a_prerequisite_reviewed_a_minute_ago_is_not_pulled_in() {
        let (g, vectors, matrices, _) = chain();
        let reviews = [
            review(vectors, 0, Rating::Good),
            marked(matrices, 60_000, Rating::Again, &[Mark::Wrong]),
        ];
        assert!(pulled(&g, &reviews).is_empty());
    }

    #[test]
    fn only_the_weakest_prerequisite_is_pulled_in() {
        let mut g = MapGraph::new("Calculus");
        let limits = g.add_node("Limits", 0., 0.);
        let algebra = g.add_node("Algebra", 100., 0.);
        let derivatives = g.add_node("Derivatives", 50., 100.);
        for id in [limits, algebra, derivatives] {
            g.add_key_point(id, "A point").unwrap();
        }
        g.add_requires(limits, derivatives).unwrap();
        g.add_requires(algebra, derivatives).unwrap();
        // Limits was reviewed longer ago, so its recall is lower.
        let reviews = [
            review(limits, 0, Rating::Good),
            review(algebra, 20 * DAY, Rating::Good),
            marked(derivatives, 30 * DAY, Rating::Again, &[Mark::Missed]),
        ];
        let all = pulled(&g, &reviews);
        assert_eq!(all[&limits], [derivatives]);
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn a_hard_review_does_not_propagate() {
        let (g, vectors, matrices, _) = chain();
        let reviews = [
            review(vectors, 0, Rating::Good),
            marked(
                matrices,
                30 * DAY,
                Rating::Hard,
                &[Mark::Covered, Mark::Partial],
            ),
        ];
        assert!(pulled(&g, &reviews).is_empty());
    }

    #[test]
    fn reviewing_the_prerequisite_again_ends_the_pull() {
        let (g, vectors, matrices, _) = chain();
        let reviews = [
            review(vectors, 0, Rating::Good),
            marked(matrices, 30 * DAY, Rating::Again, &[Mark::Missed]),
            review(vectors, 31 * DAY, Rating::Good),
        ];
        assert!(pulled(&g, &reviews).is_empty());
    }

    #[test]
    fn only_the_newest_review_of_the_dependent_counts() {
        let (g, vectors, matrices, _) = chain();
        let reviews = [
            review(vectors, 0, Rating::Good),
            marked(matrices, 30 * DAY, Rating::Again, &[Mark::Missed]),
            marked(matrices, 40 * DAY, Rating::Good, &[Mark::Covered]),
        ];
        assert!(pulled(&g, &reviews).is_empty());
    }

    #[test]
    fn a_prerequisite_that_was_never_reviewed_is_not_listed() {
        let (g, _, matrices, _) = chain();
        let reviews = [marked(matrices, 30 * DAY, Rating::Again, &[Mark::Missed])];
        assert!(pulled(&g, &reviews).is_empty());
    }

    #[test]
    fn only_direct_prerequisites_are_pulled_in() {
        let (g, vectors, matrices, eigen) = chain();
        let reviews = [
            review(vectors, 0, Rating::Good),
            review(matrices, 0, Rating::Good),
            marked(eigen, 30 * DAY, Rating::Again, &[Mark::Missed]),
        ];
        let all = pulled(&g, &reviews);
        assert_eq!(all[&matrices], [eigen]);
        assert!(!all.contains_key(&vectors));
    }

    #[test]
    fn failing_the_pulled_in_prerequisite_goes_one_level_deeper() {
        let (g, vectors, matrices, eigen) = chain();
        let reviews = [
            review(vectors, 0, Rating::Good),
            review(matrices, 0, Rating::Good),
            marked(eigen, 30 * DAY, Rating::Again, &[Mark::Missed]),
            marked(matrices, 31 * DAY, Rating::Again, &[Mark::Missed]),
        ];
        let all = pulled(&g, &reviews);
        // Matrices was reviewed after Eigenvalues, so its own pull has ended;
        // its failure now pulls in Vectors.
        assert!(!all.contains_key(&matrices));
        assert_eq!(all[&vectors], [matrices]);
    }
}
