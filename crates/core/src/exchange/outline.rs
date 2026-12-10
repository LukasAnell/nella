//! Markdown outline import: each list item is a concept, and an item's
//! nested items are its prerequisites. A title used more than once is one
//! concept, so an outline can share a prerequisite between parents. Other
//! lines (headings, text, code blocks) are skipped; a heading starts a new
//! list. Like CSV, the map gets new IDs and an automatic layout.

use std::collections::HashMap;
use std::fmt;

use uuid::Uuid;

use super::arrange;
use crate::model::{LinkError, MapGraph};

/// Why an outline couldn't be imported. Lines count from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// No line is a list item with a title.
    NoListItems,
    /// `title` is nested under itself.
    RequiresItself { line: usize, title: String },
    /// `title` nested under `parent` would close a cycle (`parent` is
    /// already among its prerequisites).
    Cycle {
        line: usize,
        title: String,
        parent: String,
    },
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoListItems => write!(
                f,
                "there are no list items (lines starting with -, *, + or 1.) in this file"
            ),
            Self::RequiresItself { line, title } => {
                write!(f, "line {line}: \"{title}\" is listed under itself")
            }
            Self::Cycle {
                line,
                title,
                parent,
            } => write!(
                f,
                "line {line}: \"{title}\" under \"{parent}\" would make a cycle"
            ),
        }
    }
}

impl std::error::Error for ImportError {}

/// Columns a tab advances to the next multiple of.
const TAB: usize = 4;

/// A list item's indent (in columns) and title, or `None` if the line isn't
/// a list item. Markers: `-`, `*`, `+`, or up to 9 digits and `.` or `)`,
/// followed by a space, a tab or the end of the line. A task box (`[ ]`,
/// `[x]`) before the title is dropped.
fn list_item(line: &str) -> Option<(usize, &str)> {
    let rest = line.trim_start_matches([' ', '\t']);
    let indent = line[..line.len() - rest.len()].chars().fold(0, |col, c| {
        if c == '\t' {
            col + TAB - col % TAB
        } else {
            col + 1
        }
    });
    let after = match rest.strip_prefix(['-', '*', '+']) {
        Some(after) => after,
        None => {
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if !(1..=9).contains(&digits) {
                return None;
            }
            rest[digits..].strip_prefix(['.', ')'])?
        }
    };
    if !(after.is_empty() || after.starts_with([' ', '\t'])) {
        return None;
    }
    let mut title = after.trim();
    for task in ["[ ]", "[x]", "[X]"] {
        if let Some(t) = title.strip_prefix(task) {
            title = t.trim_start();
            break;
        }
    }
    Some((indent, title))
}

/// An ATX heading: 1 to 6 `#`, then a space, a tab or the end of the line.
fn is_heading(trimmed: &str) -> bool {
    let hashes = trimmed.len() - trimmed.trim_start_matches('#').len();
    (1..=6).contains(&hashes) && {
        let after = &trimmed[hashes..];
        after.is_empty() || after.starts_with([' ', '\t'])
    }
}

