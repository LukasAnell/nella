//! One review of a concept: the answer you typed, your mark for each key
//! point and the rating you gave. No scheduling here yet (FSRS is a later
//! slice); this is the record a scheduler will read.

use std::fmt;

use uuid::Uuid;

use crate::model::{Millis, Node, now_millis};

/// Your verdict on one key point after the reveal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mark {
    /// ✓ Covered it.
    Covered,
    /// ~ Partly, or vaguely.
    Partial,
    /// ✗ Missed it.
    Missed,
    /// ⚠ Said something wrong (a misconception).
    Wrong,
}

/// The FSRS rating for the whole review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rating {
    Again,
    Hard,
    Good,
    Easy,
}

impl Rating {
    /// 1 (Again) to 4 (Easy), the numbering FSRS uses.
    pub fn number(self) -> u8 {
        match self {
            Self::Again => 1,
            Self::Hard => 2,
            Self::Good => 3,
            Self::Easy => 4,
        }
    }

    pub fn from_number(number: u8) -> Option<Self> {
        match number {
            1 => Some(Self::Again),
            2 => Some(Self::Hard),
            3 => Some(Self::Good),
            4 => Some(Self::Easy),
            _ => None,
        }
    }
}

/// The rating the marks suggest; the user may change it. Every key point
/// counts as a core point (they have no weights yet): any ✗ or ⚠ gives
/// Again, otherwise any ~ gives Hard, otherwise Good. Easy is never
/// suggested — only the user can say it felt easy. `None` for no marks:
/// there is nothing to grade.
pub fn suggest_rating(marks: &[Mark]) -> Option<Rating> {
    if marks.is_empty() {
        None
    } else if marks
        .iter()
        .any(|m| matches!(m, Mark::Missed | Mark::Wrong))
    {
        Some(Rating::Again)
    } else if marks.contains(&Mark::Partial) {
        Some(Rating::Hard)
    } else {
        Some(Rating::Good)
    }
}

/// A mark with the key point it was given to. `text` is the key point's
/// wording at review time, so the record still reads right after the key
/// point is edited or deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewMark {
    pub key_point_id: Uuid,
    pub text: String,
    pub mark: Mark,
    /// For a ⚠ mark: one line on what was said that was wrong. `None` if
    /// none was written, and always `None` for the other marks.
    pub note: Option<String>,
    /// For a ⚠ mark: the other concept it was mixed up with, if you named
    /// one. Always `None` for the other marks. Like the review's `node_id`,
    /// it has no foreign key: the concept may be deleted later.
    pub mixed_up_with: Option<Uuid>,
}

/// A finished review. Saved once and never changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub id: Uuid,
    pub map_id: Uuid,
    /// The concept reviewed. The record stays if the concept is deleted
    /// (so undoing the delete brings the history back); deleting the map
    /// deletes it.
    pub node_id: Uuid,
    /// When the prompt was shown.
    pub started: Millis,
    /// When the review was saved.
    pub finished: Millis,
    /// What was typed; empty if you gave up.
    pub answer: String,
    /// "I don't know where to start" was pressed.
    pub gave_up: bool,
    pub rating: Rating,
    /// One per key point, in the checklist's order.
    pub marks: Vec<ReviewMark>,
    pub created: Millis,
    pub updated: Millis,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewError {
    /// The concept has no key points, so there is nothing to grade against.
    NoKeyPoints,
    /// Not exactly one mark per key point.
    MarkCount { expected: usize, got: usize },
}

impl fmt::Display for ReviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoKeyPoints => write!(f, "the concept has no key points to grade against"),
            Self::MarkCount { expected, got } => {
                write!(f, "expected {expected} marks, one per key point, got {got}")
            }
        }
    }
}

impl std::error::Error for ReviewError {}

