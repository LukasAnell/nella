//! nella's own file format. Lossless (IDs, positions, timestamps), so it is
//! also the backup format. Files carry a format name and version; a file
//! from a newer nella is refused rather than half-read.

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::card::CardAnswer;
use crate::model::{Edge, EdgeKind, KeyPoint, LoadError, Map, MapGraph, Millis, Node, Tint};
use crate::review::{Mark, Rating, Review, ReviewMark};

/// The `format` field of every nella map file.
const FORMAT: &str = "nella-map";
/// The file version this build writes, and the newest it reads. Version 2
/// added each concept's `reference` and `key_points`; version 1 files are
/// still read, with those left empty. Version 3 added `reference_locked`;
/// older files are read with every reference unlocked. Version 4 added the
/// top-level `reviews` list; older files are read with no reviews. Version 5
/// added each ⚠ mark's `note` and the top-level `card_answers` list; older
/// files are read with neither. Version 6 added links of kind `related`
/// (older files have only `requires`). Version 7 added each ⚠ mark's
/// `mixed_up_with`; older files are read with none. Version 8 added each
/// concept's `color`; older files are read with none.
const VERSION: u32 = 8;

/// Why a file couldn't be imported.
#[derive(Debug)]
pub enum ImportError {
    /// Not JSON, or a field is missing or has the wrong type.
    Syntax(serde_json::Error),
    /// JSON, but not a nella map file.
    NotAMap,
    /// Written by a newer nella, in this file version.
    NewerVersion(u32),
    /// The records don't form a valid map (duplicate IDs, a link to a
    /// missing concept, a cycle, …).
    Invalid(LoadError),
    /// A review is of a concept the file doesn't have.
    ReviewOfUnknownConcept(Uuid),
    /// Two reviews have the same ID.
    DuplicateReview(Uuid),
    /// A card answer is for a review the file doesn't have, or one of
    /// another concept.
    AnswerOfUnknownReview(Uuid),
    /// Two card answers have the same ID.
    DuplicateCardAnswer(Uuid),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(e) => write!(f, "this isn't a readable nella map file ({e})"),
            Self::NotAMap => write!(f, "this JSON file isn't a nella map"),
            Self::NewerVersion(v) => write!(
                f,
                "this file needs a newer nella (file version {v}; this one reads up to {VERSION})"
            ),
            Self::Invalid(e) => write!(f, "the map in this file is invalid: {e}"),
            Self::ReviewOfUnknownConcept(id) => {
                write!(f, "a review in this file is of an unknown concept ({id})")
            }
            Self::DuplicateReview(id) => {
                write!(f, "two reviews in this file have the same ID ({id})")
            }
            Self::AnswerOfUnknownReview(id) => {
                write!(
                    f,
                    "a card answer in this file is for an unknown review ({id})"
                )
            }
            Self::DuplicateCardAnswer(id) => {
                write!(f, "two card answers in this file have the same ID ({id})")
            }
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Syntax(e) => Some(e),
            Self::Invalid(e) => Some(e),
            Self::NotAMap
            | Self::NewerVersion(_)
            | Self::ReviewOfUnknownConcept(_)
            | Self::DuplicateReview(_)
            | Self::AnswerOfUnknownReview(_)
            | Self::DuplicateCardAnswer(_) => None,
        }
    }
}

/// Read first, so the version is checked before the rest of the file.
#[derive(Deserialize)]
struct Header {
    format: Option<String>,
    version: Option<u32>,
}

#[derive(Serialize, Deserialize)]
struct File {
    format: String,
    version: u32,
    map: MapRecord,
    concepts: Vec<Concept>,
    links: Vec<Link>,
    /// Missing in files before version 4.
    #[serde(default)]
    reviews: Vec<ReviewRecord>,
    /// Missing in files before version 5.
    #[serde(default)]
    card_answers: Vec<CardAnswerRecord>,
}

#[derive(Serialize, Deserialize)]
struct MapRecord {
    id: Uuid,
    name: String,
    created: Millis,
    updated: Millis,
}

/// A node; it belongs to the file's map.
#[derive(Serialize, Deserialize)]
struct Concept {
    id: Uuid,
    title: String,
    notes: String,
    /// Missing in version 1 files.
    #[serde(default)]
    reference: String,
    /// Missing in version 1 files.
    #[serde(default)]
    key_points: Vec<KeyPointRecord>,
    /// Missing in version 1 and 2 files.
    #[serde(default)]
    reference_locked: bool,
    /// The colour label, by name. Missing in files before version 8.
    #[serde(default)]
    color: Option<Tint>,
    x: f32,
    y: f32,
    created: Millis,
    updated: Millis,
}

/// A key point; it belongs to the concept that lists it, in this order.
#[derive(Serialize, Deserialize)]
struct KeyPointRecord {
    id: Uuid,
    text: String,
    created: Millis,
    updated: Millis,
}

