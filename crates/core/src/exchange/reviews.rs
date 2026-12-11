//! The review history as CSV, for a spreadsheet or pandas: one row per
//! review, oldest first. Write-only: nella can't read it back (the JSON
//! export is the lossless one).
//!
//! The row holds the concept, the times, the rating and how the marks came
//! out, not the typed answer or the wording of each key point. Times are UTC
//! (`2026-12-11T14:03:22Z`, which `pd.read_csv(..., parse_dates=[...])`
//! reads); `seconds` is the whole time from the prompt to the save, not
//! capped like the time in the Stats dialog.
//!
//! **Filter on `replayed`.** Reviews imported from Anki have marks made up
//! from the rating (`stats::is_replayed`): their `covered` and `missed`
//! counts say nothing about single key points.

use uuid::Uuid;

use crate::model::{MapGraph, Millis};
use crate::review::{Mark, Review, suggest_rating};
use crate::stats::{civil_date, is_replayed};

/// The columns [`export`] writes, in order.
const COLUMNS: [&str; 15] = [
    "review_id",
    "concept_id",
    "concept",
    "started_utc",
    "finished_utc",
    "seconds",
    "rating",
    "suggested_rating",
    "key_points",
    "covered",
    "partial",
    "missed",
    "wrong",
    "gave_up",
    "replayed",
];

const DAY_MILLIS: Millis = 86_400_000;

/// "2026-12-11T14:03:22Z" for a time.
fn timestamp(time: Millis) -> String {
    let (year, month, date) = civil_date(time.div_euclid(DAY_MILLIS));
    let second_of_day = time.rem_euclid(DAY_MILLIS) / 1000;
    format!(
        "{year:04}-{month:02}-{date:02}T{:02}:{:02}:{:02}Z",
        second_of_day / 3600,
        second_of_day / 60 % 60,
        second_of_day % 60
    )
}