impl Review {
    /// A review of `node`, finished now. `marks` holds one mark per key
    /// point, in the node's order. `started` is clamped so it is never
    /// after the finish time.
    pub fn new(
        node: &Node,
        started: Millis,
        answer: impl Into<String>,
        gave_up: bool,
        marks: &[Mark],
        rating: Rating,
    ) -> Result<Self, ReviewError> {
        if node.key_points.is_empty() {
            return Err(ReviewError::NoKeyPoints);
        }
        if marks.len() != node.key_points.len() {
            return Err(ReviewError::MarkCount {
                expected: node.key_points.len(),
                got: marks.len(),
            });
        }
        let now = now_millis();
        Ok(Self {
            id: Uuid::now_v7(),
            map_id: node.map_id,
            node_id: node.id,
            started: started.min(now),
            finished: now,
            answer: answer.into(),
            gave_up,
            rating,
            marks: node
                .key_points
                .iter()
                .zip(marks)
                .map(|(point, &mark)| ReviewMark {
                    key_point_id: point.id,
                    text: point.text.clone(),
                    mark,
                    note: None,
                    mixed_up_with: None,
                })
                .collect(),
            created: now,
            updated: now,
        })
    }

    /// The review with what you wrote about each ⚠ mark: one entry per
    /// mark, in the same order. A note is trimmed and kept only on a ⚠
    /// mark; a blank note, or a note on any other mark, is dropped.
    pub fn with_notes(mut self, notes: &[Option<String>]) -> Result<Self, ReviewError> {
        if notes.len() != self.marks.len() {
            return Err(ReviewError::MarkCount {
                expected: self.marks.len(),
                got: notes.len(),
            });
        }
        for (mark, note) in self.marks.iter_mut().zip(notes) {
            mark.note = note
                .as_deref()
                .map(str::trim)
                .filter(|n| mark.mark == Mark::Wrong && !n.is_empty())
                .map(str::to_owned);
        }
        Ok(self)
    }

