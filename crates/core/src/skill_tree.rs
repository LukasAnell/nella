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

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use crate::model::{EdgeKind, MapGraph};
use crate::review::{Rating, Review};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Millis;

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
}
