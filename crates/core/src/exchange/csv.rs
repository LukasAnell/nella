//! CSV: one row per concept with the columns `title,requires,notes`, where
//! `requires` lists the titles of the concept's prerequisites, separated by
//! `;`. Easy to write in a spreadsheet, but not lossless: IDs, positions and
//! timestamps aren't kept, so an imported map gets new IDs and an automatic
//! layout. As titles name concepts, they must be unique, not empty, and
//! free of `;`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

use uuid::Uuid;

use super::arrange;
use crate::model::{LinkError, MapGraph};

/// The columns [`export`] writes. [`import`] needs `title`; the others are
/// optional, in any order, and other columns are ignored.
const COLUMNS: [&str; 3] = ["title", "requires", "notes"];
/// Separates the titles in the `requires` column.
const SEPARATOR: char = ';';

/// Why a CSV file couldn't be imported. `line` is the line its row starts
/// on, counting the header as line 1.
#[derive(Debug)]
pub enum ImportError {
    /// The text isn't valid CSV.
    Syntax(::csv::Error),
    /// The first line has no `title` column.
    NoTitleColumn,
    /// A row has an empty title (but other cells filled).
    NoTitle { line: u64 },
    /// These titles name more than one row; sorted.
    DuplicateTitles(Vec<String>),
    /// `title` requires `requires`, which no row has as its title.
    UnknownRequirement {
        line: u64,
        title: String,
        requires: String,
    },
    /// `title` lists itself in `requires`.
    RequiresItself { line: u64, title: String },
    /// `title` requiring `requires` would close a cycle.
    Cycle {
        line: u64,
        title: String,
        requires: String,
    },
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(e) => write!(f, "this isn't valid CSV ({e})"),
            Self::NoTitleColumn => write!(
                f,
                "the first line must name the columns, e.g. \"title,requires,notes\" \
                 (comma-separated), and there is no \"title\" column"
            ),
            Self::NoTitle { line } => write!(f, "line {line} has no title"),
            Self::DuplicateTitles(titles) => write!(
                f,
                "these titles are used for more than one concept: {}",
                quoted(titles)
            ),
            Self::UnknownRequirement {
                line,
                title,
                requires,
            } => write!(
                f,
                "line {line}: \"{title}\" requires \"{requires}\", but no row has that title"
            ),
            Self::RequiresItself { line, title } => {
                write!(f, "line {line}: \"{title}\" requires itself")
            }
            Self::Cycle {
                line,
                title,
                requires,
            } => write!(
                f,
                "line {line}: \"{title}\" requiring \"{requires}\" would make a cycle"
            ),
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Syntax(e) => Some(e),
            _ => None,
        }
    }
}

/// Why a map can't be written as CSV (titles are how rows refer to each
/// other, so they must work as names). JSON has none of these limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    /// A concept's title is empty or only spaces.
    EmptyTitle,
    /// These titles contain the `;` that separates requirements; sorted.
    SemicolonInTitle(Vec<String>),
    /// These titles name more than one concept; sorted.
    DuplicateTitles(Vec<String>),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyTitle => write!(f, "a concept has no title"),
            Self::SemicolonInTitle(titles) => {
                write!(f, "these titles contain \";\": {}", quoted(titles))
            }
            Self::DuplicateTitles(titles) => write!(
                f,
                "these titles are used for more than one concept: {}",
                quoted(titles)
            ),
        }?;
        write!(
            f,
            ". CSV refers to concepts by title; export as JSON instead"
        )
    }
}

impl std::error::Error for ExportError {}

/// `"a", "b"`
fn quoted(titles: &[String]) -> String {
    titles
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The titles that occur more than once, sorted.
fn duplicates<'a>(titles: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut twice = BTreeSet::new();
    for title in titles {
        if !seen.insert(title) {
            twice.insert(title.to_string());
        }
    }
    twice.into_iter().collect()
}

/// The map as CSV: a header line, then one row per concept in map order.
/// A concept's prerequisites are listed in link order, separated by "; ".
pub fn export(graph: &MapGraph) -> Result<String, ExportError> {
    let titles = || graph.nodes().iter().map(|n| n.title.trim());
    if titles().any(str::is_empty) {
        return Err(ExportError::EmptyTitle);
    }
    let with_separator: BTreeSet<String> = titles()
        .filter(|t| t.contains(SEPARATOR))
        .map(String::from)
        .collect();
    if !with_separator.is_empty() {
        return Err(ExportError::SemicolonInTitle(
            with_separator.into_iter().collect(),
        ));
    }
    let twice = duplicates(titles());
    if !twice.is_empty() {
        return Err(ExportError::DuplicateTitles(twice));
    }

    let title_of: HashMap<Uuid, &str> = graph
        .nodes()
        .iter()
        .map(|n| (n.id, n.title.trim()))
        .collect();
    let mut requires: HashMap<Uuid, Vec<&str>> = HashMap::new();
    for e in graph.requires_edges() {
        requires
            .entry(e.to_node)
            .or_default()
            .push(title_of[&e.from_node]);
    }
    const IN_MEMORY: &str = "writing CSV to memory can't fail";
    let mut writer = ::csv::Writer::from_writer(Vec::new());
    writer.write_record(COLUMNS).expect(IN_MEMORY);
    for n in graph.nodes() {
        // `SEPARATOR` and a space, for readability; import trims it.
        let required = requires
            .get(&n.id)
            .map(|r| r.join("; "))
            .unwrap_or_default();
        writer
            .write_record([n.title.trim(), required.as_str(), n.notes.as_str()])
            .expect(IN_MEMORY);
    }
    let bytes = writer.into_inner().expect(IN_MEMORY);
    Ok(String::from_utf8(bytes).expect("CSV written from strings is UTF-8"))
}