/// An edge; it belongs to the file's map. For a `related` link the two
/// fields name its ends and their order carries no meaning.
#[derive(Serialize, Deserialize)]
struct Link {
    id: Uuid,
    kind: Kind,
    prerequisite: Uuid,
    dependent: Uuid,
    created: Millis,
    updated: Millis,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Requires,
    Related,
}

/// A saved review; it belongs to the file's map and to the concept named in
/// `concept`.
#[derive(Serialize, Deserialize)]
struct ReviewRecord {
    id: Uuid,
    concept: Uuid,
    started: Millis,
    finished: Millis,
    answer: String,
    gave_up: bool,
    rating: RatingName,
    /// One per key point, in the checklist's order.
    marks: Vec<MarkRecord>,
    created: Millis,
    updated: Millis,
}

/// An answer to the misconception card made by one review's ⚠ mark.
#[derive(Serialize, Deserialize)]
struct CardAnswerRecord {
    id: Uuid,
    /// The review that made the card, and the concept it was of.
    review: Uuid,
    concept: Uuid,
    key_point: Uuid,
    answer: String,
    correct: bool,
    answered: Millis,
    created: Millis,
}

/// A mark with the key point it was given to and that key point's wording at
/// review time (the key point itself may be gone from the concept).
#[derive(Serialize, Deserialize)]
struct MarkRecord {
    key_point: Uuid,
    text: String,
    mark: MarkName,
    /// What was written about a ⚠ mark. Missing in files before version 5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    /// The other concept a ⚠ mark was mixed up with. Missing in files before
    /// version 7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mixed_up_with: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum MarkName {
    Covered,
    Partial,
    Missed,
    Wrong,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RatingName {
    Again,
    Hard,
    Good,
    Easy,
}

impl From<Mark> for MarkName {
    fn from(mark: Mark) -> Self {
        match mark {
            Mark::Covered => Self::Covered,
            Mark::Partial => Self::Partial,
            Mark::Missed => Self::Missed,
            Mark::Wrong => Self::Wrong,
        }
    }
}

impl From<MarkName> for Mark {
    fn from(mark: MarkName) -> Self {
        match mark {
            MarkName::Covered => Self::Covered,
            MarkName::Partial => Self::Partial,
            MarkName::Missed => Self::Missed,
            MarkName::Wrong => Self::Wrong,
        }
    }
}

impl From<Rating> for RatingName {
    fn from(rating: Rating) -> Self {
        match rating {
            Rating::Again => Self::Again,
            Rating::Hard => Self::Hard,
            Rating::Good => Self::Good,
            Rating::Easy => Self::Easy,
        }
    }
}

impl From<RatingName> for Rating {
    fn from(rating: RatingName) -> Self {
        match rating {
            RatingName::Again => Self::Again,
            RatingName::Hard => Self::Hard,
            RatingName::Good => Self::Good,
            RatingName::Easy => Self::Easy,
        }
    }
}

/// The map as a pretty-printed JSON file, without review history.
pub fn export(graph: &MapGraph) -> String {
    export_with_reviews(graph, &[])
}

/// The map and its review history as a pretty-printed JSON file. Reviews go
/// in oldest first. Only reviews of this map's concepts are written: ones
/// of other maps, and of concepts that have since been deleted, are left
/// out (nothing in a file could bring those concepts back).
pub fn export_with_reviews(graph: &MapGraph, reviews: &[Review]) -> String {
    export_with_history(graph, reviews, &[])
}

/// Like [`export_with_reviews`], with the answers to the map's misconception
/// cards as well, oldest first. Only answers to a review that is written
/// too are kept (an answer without its review couldn't be read back).
pub fn export_with_history(graph: &MapGraph, reviews: &[Review], answers: &[CardAnswer]) -> String {
    let map = graph.map();
    let mut reviews: Vec<&Review> = reviews
        .iter()
        .filter(|r| r.map_id == map.id && graph.node(r.node_id).is_some())
        .collect();
    reviews.sort_by_key(|r| (r.finished, r.id));
    let written: HashSet<Uuid> = reviews.iter().map(|r| r.id).collect();
    let mut answers: Vec<&CardAnswer> = answers
        .iter()
        .filter(|a| a.map_id == map.id && written.contains(&a.review_id))
        .collect();
    answers.sort_by_key(|a| (a.answered, a.id));
    let file = File {
        format: FORMAT.to_string(),
        version: VERSION,
        map: MapRecord {
            id: map.id,
            name: map.name.clone(),
            created: map.created,
            updated: map.updated,
        },
        concepts: graph
            .nodes()
            .iter()
            .map(|n| Concept {
                id: n.id,
                title: n.title.clone(),
                notes: n.notes.clone(),
                reference: n.reference.clone(),
                key_points: n
                    .key_points
                    .iter()
                    .map(|k| KeyPointRecord {
                        id: k.id,
                        text: k.text.clone(),
                        created: k.created,
                        updated: k.updated,
                    })
                    .collect(),
                reference_locked: n.reference_locked,
                color: n.color,
                x: n.x,
                y: n.y,
                created: n.created,
                updated: n.updated,
            })
            .collect(),
        links: graph
            .edges()
            .iter()
            .map(|e| Link {
                id: e.id,
                kind: match e.kind {
                    EdgeKind::Requires => Kind::Requires,
                    EdgeKind::Related => Kind::Related,
                },
                prerequisite: e.from_node,
                dependent: e.to_node,
                created: e.created,
                updated: e.updated,
            })
            .collect(),
        reviews: reviews
            .into_iter()
            .map(|r| ReviewRecord {
                id: r.id,
                concept: r.node_id,
                started: r.started,
                finished: r.finished,
                answer: r.answer.clone(),
                gave_up: r.gave_up,
                rating: r.rating.into(),
                marks: r
                    .marks
                    .iter()
                    .map(|m| MarkRecord {
                        key_point: m.key_point_id,
                        text: m.text.clone(),
                        mark: m.mark.into(),
                        note: m.note.clone(),
                        mixed_up_with: m.mixed_up_with,
                    })
                    .collect(),
                created: r.created,
                updated: r.updated,
            })
            .collect(),
        card_answers: answers
            .into_iter()
            .map(|a| CardAnswerRecord {
                id: a.id,
                review: a.review_id,
                concept: a.node_id,
                key_point: a.key_point_id,
                answer: a.answer.clone(),
                correct: a.correct,
                answered: a.answered,
                created: a.created,
            })
            .collect(),
    };
    let mut text =
        serde_json::to_string_pretty(&file).expect("strings, numbers and IDs always serialize");
    text.push('\n');
    text
}

/// Reads a file written by [`export`], with the IDs it contains, and drops
/// any review history. The map is checked like one loaded from the database
/// (`MapGraph::from_parts`).
pub fn import(text: &str) -> Result<MapGraph, ImportError> {
    import_with_reviews(text).map(|(graph, _)| graph)
}

/// Like [`import`], but also returns the file's reviews, in file order
/// (oldest first). Each one must be of a concept in the file and have an ID
/// of its own (`ReviewOfUnknownConcept`, `DuplicateReview`). Files before
/// version 4 have none.
pub fn import_with_reviews(text: &str) -> Result<(MapGraph, Vec<Review>), ImportError> {
    import_with_history(text).map(|(graph, reviews, _)| (graph, reviews))
}

/// Like [`import_with_reviews`], but also returns the file's card answers,
/// in file order (oldest first). Each one must be for a review in the file,
/// of the same concept, and have an ID of its own (`AnswerOfUnknownReview`,
/// `DuplicateCardAnswer`). Files before version 5 have none.
pub fn import_with_history(
    text: &str,
) -> Result<(MapGraph, Vec<Review>, Vec<CardAnswer>), ImportError> {
    let header: Header = serde_json::from_str(text).map_err(ImportError::Syntax)?;
    if header.format.as_deref() != Some(FORMAT) {
        return Err(ImportError::NotAMap);
    }
    match header.version {
        Some(v) if v > VERSION => return Err(ImportError::NewerVersion(v)),
        Some(v) if v >= 1 => {}
        _ => return Err(ImportError::NotAMap),
    }
    let file: File = serde_json::from_str(text).map_err(ImportError::Syntax)?;
    let map = Map {
        id: file.map.id,
        name: file.map.name,
        created: file.map.created,
        updated: file.map.updated,
    };
    let nodes = file
        .concepts
        .into_iter()
        .map(|c| Node {
            id: c.id,
            map_id: map.id,
            title: c.title,
            notes: c.notes,
            reference: c.reference,
            key_points: c
                .key_points
                .into_iter()
                .map(|k| KeyPoint {
                    id: k.id,
                    text: k.text,
                    created: k.created,
                    updated: k.updated,
                })
                .collect(),
            reference_locked: c.reference_locked,
            color: c.color,
            x: c.x,
            y: c.y,
            created: c.created,
            updated: c.updated,
        })
        .collect();
    let edges = file
        .links
        .into_iter()
        .map(|l| Edge {
            id: l.id,
            map_id: map.id,
            from_node: l.prerequisite,
            to_node: l.dependent,
            kind: match l.kind {
                Kind::Requires => EdgeKind::Requires,
                Kind::Related => EdgeKind::Related,
            },
            created: l.created,
            updated: l.updated,
        })
        .collect();
    let graph = MapGraph::from_parts(map, nodes, edges).map_err(ImportError::Invalid)?;

    let mut seen = HashSet::new();
    let mut reviews = Vec::with_capacity(file.reviews.len());
    for r in file.reviews {
        if graph.node(r.concept).is_none() {
            return Err(ImportError::ReviewOfUnknownConcept(r.concept));
        }
        if !seen.insert(r.id) {
            return Err(ImportError::DuplicateReview(r.id));
        }
        reviews.push(Review {
            id: r.id,
            map_id: graph.map().id,
            node_id: r.concept,
            started: r.started,
            finished: r.finished,
            answer: r.answer,
            gave_up: r.gave_up,
            rating: r.rating.into(),
            marks: r
                .marks
                .into_iter()
                .map(|m| ReviewMark {
                    key_point_id: m.key_point,
                    text: m.text,
                    mark: m.mark.into(),
                    note: m.note,
                    mixed_up_with: m.mixed_up_with,
                })
                .collect(),
            created: r.created,
            updated: r.updated,
        });
    }

    let concept_of: HashMap<Uuid, Uuid> = reviews.iter().map(|r| (r.id, r.node_id)).collect();
    let mut seen = HashSet::new();
    let mut answers = Vec::with_capacity(file.card_answers.len());
    for a in file.card_answers {
        if concept_of.get(&a.review) != Some(&a.concept) {
            return Err(ImportError::AnswerOfUnknownReview(a.review));
        }
        if !seen.insert(a.id) {
            return Err(ImportError::DuplicateCardAnswer(a.id));
        }
        answers.push(CardAnswer {
            id: a.id,
            map_id: graph.map().id,
            node_id: a.concept,
            review_id: a.review,
            key_point_id: a.key_point,
            answer: a.answer,
            correct: a.correct,
            answered: a.answered,
            created: a.created,
        });
    }
    Ok((graph, reviews, answers))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::model::LinkError;
    use crate::review::Mark::{Covered, Missed, Wrong};

    /// Concepts a → b → c and a → c, with awkward notes and positions.
    fn sample() -> MapGraph {
        let mut g = MapGraph::new("Linear \"algebra\"");
        let a = g.add_node("Vectors", 12.5, -3.25);
        let b = g.add_node("Matrices, «basics»", 0.1, 1234.567);
        let c = g.add_node("Eigenvalues", -0.0, 1e-3);
        g.set_notes(a, "Line one\nLine two, with \"quotes\" and a tab\t.");
        g.set_reference(b, "A grid of numbers.\nIt represents a linear map.");
        g.add_key_point(b, "Rows × columns").unwrap();
        g.add_key_point(b, "Columns are \"images\" of the basis")
            .unwrap();
        g.set_reference_locked(b, true);
        g.set_color(b, Some(Tint::Teal));
        g.add_requires(a, b).unwrap();
        g.add_requires(b, c).unwrap();
        g.add_requires(a, c).unwrap();
        g
    }

    /// Exports the sample, lets `edit` change the JSON, and imports it.
    fn import_edited(edit: impl FnOnce(&mut Value)) -> Result<MapGraph, ImportError> {
        import_edited_from(&sample(), edit)
    }

    /// Like [`import_edited`], for another map.
    fn import_edited_from(
        graph: &MapGraph,
        edit: impl FnOnce(&mut Value),
    ) -> Result<MapGraph, ImportError> {
        let mut value: Value = serde_json::from_str(&export(graph)).unwrap();
        edit(&mut value);
        import(&value.to_string())
    }

    #[test]
    fn round_trip_is_lossless() {
        let g = sample();
        let back = import(&export(&g)).unwrap();
        assert_eq!(back, g);
    }

    #[test]
    fn empty_map_round_trips() {
        let g = MapGraph::new("Empty");
        assert_eq!(import(&export(&g)).unwrap(), g);
    }

    #[test]
    fn file_names_its_format_and_version() {
        let value: Value = serde_json::from_str(&export(&sample())).unwrap();
        assert_eq!(value["format"], "nella-map");
        assert_eq!(value["version"], 8);
        assert_eq!(value["concepts"][0]["reference_locked"], false);
        assert_eq!(value["concepts"][1]["reference_locked"], true);
        assert_eq!(value["links"][0]["kind"], "requires");
    }

    #[test]
    fn related_links_survive_the_round_trip() {
        let mut g = sample();
        let (a, b) = (g.nodes()[0].id, g.nodes()[1].id);
        // Vectors and Matrices are already joined by a requires-link.
        assert_eq!(g.add_related(a, b), Err(LinkError::AlreadyLinked));
        let d = g.add_node("Determinants", 5., 5.);
        let id = g.add_related(d, a).unwrap();
        let value: Value = serde_json::from_str(&export(&g)).unwrap();
        assert_eq!(value["links"][3]["kind"], "related");
        let back = import(&export(&g)).unwrap();
        assert_eq!(back, g);
        assert_eq!(back.related_edges().next().unwrap().id, id);
    }

    #[test]
    fn a_second_link_between_two_concepts_in_a_file_is_refused() {
        let mut g = sample();
        let d = g.add_node("Determinants", 5., 5.);
        let a = g.nodes()[0].id;
        g.add_related(d, a).unwrap();
        let result = import_edited_from(&g, |v| {
            // Copy the related link with its ends swapped and a new ID.
            let mut again = v["links"][3].clone();
            again["id"] = json!(Uuid::now_v7().to_string());
            let (from, to) = (again["prerequisite"].clone(), again["dependent"].clone());
            again["prerequisite"] = to;
            again["dependent"] = from;
            v["links"].as_array_mut().unwrap().push(again);
        });
        assert!(matches!(
            result,
            Err(ImportError::Invalid(LoadError::BadLink {
                reason: LinkError::AlreadyLinked,
                ..
            }))
        ));
    }

    #[test]
    fn text_that_is_not_json_is_refused() {
        assert!(matches!(
            import("title,requires"),
            Err(ImportError::Syntax(_))
        ));
    }

    #[test]
    fn other_json_is_not_a_map() {
        assert!(matches!(import("{}"), Err(ImportError::NotAMap)));
        assert!(matches!(
            import(r#"{"format": "something-else", "version": 1}"#),
            Err(ImportError::NotAMap)
        ));
        assert!(matches!(
            import(r#"{"format": "nella-map"}"#),
            Err(ImportError::NotAMap)
        ));
    }

    #[test]
    fn newer_version_is_refused_before_reading_the_rest() {
        let text = r#"{"format": "nella-map", "version": 9, "something": "new"}"#;
        assert!(matches!(import(text), Err(ImportError::NewerVersion(9))));
    }

    #[test]
    fn the_reference_lock_survives_the_round_trip() {
        let back = import(&export(&sample())).unwrap();
        let locked: Vec<bool> = back.nodes().iter().map(|n| n.reference_locked).collect();
        assert_eq!(locked, [false, true, false]);
    }

    #[test]
    fn colour_labels_survive_the_round_trip_by_name() {
        let value: Value = serde_json::from_str(&export(&sample())).unwrap();
        assert_eq!(value["concepts"][1]["color"], "teal");
        assert_eq!(value["concepts"][0]["color"], Value::Null);
        let back = import(&export(&sample())).unwrap();
        let colours: Vec<Option<Tint>> = back.nodes().iter().map(|n| n.color).collect();
        assert_eq!(colours, [None, Some(Tint::Teal), None]);
    }

    #[test]
    fn version_7_file_is_read_without_colours() {
        let g = import_edited(|v| {
            v["version"] = json!(7);
            for concept in v["concepts"].as_array_mut().unwrap() {
                concept.as_object_mut().unwrap().remove("color");
            }
        })
        .unwrap();
        assert!(g.nodes().iter().all(|n| n.color.is_none()));
    }

    #[test]
    fn an_unknown_colour_is_a_syntax_error() {
        let result = import_edited(|v| v["concepts"][0]["color"] = json!("beige"));
        assert!(matches!(result, Err(ImportError::Syntax(_))));
    }

    /// A file written before the locked reference: version 2, no such field.
    #[test]
    fn version_2_file_is_read_with_unlocked_references() {
        let g = import_edited(|v| {
            v["version"] = json!(2);
            for concept in v["concepts"].as_array_mut().unwrap() {
                concept.as_object_mut().unwrap().remove("reference_locked");
            }
        })
        .unwrap();
        assert!(g.nodes().iter().all(|n| !n.reference_locked));
        assert_eq!(g.nodes()[1].key_points.len(), 2);
        assert_eq!(
            g.nodes()[1].reference,
            "A grid of numbers.\nIt represents a linear map."
        );
    }

    #[test]
    fn key_points_keep_their_order_and_ids() {
        let g = sample();
        let back = import(&export(&g)).unwrap();
        assert_eq!(back.nodes()[1].key_points, g.nodes()[1].key_points);
        assert_eq!(back.nodes()[1].key_points.len(), 2);
    }

    /// A file written before references existed: version 1, no such fields.
    #[test]
    fn version_1_file_is_read_with_empty_references() {
        let g = import_edited(|v| {
            v["version"] = json!(1);
            for concept in v["concepts"].as_array_mut().unwrap() {
                let concept = concept.as_object_mut().unwrap();
                concept.remove("reference");
                concept.remove("key_points");
            }
        })
        .unwrap();
        assert_eq!(g.nodes().len(), 3);
        assert!(g.nodes().iter().all(|n| n.reference.is_empty()));
        assert!(g.nodes().iter().all(|n| n.key_points.is_empty()));
        assert_eq!(g.nodes()[0].title, "Vectors");
    }

    #[test]
    fn repeated_key_point_id_is_refused() {
        let result = import_edited(|v| {
            let first = v["concepts"][1]["key_points"][0]["id"].clone();
            v["concepts"][1]["key_points"][1]["id"] = first;
        });
        assert!(matches!(
            result,
            Err(ImportError::Invalid(LoadError::DuplicateId(_)))
        ));
    }

    #[test]
    fn missing_field_is_a_syntax_error() {
        let result = import_edited(|v| {
            v["concepts"][0].as_object_mut().unwrap().remove("title");
        });
        assert!(matches!(result, Err(ImportError::Syntax(_))));
    }

    #[test]
    fn cycle_is_refused() {
        let result = import_edited(|v| {
            let (a, c) = (
                v["concepts"][0]["id"].clone(),
                v["concepts"][2]["id"].clone(),
            );
            v["links"].as_array_mut().unwrap().push(json!({
                "id": Uuid::now_v7(),
                "kind": "requires",
                "prerequisite": c,
                "dependent": a,
                "created": 0,
                "updated": 0,
            }));
        });
        assert!(matches!(
            result,
            Err(ImportError::Invalid(LoadError::BadLink {
                reason: LinkError::WouldCreateCycle,
                ..
            }))
        ));
    }

    #[test]
    fn link_to_a_missing_concept_is_refused() {
        let result = import_edited(|v| {
            v["concepts"].as_array_mut().unwrap().remove(2);
        });
        assert!(matches!(
            result,
            Err(ImportError::Invalid(LoadError::BadLink {
                reason: LinkError::UnknownNode(_),
                ..
            }))
        ));
    }

    #[test]
    fn duplicate_ids_are_refused() {
        let result = import_edited(|v| {
            v["concepts"][1]["id"] = v["concepts"][0]["id"].clone();
        });
        assert!(matches!(
            result,
            Err(ImportError::Invalid(LoadError::DuplicateId(_)))
        ));
    }

    /// Two reviews of "Matrices" (two key points) in `sample()`, the second
    /// a give-up with nothing written.
    fn sample_reviews(g: &MapGraph) -> Vec<Review> {
        let node = &g.nodes()[1];
        let mut first = Review::new(
            node,
            1,
            "A grid.\nRows × columns",
            false,
            &[Covered, Wrong],
            Rating::Again,
        )
        .unwrap()
        .with_notes(&[None, Some("thought it was columns × rows".into())])
        .unwrap()
        .with_mixed_up_with(&[None, Some(g.nodes()[0].id)])
        .unwrap();
        first.finished = 1_000;
        let mut second =
            Review::new(node, 2_000, "", true, &[Missed, Missed], Rating::Again).unwrap();
        second.finished = 3_000;
        vec![first, second]
    }

    #[test]
    fn reviews_round_trip_oldest_first() {
        let g = sample();
        let reviews = sample_reviews(&g);
        // Given newest first, as the database returns them.
        let given: Vec<Review> = reviews.iter().rev().cloned().collect();
        let (back, got) = import_with_reviews(&export_with_reviews(&g, &given)).unwrap();
        assert_eq!(back, g);
        assert_eq!(got, reviews);
    }

    #[test]
    fn review_fields_are_written_by_name() {
        let g = sample();
        let reviews = sample_reviews(&g);
        let value: Value = serde_json::from_str(&export_with_reviews(&g, &reviews)).unwrap();
        let first = &value["reviews"][0];
        assert_eq!(first["concept"], json!(g.nodes()[1].id));
        assert_eq!(first["rating"], "again");
        assert_eq!(first["gave_up"], false);
        assert_eq!(first["marks"][0]["mark"], "covered");
        assert_eq!(first["marks"][1]["mark"], "wrong");
        assert_eq!(
            first["marks"][1]["text"],
            "Columns are \"images\" of the basis"
        );
        assert_eq!(value["reviews"][1]["gave_up"], true);
        // Only a mark with a note has the field.
        assert_eq!(first["marks"][1]["note"], "thought it was columns × rows");
        assert!(first["marks"][0].get("note").is_none());
        assert_eq!(first["marks"][1]["mixed_up_with"], json!(g.nodes()[0].id));
        assert!(first["marks"][0].get("mixed_up_with").is_none());
    }

    /// A file written before related links on marks: version 6, no
    /// `mixed_up_with` on any mark.
    #[test]
    fn version_6_file_is_read_without_mixed_up_with() {
        let g = sample();
        let mut value: Value =
            serde_json::from_str(&export_with_reviews(&g, &sample_reviews(&g))).unwrap();
        value["version"] = json!(6);
        for review in value["reviews"].as_array_mut().unwrap() {
            for mark in review["marks"].as_array_mut().unwrap() {
                mark.as_object_mut().unwrap().remove("mixed_up_with");
            }
        }
        let (_, reviews) = import_with_reviews(&value.to_string()).unwrap();
        assert!(
            reviews
                .iter()
                .flat_map(|r| &r.marks)
                .all(|m| m.mixed_up_with.is_none())
        );
        // The notes are still there.
        assert_eq!(
            reviews[0].marks[1].note.as_deref(),
            Some("thought it was columns × rows")
        );
    }

    /// A file written before notes: version 4, no `note` on any mark.
    #[test]
    fn version_4_file_is_read_without_notes() {
        let g = sample();
        let mut value: Value =
            serde_json::from_str(&export_with_reviews(&g, &sample_reviews(&g))).unwrap();
        value["version"] = json!(4);
        for review in value["reviews"].as_array_mut().unwrap() {
            for mark in review["marks"].as_array_mut().unwrap() {
                mark.as_object_mut().unwrap().remove("note");
            }
        }
        let (_, reviews) = import_with_reviews(&value.to_string()).unwrap();
        assert!(
            reviews
                .iter()
                .flat_map(|r| &r.marks)
                .all(|m| m.note.is_none())
        );
    }

    #[test]
    fn plain_export_has_no_reviews_and_import_drops_them() {
        let g = sample();
        let value: Value = serde_json::from_str(&export(&g)).unwrap();
        assert_eq!(value["reviews"], json!([]));
        let with = export_with_reviews(&g, &sample_reviews(&g));
        assert_eq!(import(&with).unwrap(), g);
    }

    #[test]
    fn reviews_of_other_maps_or_deleted_concepts_are_not_exported() {
        let mut g = sample();
        let mut reviews = sample_reviews(&g);
        // A review of a concept that was deleted afterwards.
        let gone = g.add_node("Gone", 0., 0.);
        g.add_key_point(gone, "x").unwrap();
        let gone_review = Review::new(
            g.node(gone).unwrap(),
            1,
            "a",
            false,
            &[Covered],
            Rating::Good,
        )
        .unwrap();
        reviews.push(gone_review);
        g.remove_node(gone);
        // A review of another map.
        let mut other = reviews[0].clone();
        other.id = Uuid::now_v7();
        other.map_id = Uuid::now_v7();
        reviews.push(other);

        let (_, got) = import_with_reviews(&export_with_reviews(&g, &reviews)).unwrap();
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|r| r.node_id == g.nodes()[1].id));
    }

    /// A file written before reviews were in the format: version 3, no
    /// `reviews` field.
    #[test]
    fn version_3_file_is_read_without_reviews() {
        let g = sample();
        let mut value: Value = serde_json::from_str(&export(&g)).unwrap();
        value["version"] = json!(3);
        value.as_object_mut().unwrap().remove("reviews");
        let (back, reviews) = import_with_reviews(&value.to_string()).unwrap();
        assert_eq!(back, g);
        assert!(reviews.is_empty());
    }

    /// The card the first sample review's ⚠ mark makes, and two answers.
    fn sample_answers(g: &MapGraph, reviews: &[Review]) -> Vec<CardAnswer> {
        let card = crate::card::cards(g, reviews, &[]).pop().unwrap();
        let mut first = CardAnswer::new(&card, "because \"rows\"", false);
        first.answered = 5_000;
        let mut second = CardAnswer::new(&card, "columns", true);
        second.answered = 9_000;
        vec![first, second]
    }

    #[test]
    fn card_answers_round_trip_oldest_first() {
        let g = sample();
        let reviews = sample_reviews(&g);
        let answers = sample_answers(&g, &reviews);
        // Given newest first, as the database returns them.
        let given: Vec<CardAnswer> = answers.iter().rev().cloned().collect();
        let text = export_with_history(&g, &reviews, &given);
        let (back, got_reviews, got_answers) = import_with_history(&text).unwrap();
        assert_eq!(back, g);
        assert_eq!(got_reviews, reviews);
        assert_eq!(got_answers, answers);
    }

    #[test]
    fn card_answer_fields_are_written_by_name() {
        let g = sample();
        let reviews = sample_reviews(&g);
        let answers = sample_answers(&g, &reviews);
        let value: Value =
            serde_json::from_str(&export_with_history(&g, &reviews, &answers)).unwrap();
        let first = &value["card_answers"][0];
        assert_eq!(first["review"], json!(reviews[0].id));
        assert_eq!(first["concept"], json!(g.nodes()[1].id));
        assert_eq!(first["key_point"], json!(g.nodes()[1].key_points[1].id));
        assert_eq!(first["correct"], false);
        assert_eq!(first["answer"], "because \"rows\"");
        assert_eq!(value["card_answers"][1]["correct"], true);
    }

    #[test]
    fn plain_exports_have_no_card_answers_and_import_with_reviews_drops_them() {
        let g = sample();
        let reviews = sample_reviews(&g);
        let value: Value = serde_json::from_str(&export_with_reviews(&g, &reviews)).unwrap();
        assert_eq!(value["card_answers"], json!([]));
        let with = export_with_history(&g, &reviews, &sample_answers(&g, &reviews));
        let (back, got) = import_with_reviews(&with).unwrap();
        assert_eq!(back, g);
        assert_eq!(got, reviews);
    }

    #[test]
    fn answers_of_other_maps_or_of_reviews_not_written_are_not_exported() {
        let g = sample();
        let reviews = sample_reviews(&g);
        let mut answers = sample_answers(&g, &reviews);
        answers[0].map_id = Uuid::now_v7();
        answers[1].review_id = Uuid::now_v7();
        let (_, _, got) =
            import_with_history(&export_with_history(&g, &reviews, &answers)).unwrap();
        assert!(got.is_empty());
    }

    /// A file written before card answers: version 4, no `card_answers`.
    #[test]
    fn version_4_file_is_read_without_card_answers() {
        let g = sample();
        let reviews = sample_reviews(&g);
        let mut value: Value = serde_json::from_str(&export_with_history(
            &g,
            &reviews,
            &sample_answers(&g, &reviews),
        ))
        .unwrap();
        value["version"] = json!(4);
        value.as_object_mut().unwrap().remove("card_answers");
        let (_, got_reviews, answers) = import_with_history(&value.to_string()).unwrap();
        assert_eq!(got_reviews, reviews);
        assert!(answers.is_empty());
    }

    #[test]
    fn an_answer_for_an_unknown_review_is_refused() {
        let g = sample();
        let reviews = sample_reviews(&g);
        let mut value: Value = serde_json::from_str(&export_with_history(
            &g,
            &reviews,
            &sample_answers(&g, &reviews),
        ))
        .unwrap();
        let stranger = Uuid::now_v7();
        value["card_answers"][0]["review"] = json!(stranger);
        assert!(matches!(
            import_with_history(&value.to_string()),
            Err(ImportError::AnswerOfUnknownReview(id)) if id == stranger
        ));
    }

    #[test]
    fn an_answer_naming_another_concept_than_its_review_is_refused() {
        let g = sample();
        let reviews = sample_reviews(&g);
        let mut value: Value = serde_json::from_str(&export_with_history(
            &g,
            &reviews,
            &sample_answers(&g, &reviews),
        ))
        .unwrap();
        value["card_answers"][0]["concept"] = json!(g.nodes()[0].id);
        assert!(matches!(
            import_with_history(&value.to_string()),
            Err(ImportError::AnswerOfUnknownReview(_))
        ));
    }

    #[test]
    fn two_answers_with_one_id_are_refused() {
        let g = sample();
        let reviews = sample_reviews(&g);
        let mut value: Value = serde_json::from_str(&export_with_history(
            &g,
            &reviews,
            &sample_answers(&g, &reviews),
        ))
        .unwrap();
        value["card_answers"][1]["id"] = value["card_answers"][0]["id"].clone();
        assert!(matches!(
            import_with_history(&value.to_string()),
            Err(ImportError::DuplicateCardAnswer(_))
        ));
    }

    #[test]
    fn review_of_an_unknown_concept_is_refused() {
        let g = sample();
        let mut value: Value =
            serde_json::from_str(&export_with_reviews(&g, &sample_reviews(&g))).unwrap();
        let stranger = Uuid::now_v7();
        value["reviews"][0]["concept"] = json!(stranger);
        assert!(matches!(
            import_with_reviews(&value.to_string()),
            Err(ImportError::ReviewOfUnknownConcept(id)) if id == stranger
        ));
    }

    #[test]
    fn two_reviews_with_one_id_are_refused() {
        let g = sample();
        let mut value: Value =
            serde_json::from_str(&export_with_reviews(&g, &sample_reviews(&g))).unwrap();
        value["reviews"][1]["id"] = value["reviews"][0]["id"].clone();
        assert!(matches!(
            import_with_reviews(&value.to_string()),
            Err(ImportError::DuplicateReview(_))
        ));
    }

    #[test]
    fn unknown_rating_or_mark_is_a_syntax_error() {
        let g = sample();
        let text = export_with_reviews(&g, &sample_reviews(&g));
        let mut value: Value = serde_json::from_str(&text).unwrap();
        value["reviews"][0]["rating"] = json!("perfect");
        assert!(matches!(
            import_with_reviews(&value.to_string()),
            Err(ImportError::Syntax(_))
        ));
        let mut value: Value = serde_json::from_str(&text).unwrap();
        value["reviews"][0]["marks"][0]["mark"] = json!("maybe");
        assert!(matches!(
            import_with_reviews(&value.to_string()),
            Err(ImportError::Syntax(_))
        ));
    }
}