/// `reviews` as CSV: a header line, then one row per review, oldest first.
/// `concept` is the title in `graph`, empty if the concept has been deleted
/// (`concept_id` stays). `rating` is 1 (Again) to 4 (Easy);
/// `suggested_rating` is the one the marks suggest, empty with no marks, so
/// the two columns show where you overrode the suggestion.
pub fn export(graph: &MapGraph, reviews: &[Review]) -> String {
    const IN_MEMORY: &str = "writing CSV to memory can't fail";
    let mut ordered: Vec<&Review> = reviews.iter().collect();
    ordered.sort_by_key(|r| (r.finished, r.started, r.id));

    let mut writer = ::csv::Writer::from_writer(Vec::new());
    writer.write_record(COLUMNS).expect(IN_MEMORY);
    for review in ordered {
        let count = |mark: Mark| review.marks.iter().filter(|m| m.mark == mark).count();
        let marks: Vec<Mark> = review.marks.iter().map(|m| m.mark).collect();
        let concept = graph
            .node(review.node_id)
            .map_or("", |node| node.title.trim());
        let seconds = (review.finished - review.started).max(0) as f64 / 1000.;
        let id = |id: Uuid| id.to_string();
        writer
            .write_record([
                id(review.id),
                id(review.node_id),
                concept.to_string(),
                timestamp(review.started),
                timestamp(review.finished),
                format!("{seconds:.1}"),
                review.rating.number().to_string(),
                suggest_rating(&marks).map_or(String::new(), |r| r.number().to_string()),
                review.marks.len().to_string(),
                count(Mark::Covered).to_string(),
                count(Mark::Partial).to_string(),
                count(Mark::Missed).to_string(),
                count(Mark::Wrong).to_string(),
                review.gave_up.to_string(),
                is_replayed(review).to_string(),
            ])
            .expect(IN_MEMORY);
    }
    let bytes = writer.into_inner().expect(IN_MEMORY);
    String::from_utf8(bytes).expect("CSV written from strings is UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::{Rating, ReviewMark};

    // 2026-12-11 14:03:22 UTC.
    const FINISHED: Millis = 20_798 * DAY_MILLIS + 50_602_000;

    fn mark(mark: Mark) -> ReviewMark {
        ReviewMark {
            key_point_id: Uuid::nil(),
            text: "A key point".to_string(),
            mark,
            note: None,
            mixed_up_with: None,
        }
    }

    fn review(
        id: u128,
        node_id: Uuid,
        finished: Millis,
        answer: &str,
        marks: &[Mark],
        rating: Rating,
    ) -> Review {
        Review {
            id: Uuid::from_u128(id),
            map_id: Uuid::nil(),
            node_id,
            started: finished - 95_000,
            finished,
            answer: answer.to_string(),
            gave_up: false,
            rating,
            marks: marks.iter().copied().map(mark).collect(),
            created: finished,
            updated: finished,
        }
    }

    /// The text read back as a table of cells, header first.
    fn table(text: &str) -> Vec<Vec<String>> {
        ::csv::ReaderBuilder::new()
            .has_headers(false)
            .from_reader(text.as_bytes())
            .records()
            .map(|r| r.unwrap().iter().map(String::from).collect())
            .collect()
    }

    #[test]
    fn a_time_reads_as_utc() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(timestamp(FINISHED), "2026-12-11T14:03:22Z");
        assert_eq!(timestamp(FINISHED - 95_000), "2026-12-11T14:01:47Z");
    }

    #[test]
    fn no_reviews_give_only_the_header() {
        let rows = table(&export(&MapGraph::new("Empty"), &[]));
        assert_eq!(rows, [COLUMNS.map(String::from).to_vec()]);
    }

    #[test]
    fn a_review_is_one_row_with_its_marks_counted() {
        let mut graph = MapGraph::new("Sample");
        let concept = graph.add_node("Vectors, basics", 0., 0.);
        let reviews = [review(
            7,
            concept,
            FINISHED,
            "Some text",
            &[Mark::Covered, Mark::Partial, Mark::Wrong],
            Rating::Hard,
        )];
        let rows = table(&export(&graph, &reviews));
        assert_eq!(rows.len(), 2);
        let (review_id, concept_id) = (Uuid::from_u128(7).to_string(), concept.to_string());
        assert_eq!(
            rows[1],
            [
                review_id.as_str(),
                concept_id.as_str(),
                // The comma is quoted, so it stays one cell.
                "Vectors, basics",
                "2026-12-11T14:01:47Z",
                "2026-12-11T14:03:22Z",
                "95.0",
                // Rated Hard, though a ⚠ suggests Again.
                "2",
                "1",
                "3",
                "1",
                "1",
                "0",
                "1",
                "false",
                "false",
            ]
        );
    }

    #[test]
    fn rows_are_oldest_first_and_a_deleted_concept_has_no_title() {
        let graph = MapGraph::new("Sample");
        let gone = Uuid::from_u128(99);
        let reviews = [
            review(2, gone, FINISHED + 1000, "", &[Mark::Covered], Rating::Good),
            review(1, gone, FINISHED, "", &[Mark::Covered], Rating::Good),
        ];
        let rows = table(&export(&graph, &reviews));
        let ids: Vec<&str> = rows[1..].iter().map(|r| r[0].as_str()).collect();
        let (first, second) = (
            Uuid::from_u128(1).to_string(),
            Uuid::from_u128(2).to_string(),
        );
        assert_eq!(ids, [first.as_str(), second.as_str()]);
        assert_eq!(rows[1][2], "");
        assert_eq!(rows[1][1], gone.to_string());
        // Nothing typed and no give-up: made-up marks.
        assert_eq!(rows[1][14], "true");
    }

    #[test]
    fn a_give_up_is_flagged_and_is_not_replayed() {
        let graph = MapGraph::new("Sample");
        let mut given_up = review(3, Uuid::nil(), FINISHED, "", &[Mark::Missed], Rating::Again);
        given_up.gave_up = true;
        let rows = table(&export(&graph, &[given_up]));
        assert_eq!(rows[1][13], "true");
        assert_eq!(rows[1][14], "false");
    }
}