/// Reads a Markdown outline as a new map called `name`.
pub fn import(text: &str, name: impl Into<String>) -> Result<MapGraph, ImportError> {
    let mut graph = MapGraph::new(name);
    let mut ids: HashMap<String, Uuid> = HashMap::new();
    // The items the next one may be nested under: indent, ID and title.
    let mut parents: Vec<(usize, Uuid, String)> = Vec::new();
    let mut in_code = false;
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        if is_heading(trimmed) {
            parents.clear();
            continue;
        }
        let Some((indent, title)) = list_item(line) else {
            continue;
        };
        if title.is_empty() {
            continue;
        }
        let id = *ids
            .entry(title.to_string())
            .or_insert_with(|| graph.add_node(title, 0., 0.));
        while parents.last().is_some_and(|&(i, ..)| i >= indent) {
            parents.pop();
        }
        if let Some((_, parent, parent_title)) = parents.last() {
            match graph.add_requires(id, *parent) {
                Ok(_) | Err(LinkError::AlreadyLinked) => {}
                Err(LinkError::SameNode) => {
                    return Err(ImportError::RequiresItself {
                        line: number,
                        title: title.to_string(),
                    });
                }
                Err(LinkError::WouldCreateCycle) => {
                    return Err(ImportError::Cycle {
                        line: number,
                        title: title.to_string(),
                        parent: parent_title.clone(),
                    });
                }
                Err(LinkError::UnknownNode(_)) => {
                    unreachable!("both concepts are in the map")
                }
            }
        }
        parents.push((indent, id, title.to_string()));
    }
    if graph.nodes().is_empty() {
        return Err(ImportError::NoListItems);
    }
    arrange(&mut graph);
    Ok(graph)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(g: &MapGraph) -> Vec<&str> {
        g.nodes().iter().map(|n| n.title.as_str()).collect()
    }

    /// Links as sorted `(prerequisite, dependent)` title pairs.
    fn links(g: &MapGraph) -> Vec<(&str, &str)> {
        let title = |id| g.node(id).unwrap().title.as_str();
        let mut links: Vec<_> = g
            .edges()
            .iter()
            .map(|e| (title(e.from_node), title(e.to_node)))
            .collect();
        links.sort();
        links
    }

    fn sorted<'a>(mut pairs: Vec<(&'a str, &'a str)>) -> Vec<(&'a str, &'a str)> {
        pairs.sort();
        pairs
    }

    #[test]
    fn nested_items_are_prerequisites_and_repeats_are_one_concept() {
        let text =
            "- Eigenvalues\n  - Determinants\n    - Matrices\n      - Vectors\n  - Matrices\n";
        let g = import(text, "Linear algebra").unwrap();
        assert_eq!(g.map().name, "Linear algebra");
        assert_eq!(
            titles(&g),
            ["Eigenvalues", "Determinants", "Matrices", "Vectors"]
        );
        assert_eq!(
            links(&g),
            sorted(vec![
                ("Determinants", "Eigenvalues"),
                ("Matrices", "Determinants"),
                ("Vectors", "Matrices"),
                ("Matrices", "Eigenvalues"),
            ])
        );
    }

    #[test]
    fn going_back_out_attaches_to_the_right_parent() {
        let g = import("- A\n  - B\n    - C\n  - D\n- E\n  - F\n", "x").unwrap();
        assert_eq!(
            links(&g),
            sorted(vec![("B", "A"), ("C", "B"), ("D", "A"), ("F", "E")])
        );
    }

    #[test]
    fn all_markers_tabs_and_an_indented_list_work() {
        let g = import("  * A\n  \t1. B\n  \t\t+ C\n  2) D\n", "x").unwrap();
        assert_eq!(titles(&g), ["A", "B", "C", "D"]);
        assert_eq!(links(&g), sorted(vec![("B", "A"), ("C", "B")]));
    }

    #[test]
    fn other_lines_are_skipped_and_a_heading_starts_a_new_list() {
        let text = "# Notes\nSome text.\n- A\n  more text\n  - B\n\n## Next\n  - C\n#hashtag\n";
        let g = import(text, "x").unwrap();
        assert_eq!(titles(&g), ["A", "B", "C"]);
        assert_eq!(links(&g), vec![("B", "A")]);
    }

    #[test]
    fn code_blocks_are_skipped() {
        let g = import(
            "```\n- not a concept\n```\n~~~\n- nor this\n~~~\n- A\n",
            "x",
        )
        .unwrap();
        assert_eq!(titles(&g), ["A"]);
    }

    #[test]
    fn task_boxes_and_empty_items_are_dropped() {
        let g = import("- [ ] A\n  - [x] B\n  - \n-not an item\n", "x").unwrap();
        assert_eq!(titles(&g), ["A", "B"]);
        assert_eq!(links(&g), vec![("B", "A")]);
    }

    #[test]
    fn windows_line_endings_work() {
        let g = import("- A\r\n  - B\r\n", "x").unwrap();
        assert_eq!(links(&g), vec![("B", "A")]);
    }

    #[test]
    fn imported_map_is_laid_out() {
        let g = import("- A\n  - B\n    - C\n", "x").unwrap();
        for e in g.edges() {
            let (a, b) = (g.node(e.from_node).unwrap(), g.node(e.to_node).unwrap());
            assert!(a.y < b.y, "{} should be above {}", a.title, b.title);
        }
    }

    #[test]
    fn no_list_items_is_an_error() {
        assert_eq!(
            import("# Just a heading\nand text\n", "x"),
            Err(ImportError::NoListItems)
        );
    }

    #[test]
    fn item_under_itself_is_refused() {
        assert_eq!(
            import("- A\n  - A\n", "x"),
            Err(ImportError::RequiresItself {
                line: 2,
                title: "A".to_string()
            })
        );
    }

    #[test]
    fn loop_is_refused() {
        assert_eq!(
            import("- A\n  - B\n- B\n  - A\n", "x"),
            Err(ImportError::Cycle {
                line: 4,
                title: "A".to_string(),
                parent: "B".to_string()
            })
        );
    }
}