    /// The review with the concept each ⚠ mark was mixed up with: one entry
    /// per mark, in the same order. It is kept only on a ⚠ mark, and never
    /// when it names the reviewed concept itself.
    pub fn with_mixed_up_with(mut self, others: &[Option<Uuid>]) -> Result<Self, ReviewError> {
        if others.len() != self.marks.len() {
            return Err(ReviewError::MarkCount {
                expected: self.marks.len(),
                got: others.len(),
            });
        }
        let own = self.node_id;
        for (mark, other) in self.marks.iter_mut().zip(others) {
            mark.mixed_up_with = other.filter(|&o| mark.mark == Mark::Wrong && o != own);
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MapGraph;

    use Mark::{Covered, Missed, Partial, Wrong};

    #[test]
    fn all_covered_suggests_good() {
        assert_eq!(suggest_rating(&[Covered, Covered]), Some(Rating::Good));
    }

    #[test]
    fn a_partial_mark_suggests_hard() {
        assert_eq!(suggest_rating(&[Covered, Partial]), Some(Rating::Hard));
    }

    #[test]
    fn a_miss_or_a_misconception_suggests_again() {
        assert_eq!(suggest_rating(&[Covered, Missed]), Some(Rating::Again));
        assert_eq!(suggest_rating(&[Covered, Wrong]), Some(Rating::Again));
        // A miss outweighs a partial one.
        assert_eq!(suggest_rating(&[Partial, Missed]), Some(Rating::Again));
    }

    #[test]
    fn no_marks_suggest_nothing() {
        assert_eq!(suggest_rating(&[]), None);
    }

    #[test]
    fn ratings_round_trip_through_their_numbers() {
        for rating in [Rating::Again, Rating::Hard, Rating::Good, Rating::Easy] {
            assert_eq!(Rating::from_number(rating.number()), Some(rating));
        }
        assert_eq!(Rating::from_number(0), None);
        assert_eq!(Rating::from_number(5), None);
    }

    /// A concept with two key points.
    fn concept() -> Node {
        let mut g = MapGraph::new("Linear algebra");
        let id = g.add_node("Matrices", 0., 0.);
        g.add_key_point(id, "Rows × columns").unwrap();
        g.add_key_point(id, "Columns are images of the basis vectors")
            .unwrap();
        g.node(id).unwrap().clone()
    }

    #[test]
    fn a_review_pairs_each_mark_with_its_key_point() {
        let node = concept();
        let review = Review::new(
            &node,
            0,
            "my answer",
            false,
            &[Covered, Missed],
            Rating::Again,
        )
        .unwrap();
        assert_eq!(review.node_id, node.id);
        assert_eq!(review.map_id, node.map_id);
        assert_eq!(review.answer, "my answer");
        assert!(!review.gave_up);
        assert_eq!(review.marks.len(), 2);
        assert_eq!(review.marks[0].key_point_id, node.key_points[0].id);
        assert_eq!(review.marks[0].text, "Rows × columns");
        assert_eq!(review.marks[0].mark, Covered);
        assert_eq!(review.marks[1].key_point_id, node.key_points[1].id);
        assert_eq!(review.marks[1].mark, Missed);
    }

    #[test]
    fn notes_are_kept_only_on_wrong_marks_and_trimmed() {
        let node = concept();
        let review = Review::new(&node, 0, "", false, &[Covered, Wrong], Rating::Again)
            .unwrap()
            .with_notes(&[Some("ignored".into()), Some("  mixed up rows  ".into())])
            .unwrap();
        assert_eq!(review.marks[0].note, None);
        assert_eq!(review.marks[1].note.as_deref(), Some("mixed up rows"));
    }

    #[test]
    fn the_other_concept_is_kept_only_on_wrong_marks() {
        let node = concept();
        let other = Uuid::now_v7();
        let review = Review::new(&node, 0, "", false, &[Covered, Wrong], Rating::Again)
            .unwrap()
            .with_mixed_up_with(&[Some(other), Some(other)])
            .unwrap();
        assert_eq!(review.marks[0].mixed_up_with, None);
        assert_eq!(review.marks[1].mixed_up_with, Some(other));
    }

    #[test]
    fn a_mark_is_never_mixed_up_with_its_own_concept() {
        let node = concept();
        let review = Review::new(&node, 0, "", false, &[Wrong, Wrong], Rating::Again)
            .unwrap()
            .with_mixed_up_with(&[Some(node.id), None])
            .unwrap();
        assert_eq!(review.marks[0].mixed_up_with, None);
        assert_eq!(review.marks[1].mixed_up_with, None);
        // Without the call, a review names no other concept.
        let plain = Review::new(&node, 0, "", false, &[Wrong, Wrong], Rating::Again).unwrap();
        assert!(plain.marks.iter().all(|m| m.mixed_up_with.is_none()));
    }

    #[test]
    fn mixed_up_with_needs_one_entry_per_mark() {
        let node = concept();
        let review = Review::new(&node, 0, "", false, &[Wrong, Wrong], Rating::Again).unwrap();
        assert_eq!(
            review.with_mixed_up_with(&[None]),
            Err(ReviewError::MarkCount {
                expected: 2,
                got: 1
            })
        );
    }

    #[test]
    fn a_blank_note_is_dropped() {
        let node = concept();
        let review = Review::new(&node, 0, "", false, &[Wrong, Wrong], Rating::Again)
            .unwrap()
            .with_notes(&[Some("   ".into()), None])
            .unwrap();
        assert_eq!(review.marks[0].note, None);
        assert_eq!(review.marks[1].note, None);
    }

    #[test]
    fn notes_need_one_entry_per_mark() {
        let node = concept();
        let review = Review::new(&node, 0, "", false, &[Wrong, Wrong], Rating::Again).unwrap();
        assert_eq!(
            review.with_notes(&[None]),
            Err(ReviewError::MarkCount {
                expected: 2,
                got: 1
            })
        );
    }

    #[test]
    fn a_start_time_after_the_finish_is_clamped() {
        let node = concept();
        let review =
            Review::new(&node, i64::MAX, "", true, &[Missed, Missed], Rating::Again).unwrap();
        assert_eq!(review.started, review.finished);
    }

    #[test]
    fn a_review_needs_key_points_and_one_mark_for_each() {
        let node = concept();
        assert_eq!(
            Review::new(&node, 0, "", false, &[Covered], Rating::Good),
            Err(ReviewError::MarkCount {
                expected: 2,
                got: 1
            })
        );

        let mut bare = node;
        bare.key_points.clear();
        assert_eq!(
            Review::new(&bare, 0, "", false, &[], Rating::Good),
            Err(ReviewError::NoKeyPoints)
        );
    }
}