/// One concept read from the file.
struct Row {
    line: u64,
    title: String,
    requires: Vec<String>,
    notes: String,
}

/// Reads CSV as a new map called `name`, with new IDs, laid out
/// automatically. Titles, requirements and notes are trimmed; blank rows are
/// skipped; a requirement listed twice counts once. Rows may require rows
/// further down.
pub fn import(text: &str, name: impl Into<String>) -> Result<MapGraph, ImportError> {
    // Spreadsheets often start UTF-8 files with a byte order mark.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = ::csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(text.as_bytes());
    let header = reader.headers().map_err(ImportError::Syntax)?.clone();
    let column = |name: &str| {
        header
            .iter()
            .position(|h| h.trim().eq_ignore_ascii_case(name))
    };
    let title_column = column("title").ok_or(ImportError::NoTitleColumn)?;
    let (requires_column, notes_column) = (column("requires"), column("notes"));

    let mut rows = Vec::new();
    for record in reader.records() {
        let record = record.map_err(ImportError::Syntax)?;
        let line = record.position().map_or(0, |p| p.line());
        let cell = |column: Option<usize>| column.and_then(|c| record.get(c)).unwrap_or("").trim();
        let title = cell(Some(title_column));
        if title.is_empty() {
            if record.iter().all(|c| c.trim().is_empty()) {
                continue;
            }
            return Err(ImportError::NoTitle { line });
        }
        rows.push(Row {
            line,
            title: title.to_string(),
            requires: cell(requires_column)
                .split(SEPARATOR)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(String::from)
                .collect(),
            notes: cell(notes_column).to_string(),
        });
    }
    let twice = duplicates(rows.iter().map(|r| r.title.as_str()));
    if !twice.is_empty() {
        return Err(ImportError::DuplicateTitles(twice));
    }

    let mut graph = MapGraph::new(name);
    let mut ids: HashMap<&str, Uuid> = HashMap::new();
    for row in &rows {
        let id = graph.add_node(row.title.clone(), 0., 0.);
        if !row.notes.is_empty() {
            graph.set_notes(id, row.notes.clone());
        }
        ids.insert(&row.title, id);
    }
    for row in &rows {
        let dependent = ids[row.title.as_str()];
        for requires in &row.requires {
            let unknown = || ImportError::UnknownRequirement {
                line: row.line,
                title: row.title.clone(),
                requires: requires.clone(),
            };
            let prerequisite = *ids.get(requires.as_str()).ok_or_else(unknown)?;
            match graph.add_requires(prerequisite, dependent) {
                Ok(_) | Err(LinkError::AlreadyLinked) => {}
                Err(LinkError::SameNode) => {
                    return Err(ImportError::RequiresItself {
                        line: row.line,
                        title: row.title.clone(),
                    });
                }
                Err(LinkError::WouldCreateCycle) => {
                    return Err(ImportError::Cycle {
                        line: row.line,
                        title: row.title.clone(),
                        requires: requires.clone(),
                    });
                }
                Err(LinkError::UnknownNode(_)) => return Err(unknown()),
            }
        }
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

    /// Links as `(prerequisite title, dependent title)`, sorted.
    fn links(g: &MapGraph) -> Vec<(String, String)> {
        let title = |id| g.node(id).unwrap().title.clone();
        let mut links: Vec<_> = g
            .edges()
            .iter()
            .map(|e| (title(e.from_node), title(e.to_node)))
            .collect();
        links.sort();
        links
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut pairs: Vec<_> = list
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        pairs.sort();
        pairs
    }

    fn notes<'a>(g: &'a MapGraph, title: &str) -> &'a str {
        &g.nodes().iter().find(|n| n.title == title).unwrap().notes
    }

    /// Vectors → Matrices → Eigenvalues, Vectors → Eigenvalues, and an
    /// unlinked concept; titles and notes with commas, quotes and newlines.
    fn sample() -> MapGraph {
        let mut g = MapGraph::new("Sample");
        let a = g.add_node("Vectors", 0., 0.);
        let b = g.add_node("Matrices, basics", 0., 0.);
        let c = g.add_node("Eigen \"values\"", 0., 0.);
        g.add_node("Notation", 0., 0.);
        g.set_notes(a, "Line one\nLine two, with \"quotes\"");
        g.add_requires(a, b).unwrap();
        g.add_requires(b, c).unwrap();
        g.add_requires(a, c).unwrap();
        g
    }

    #[test]
    fn round_trip_keeps_titles_notes_and_links() {
        let g = sample();
        let text = export(&g).unwrap();
        assert_eq!(text.lines().next(), Some("title,requires,notes"));
        let back = import(&text, "Back").unwrap();
        assert_eq!(back.map().name, "Back");
        assert_eq!(titles(&back), titles(&g));
        assert_eq!(links(&back), links(&g));
        assert_eq!(notes(&back, "Vectors"), notes(&g, "Vectors"));
        assert_ne!(back.map().id, g.map().id);
    }

    #[test]
    fn imported_map_is_laid_out() {
        let g = import(&export(&sample()).unwrap(), "Back").unwrap();
        for e in g.edges() {
            let (a, b) = (g.node(e.from_node).unwrap(), g.node(e.to_node).unwrap());
            assert!(a.y < b.y, "{} should be above {}", a.title, b.title);
        }
    }

    #[test]
    fn hand_written_file_is_read_leniently() {
        let text = "\u{feff}Notes , TITLE,Requires,Chapter\n\
                    First thing,  Vectors ,,1\n\
                    ,Matrices,Vectors;\n\
                    ,Determinants, Matrices ; Vectors;Matrices\n\
                    \n\
                    ,Notation\n";
        let g = import(text, "Hand-written").unwrap();
        assert_eq!(
            titles(&g),
            ["Vectors", "Matrices", "Determinants", "Notation"]
        );
        assert_eq!(notes(&g, "Vectors"), "First thing");
        assert_eq!(
            links(&g),
            pairs(&[
                ("Vectors", "Matrices"),
                ("Matrices", "Determinants"),
                ("Vectors", "Determinants"),
            ])
        );
    }

    #[test]
    fn rows_may_require_rows_further_down() {
        let g = import("title,requires\nB,A\nA,\n", "Forward").unwrap();
        assert_eq!(links(&g), pairs(&[("A", "B")]));
    }

    #[test]
    fn header_only_gives_an_empty_map() {
        let g = import("title,requires,notes\n", "Empty").unwrap();
        assert!(g.nodes().is_empty());
    }

    #[test]
    fn missing_title_column_is_refused() {
        assert!(matches!(
            import("name,requires\nA,\n", "x"),
            Err(ImportError::NoTitleColumn)
        ));
        assert!(matches!(import("", "x"), Err(ImportError::NoTitleColumn)));
    }

    #[test]
    fn row_without_title_is_refused_with_its_line() {
        assert!(matches!(
            import("title,notes\nA,x\n,some notes\n", "x"),
            Err(ImportError::NoTitle { line: 3 })
        ));
    }

    #[test]
    fn duplicate_titles_are_listed() {
        let result = import("title\nB\nA\nB\nA\nC\n", "x");
        assert!(matches!(
            result,
            Err(ImportError::DuplicateTitles(ref t)) if t == &["A", "B"]
        ));
    }

    #[test]
    fn unknown_requirement_is_refused() {
        let result = import("title,requires\nA,Z\n", "x");
        assert!(matches!(
            result,
            Err(ImportError::UnknownRequirement { line: 2, ref title, ref requires })
                if title == "A" && requires == "Z"
        ));
    }

    #[test]
    fn requiring_itself_is_refused() {
        let result = import("title,requires\nA,A\n", "x");
        assert!(matches!(
            result,
            Err(ImportError::RequiresItself { line: 2, ref title }) if title == "A"
        ));
    }

    #[test]
    fn cycle_is_refused() {
        let result = import("title,requires\nA,B\nB,A\n", "x");
        assert!(matches!(
            result,
            Err(ImportError::Cycle { line: 3, ref title, ref requires })
                if title == "B" && requires == "A"
        ));
    }

    #[test]
    fn export_refuses_titles_that_cannot_name_rows() {
        let mut g = MapGraph::new("x");
        g.add_node("A", 0., 0.);
        g.add_node("A", 0., 0.);
        assert_eq!(
            export(&g),
            Err(ExportError::DuplicateTitles(vec!["A".to_string()]))
        );

        let mut g = MapGraph::new("x");
        g.add_node("A;B", 0., 0.);
        assert_eq!(
            export(&g),
            Err(ExportError::SemicolonInTitle(vec!["A;B".to_string()]))
        );

        let mut g = MapGraph::new("x");
        g.add_node("  ", 0., 0.);
        assert_eq!(export(&g), Err(ExportError::EmptyTitle));
    }
}
