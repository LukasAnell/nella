//! nella's own file format. Lossless (IDs, positions, timestamps), so it is
//! also the backup format. Files carry a format name and version; a file
//! from a newer nella is refused rather than half-read.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::{Edge, EdgeKind, KeyPoint, LoadError, Map, MapGraph, Millis, Node};

/// The `format` field of every nella map file.
const FORMAT: &str = "nella-map";
/// The file version this build writes, and the newest it reads. Version 2
/// added each concept's `reference` and `key_points`; version 1 files are
/// still read, with those left empty. Version 3 added `reference_locked`;
/// older files are read with every reference unlocked.
const VERSION: u32 = 3;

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
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Syntax(e) => Some(e),
            Self::Invalid(e) => Some(e),
            Self::NotAMap | Self::NewerVersion(_) => None,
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

/// An edge; it belongs to the file's map.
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
}

/// The map as a pretty-printed JSON file.
pub fn export(graph: &MapGraph) -> String {
    let map = graph.map();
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
                },
                prerequisite: e.from_node,
                dependent: e.to_node,
                created: e.created,
                updated: e.updated,
            })
            .collect(),
    };
    let mut text =
        serde_json::to_string_pretty(&file).expect("strings, numbers and IDs always serialize");
    text.push('\n');
    text
}

/// Reads a file written by [`export`], with the IDs it contains. The map is
/// checked like one loaded from the database (`MapGraph::from_parts`).
pub fn import(text: &str) -> Result<MapGraph, ImportError> {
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
            },
            created: l.created,
            updated: l.updated,
        })
        .collect();
    MapGraph::from_parts(map, nodes, edges).map_err(ImportError::Invalid)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::model::LinkError;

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
        g.add_requires(a, b).unwrap();
        g.add_requires(b, c).unwrap();
        g.add_requires(a, c).unwrap();
        g
    }

    /// Exports the sample, lets `edit` change the JSON, and imports it.
    fn import_edited(edit: impl FnOnce(&mut Value)) -> Result<MapGraph, ImportError> {
        let mut value: Value = serde_json::from_str(&export(&sample())).unwrap();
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
        assert_eq!(value["version"], 3);
        assert_eq!(value["concepts"][0]["reference_locked"], false);
        assert_eq!(value["concepts"][1]["reference_locked"], true);
        assert_eq!(value["links"][0]["kind"], "requires");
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
        let text = r#"{"format": "nella-map", "version": 4, "something": "new"}"#;
        assert!(matches!(import(text), Err(ImportError::NewerVersion(4))));
    }

    #[test]
    fn the_reference_lock_survives_the_round_trip() {
        let back = import(&export(&sample())).unwrap();
        let locked: Vec<bool> = back.nodes().iter().map(|n| n.reference_locked).collect();
        assert_eq!(locked, [false, true, false]);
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
}
