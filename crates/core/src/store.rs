//! SQLite storage for maps.
//!
//! IDs are stored as 16-byte blobs (the layout rusqlite's own `uuid` feature
//! uses), timestamps as integer milliseconds. A map is always saved whole, in
//! one transaction, so a crash mid-save leaves the previous save intact.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, ToSql, params};
use uuid::Uuid;

use crate::card::CardAnswer;
use crate::model::{Edge, EdgeKind, KeyPoint, LoadError, Map, MapGraph, Node, Tint};
use crate::review::{Mark, Rating, Review, ReviewMark};

/// Schema steps, oldest first; `PRAGMA user_version` counts how many have
/// run. Never change a step once it has shipped — append a new one.
const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE maps (
    id      BLOB    NOT NULL PRIMARY KEY,
    name    TEXT    NOT NULL,
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL
) STRICT;

CREATE TABLE nodes (
    id      BLOB    NOT NULL PRIMARY KEY,
    map_id  BLOB    NOT NULL REFERENCES maps(id) ON DELETE CASCADE,
    title   TEXT    NOT NULL,
    notes   TEXT    NOT NULL,
    x       REAL    NOT NULL,
    y       REAL    NOT NULL,
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL
) STRICT;
CREATE INDEX nodes_map ON nodes(map_id);

CREATE TABLE edges (
    id        BLOB    NOT NULL PRIMARY KEY,
    map_id    BLOB    NOT NULL REFERENCES maps(id) ON DELETE CASCADE,
    from_node BLOB    NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    to_node   BLOB    NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    kind      TEXT    NOT NULL,
    created   INTEGER NOT NULL,
    updated   INTEGER NOT NULL
) STRICT;
CREATE INDEX edges_map ON edges(map_id);
CREATE INDEX edges_from ON edges(from_node);
CREATE INDEX edges_to ON edges(to_node);
"#,
    r#"
ALTER TABLE nodes ADD COLUMN reference TEXT NOT NULL DEFAULT '';

CREATE TABLE key_points (
    id       BLOB    NOT NULL PRIMARY KEY,
    node_id  BLOB    NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    text     TEXT    NOT NULL,
    created  INTEGER NOT NULL,
    updated  INTEGER NOT NULL
) STRICT;
CREATE INDEX key_points_node ON key_points(node_id);
"#,
    r#"
ALTER TABLE nodes ADD COLUMN reference_locked INTEGER NOT NULL DEFAULT 0;
"#,
    // `node_id` and `key_point_id` have no foreign key on purpose: deleting a
    // concept or a key point (and undoing it) must not wipe the history.
    // Deleting the map still deletes its reviews.
    r#"
CREATE TABLE reviews (
    id       BLOB    NOT NULL PRIMARY KEY,
    map_id   BLOB    NOT NULL REFERENCES maps(id) ON DELETE CASCADE,
    node_id  BLOB    NOT NULL,
    started  INTEGER NOT NULL,
    finished INTEGER NOT NULL,
    answer   TEXT    NOT NULL,
    gave_up  INTEGER NOT NULL,
    rating   INTEGER NOT NULL CHECK (rating BETWEEN 1 AND 4),
    created  INTEGER NOT NULL,
    updated  INTEGER NOT NULL
) STRICT;
CREATE INDEX reviews_map ON reviews(map_id);
CREATE INDEX reviews_node ON reviews(node_id);

CREATE TABLE review_marks (
    review_id    BLOB    NOT NULL REFERENCES reviews(id) ON DELETE CASCADE,
    position     INTEGER NOT NULL,
    key_point_id BLOB    NOT NULL,
    text         TEXT    NOT NULL,
    mark         TEXT    NOT NULL CHECK (mark IN ('covered', 'partial', 'missed', 'wrong')),
    PRIMARY KEY (review_id, position)
) STRICT;
"#,
    // 5: what was written about a ⚠ mark.
    "ALTER TABLE review_marks ADD COLUMN note TEXT;",
    // 6: answers to misconception cards. Like reviews: no foreign key to the
    // concept, and never changed after saving.
    r#"
CREATE TABLE card_answers (
    id           BLOB    NOT NULL PRIMARY KEY,
    map_id       BLOB    NOT NULL REFERENCES maps(id) ON DELETE CASCADE,
    node_id      BLOB    NOT NULL,
    review_id    BLOB    NOT NULL REFERENCES reviews(id) ON DELETE CASCADE,
    key_point_id BLOB    NOT NULL,
    answer       TEXT    NOT NULL,
    correct      INTEGER NOT NULL,
    answered     INTEGER NOT NULL,
    created      INTEGER NOT NULL
) STRICT;
CREATE INDEX card_answers_map ON card_answers(map_id);
CREATE INDEX card_answers_review ON card_answers(review_id);
"#,
    // 7: the other concept a ⚠ mark was mixed up with. No foreign key, like
    // `node_id` and `key_point_id`: the concept may be deleted (and the delete
    // undone) without touching the history.
    "ALTER TABLE review_marks ADD COLUMN mixed_up_with BLOB;",
    // A concept's color label, by name; NULL = none.
    "ALTER TABLE nodes ADD COLUMN color TEXT;",
];

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    /// The stored records don't form a valid map.
    Invalid(LoadError),
    /// The database was written by a newer version of nella.
    TooNew {
        version: i64,
        supported: i64,
    },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "database error: {e}"),
            Self::Invalid(e) => write!(f, "stored map is invalid: {e}"),
            Self::TooNew { version, supported } => write!(
                f,
                "database schema version {version} is newer than this nella supports ({supported})"
            ),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(e) => Some(e),
            Self::Invalid(e) => Some(e),
            Self::TooNew { .. } => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sqlite(e)
    }
}

impl From<LoadError> for StoreError {
    fn from(e: LoadError) -> Self {
        Self::Invalid(e)
    }
}

impl EdgeKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Requires => "requires",
            Self::Related => "related",
        }
    }
}

impl ToSql for EdgeKind {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        self.as_str().to_sql()
    }
}

impl FromSql for EdgeKind {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "requires" => Ok(Self::Requires),
            "related" => Ok(Self::Related),
            other => Err(FromSqlError::Other(
                format!("unknown edge kind {other:?}").into(),
            )),
        }
    }
}

impl ToSql for Tint {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        self.name().to_sql()
    }
}

impl FromSql for Tint {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let name = value.as_str()?;
        Self::from_name(name)
            .ok_or_else(|| FromSqlError::Other(format!("unknown color {name:?}").into()))
    }
}

impl Mark {
    fn as_str(self) -> &'static str {
        match self {
            Self::Covered => "covered",
            Self::Partial => "partial",
            Self::Missed => "missed",
            Self::Wrong => "wrong",
        }
    }
}

impl ToSql for Mark {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        self.as_str().to_sql()
    }
}

impl FromSql for Mark {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "covered" => Ok(Self::Covered),
            "partial" => Ok(Self::Partial),
            "missed" => Ok(Self::Missed),
            "wrong" => Ok(Self::Wrong),
            other => Err(FromSqlError::Other(
                format!("unknown mark {other:?}").into(),
            )),
        }
    }
}

impl ToSql for Rating {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(i64::from(self.number())))
    }
}

impl FromSql for Rating {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let number = value.as_i64()?;
        u8::try_from(number)
            .ok()
            .and_then(Rating::from_number)
            .ok_or_else(|| FromSqlError::Other(format!("unknown rating {number}").into()))
    }
}

fn uuid(row: &Row<'_>, idx: usize) -> rusqlite::Result<Uuid> {
    Ok(Uuid::from_bytes(row.get(idx)?))
}

/// Like [`uuid`], for a column that may be NULL.
fn optional_uuid(row: &Row<'_>, idx: usize) -> rusqlite::Result<Option<Uuid>> {
    let bytes: Option<[u8; 16]> = row.get(idx)?;
    Ok(bytes.map(Uuid::from_bytes))
}

/// An open nella database.
pub struct Store {
    conn: Connection,
    /// The database file; `None` for an in-memory database.
    path: Option<PathBuf>,
    /// The map this store last loaded or saved, as the database holds it, so
    /// that [`save_map`](Self::save_map) can write only what differs. Only
    /// this store writes a map's records, so the copy is exact; a failed save
    /// clears it, and so does deleting the map.
    saved: RefCell<Option<MapGraph>>,
}

impl Store {
    /// Opens (or creates) the database file and brings its schema up to date.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        Self::init(Connection::open(path)?, Some(path.to_path_buf()))
    }

    /// A throwaway database, for tests.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?, None)
    }

    /// The database file, or `None` for an in-memory database.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// How many schema steps the database has had applied: every open brings
    /// it up to the latest, so this is the number of steps in `MIGRATIONS`.
    pub fn schema_step(&self) -> usize {
        MIGRATIONS.len()
    }

    fn init(mut conn: Connection, path: Option<PathBuf>) -> Result<Self, StoreError> {
        // Off by default in SQLite, per connection; must be set outside a
        // transaction.
        conn.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let latest = MIGRATIONS.len() as i64;
        if version > latest {
            return Err(StoreError::TooNew {
                version,
                supported: latest,
            });
        }
        if version < latest {
            let tx = conn.transaction()?;
            for step in &MIGRATIONS[version as usize..] {
                tx.execute_batch(step)?;
            }
            tx.pragma_update(None, "user_version", latest)?;
            tx.commit()?;
        }
        Ok(Self {
            conn,
            path,
            saved: RefCell::new(None),
        })
    }

    /// All maps, most recently changed first.
    pub fn list_maps(&self) -> Result<Vec<Map>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, created, updated FROM maps ORDER BY updated DESC")?;
        let maps = stmt
            .query_map([], map_from_row)?
            .collect::<Result<_, _>>()?;
        Ok(maps)
    }

    /// The map with its nodes and links, or `None` if there is no such map.
    pub fn load_map(&self, id: Uuid) -> Result<Option<MapGraph>, StoreError> {
        let map = self
            .conn
            .query_row(
                "SELECT id, name, created, updated FROM maps WHERE id = ?1",
                params![id.as_bytes()],
                map_from_row,
            )
            .optional()?;
        let Some(map) = map else {
            return Ok(None);
        };

        // rowid order = first-saved order, so nodes and links come back in
        // the order the map holds them.
        let mut stmt = self.conn.prepare(
            "SELECT id, map_id, title, notes, reference, x, y, created, updated, reference_locked,
                    color
             FROM nodes WHERE map_id = ?1 ORDER BY rowid",
        )?;
        let mut nodes = stmt
            .query_map(params![id.as_bytes()], |row| {
                Ok(Node {
                    id: uuid(row, 0)?,
                    map_id: uuid(row, 1)?,
                    title: row.get(2)?,
                    notes: row.get(3)?,
                    reference: row.get(4)?,
                    key_points: Vec::new(),
                    reference_locked: row.get(9)?,
                    color: row.get(10)?,
                    x: row.get(5)?,
                    y: row.get(6)?,
                    created: row.get(7)?,
                    updated: row.get(8)?,
                })
            })?
            .collect::<Result<Vec<Node>, _>>()?;

        // `position` keeps each node's checklist in order.
        let mut stmt = self.conn.prepare(
            "SELECT k.node_id, k.id, k.text, k.created, k.updated
             FROM key_points k JOIN nodes n ON n.id = k.node_id
             WHERE n.map_id = ?1 ORDER BY k.position",
        )?;
        let mut points: HashMap<Uuid, Vec<KeyPoint>> = HashMap::new();
        let rows = stmt.query_map(params![id.as_bytes()], |row| {
            Ok((
                uuid(row, 0)?,
                KeyPoint {
                    id: uuid(row, 1)?,
                    text: row.get(2)?,
                    created: row.get(3)?,
                    updated: row.get(4)?,
                },
            ))
        })?;
        for row in rows {
            let (node_id, point) = row?;
            points.entry(node_id).or_default().push(point);
        }
        for node in &mut nodes {
            node.key_points = points.remove(&node.id).unwrap_or_default();
        }

        let mut stmt = self.conn.prepare(
            "SELECT id, map_id, from_node, to_node, kind, created, updated
             FROM edges WHERE map_id = ?1 ORDER BY rowid",
        )?;
        let edges = stmt
            .query_map(params![id.as_bytes()], |row| {
                Ok(Edge {
                    id: uuid(row, 0)?,
                    map_id: uuid(row, 1)?,
                    from_node: uuid(row, 2)?,
                    to_node: uuid(row, 3)?,
                    kind: row.get(4)?,
                    created: row.get(5)?,
                    updated: row.get(6)?,
                })
            })?
            .collect::<Result<_, _>>()?;

        let graph = MapGraph::from_parts(map, nodes, edges)?;
        *self.saved.borrow_mut() = Some(graph.clone());
        Ok(Some(graph))
    }

    /// Writes the map in one transaction: inserts new records, updates
    /// changed ones, deletes ones no longer in the map. If this store loaded
    /// or last saved this map, only what differs from that copy is written
    /// (about 130 ms for every save of a map of 14,800 concepts, however
    /// small the edit, before); otherwise everything is.
    pub fn save_map(&mut self, graph: &MapGraph) -> Result<(), StoreError> {
        let old = self
            .saved
            .get_mut()
            .take()
            .filter(|old| old.map().id == graph.map().id);
        let tx = self.conn.transaction()?;
        write_map(&tx, graph, old.as_ref())?;
        tx.commit()?;
        // Only now does the database hold `graph`. After a failure the copy
        // stays cleared, so the next save writes everything.
        *self.saved.get_mut() = Some(graph.clone());
        Ok(())
    }

    /// Whether any ID of the map, its nodes, their key points or its links is
    /// already in the database. Check before saving a map from outside (an import):
    /// [`save_map`](Self::save_map) would update a record of another map
    /// that has the same ID, moving it into this one.
    pub fn uses_any_id(&self, graph: &MapGraph) -> Result<bool, StoreError> {
        let tables = [
            ("maps", vec![graph.map().id]),
            ("nodes", graph.nodes().iter().map(|n| n.id).collect()),
            (
                "key_points",
                graph
                    .nodes()
                    .iter()
                    .flat_map(|n| n.key_points.iter().map(|k| k.id))
                    .collect(),
            ),
            ("edges", graph.edges().iter().map(|e| e.id).collect()),
        ];
        for (table, ids) in tables {
            if self.any_id_stored(table, &ids)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether any of `ids` is the `id` of a row of `table` (a fixed name,
    /// not user input). A lookup per ID took about 7 µs, 250 ms for a map of
    /// 14,800 concepts; reading the stored IDs once and checking them in
    /// memory is much cheaper per row. So a few IDs (a small import into a
    /// big database) are looked up one by one, and many are checked against
    /// a single read of the table.
    fn any_id_stored(&self, table: &str, ids: &[Uuid]) -> Result<bool, StoreError> {
        /// Up to this many IDs, one lookup each.
        const LOOK_UP_UP_TO: usize = 500;
        if ids.len() <= LOOK_UP_UP_TO {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT EXISTS(SELECT 1 FROM {table} WHERE id = ?1)"
            ))?;
            for id in ids {
                if stmt.query_row(params![id.as_bytes()], |row| row.get::<_, bool>(0))? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let wanted: HashSet<Uuid> = ids.iter().copied().collect();
        let mut stmt = self.conn.prepare(&format!("SELECT id FROM {table}"))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if wanted.contains(&uuid(row, 0)?) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether any of `reviews` has an ID that is already in the database.
    /// Check this too before [`import_map`](Self::import_map): a review
    /// whose ID is taken can't be added.
    pub fn uses_any_review_id(&self, reviews: &[Review]) -> Result<bool, StoreError> {
        let ids: Vec<Uuid> = reviews.iter().map(|r| r.id).collect();
        self.any_id_stored("reviews", &ids)
    }

    /// Whether any of `answers` has an ID that is already in the database.
    /// Check this too before [`import_map`](Self::import_map).
    pub fn uses_any_card_answer_id(&self, answers: &[CardAnswer]) -> Result<bool, StoreError> {
        let ids: Vec<Uuid> = answers.iter().map(|a| a.id).collect();
        self.any_id_stored("card_answers", &ids)
    }

    /// Saves a map that came from outside together with its review history
    /// and card answers. For a map that is new to the database (see
    /// [`uses_any_id`](Self::uses_any_id),
    /// [`uses_any_review_id`](Self::uses_any_review_id) and
    /// [`uses_any_card_answer_id`](Self::uses_any_card_answer_id)). If a
    /// review or answer can't be saved the map is deleted again, with what
    /// was already added, so a failed import leaves nothing behind (best
    /// effort: if that delete fails too, the original error is still the one
    /// returned).
    pub fn import_map(
        &mut self,
        graph: &MapGraph,
        reviews: &[Review],
        answers: &[CardAnswer],
    ) -> Result<(), StoreError> {
        self.save_map(graph)?;
        // One transaction for all of them: SQLite waits for the disk at every
        // commit, so a commit per review made a big import take minutes. If
        // one fails, dropping `tx` rolls the others back.
        let added = self.conn.transaction().and_then(|tx| {
            for review in reviews {
                insert_review(&tx, review)?;
            }
            for answer in answers {
                insert_card_answer(&tx, answer)?;
            }
            tx.commit()
        });
        if let Err(e) = added.map_err(StoreError::from) {
            let _ = self.delete_map(graph.map().id);
            return Err(e);
        }
        Ok(())
    }

    /// Deletes the map with all its nodes and links. Returns `false` if there
    /// was no such map.
    pub fn delete_map(&self, id: Uuid) -> Result<bool, StoreError> {
        let mut saved = self.saved.borrow_mut();
        if saved.as_ref().is_some_and(|g| g.map().id == id) {
            *saved = None;
        }
        drop(saved);
        let deleted = self
            .conn
            .execute("DELETE FROM maps WHERE id = ?1", params![id.as_bytes()])?;
        Ok(deleted > 0)
    }

    /// Saves a finished review with its marks, in one transaction. Reviews
    /// are never changed afterwards, so this only inserts: a used ID or an
    /// unknown map is an error.
    pub fn add_review(&mut self, review: &Review) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        insert_review(&tx, review)?;
        tx.commit()?;
        Ok(())
    }

    /// Saves one answer to a misconception card. Answers are never changed
    /// afterwards, so this only inserts: a used ID, an unknown map or an
    /// unknown review is an error.
    pub fn add_card_answer(&self, answer: &CardAnswer) -> Result<(), StoreError> {
        insert_card_answer(&self.conn, answer).map_err(StoreError::from)
    }

    /// Every card answer of one map, newest first. Includes answers for
    /// concepts that have since been deleted.
    pub fn card_answers_for_map(&self, map_id: Uuid) -> Result<Vec<CardAnswer>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, map_id, node_id, review_id, key_point_id, answer, correct, answered, created
             FROM card_answers WHERE map_id = ?1 ORDER BY answered DESC, id DESC",
        )?;
        let answers = stmt
            .query_map(params![map_id.as_bytes()], |row| {
                Ok(CardAnswer {
                    id: uuid(row, 0)?,
                    map_id: uuid(row, 1)?,
                    node_id: uuid(row, 2)?,
                    review_id: uuid(row, 3)?,
                    key_point_id: uuid(row, 4)?,
                    answer: row.get(5)?,
                    correct: row.get(6)?,
                    answered: row.get(7)?,
                    created: row.get(8)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(answers)
    }

    /// Every review of one concept, newest first. Works for a concept that
    /// has since been deleted.
    pub fn reviews_for_node(&self, node_id: Uuid) -> Result<Vec<Review>, StoreError> {
        self.reviews_where("node_id", node_id)
    }

    /// Every review of every concept of one map, newest first. Includes
    /// reviews of concepts that have since been deleted.
    pub fn reviews_for_map(&self, map_id: Uuid) -> Result<Vec<Review>, StoreError> {
        self.reviews_where("map_id", map_id)
    }

    /// The reviews whose `column` (`node_id` or `map_id`: always a constant
    /// from this module, never user input) equals `id`, newest first, with
    /// their marks.
    fn reviews_where(&self, column: &str, id: Uuid) -> Result<Vec<Review>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, map_id, node_id, started, finished, answer, gave_up, rating, created, updated
             FROM reviews WHERE {column} = ?1 ORDER BY finished DESC, id DESC"
        ))?;
        let mut reviews = stmt
            .query_map(params![id.as_bytes()], |row| {
                Ok(Review {
                    id: uuid(row, 0)?,
                    map_id: uuid(row, 1)?,
                    node_id: uuid(row, 2)?,
                    started: row.get(3)?,
                    finished: row.get(4)?,
                    answer: row.get(5)?,
                    gave_up: row.get(6)?,
                    rating: row.get(7)?,
                    marks: Vec::new(),
                    created: row.get(8)?,
                    updated: row.get(9)?,
                })
            })?
            .collect::<Result<Vec<Review>, _>>()?;

        // `position` keeps each review's marks in checklist order.
        let mut stmt = self.conn.prepare(&format!(
            "SELECT m.review_id, m.key_point_id, m.text, m.mark, m.note, m.mixed_up_with
             FROM review_marks m JOIN reviews r ON r.id = m.review_id
             WHERE r.{column} = ?1 ORDER BY m.position"
        ))?;
        let mut marks: HashMap<Uuid, Vec<ReviewMark>> = HashMap::new();
        let rows = stmt.query_map(params![id.as_bytes()], |row| {
            Ok((
                uuid(row, 0)?,
                ReviewMark {
                    key_point_id: uuid(row, 1)?,
                    text: row.get(2)?,
                    mark: row.get(3)?,
                    note: row.get(4)?,
                    mixed_up_with: optional_uuid(row, 5)?,
                },
            ))
        })?;
        for row in rows {
            let (review_id, mark) = row?;
            marks.entry(review_id).or_default().push(mark);
        }
        for review in &mut reviews {
            review.marks = marks.remove(&review.id).unwrap_or_default();
        }
        Ok(reviews)
    }
}

fn map_from_row(row: &Row<'_>) -> rusqlite::Result<Map> {
    Ok(Map {
        id: uuid(row, 0)?,
        name: row.get(1)?,
        created: row.get(2)?,
        updated: row.get(3)?,
    })
}

/// Deletes this map's rows in `table` whose ID is not in `keep`.
/// `table` is always a constant from this module, never user input.
/// Writes `graph` on `conn`, which should be inside a transaction. With
/// `old`, the map as the database holds it, only the records that differ are
/// written (and the ones missing from `graph` deleted); without it, every
/// record is, and the database is asked what to delete.
fn write_map(conn: &Connection, graph: &MapGraph, old: Option<&MapGraph>) -> rusqlite::Result<()> {
    let map = graph.map();
    conn.execute(
        "INSERT INTO maps (id, name, created, updated) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET
             name = excluded.name, created = excluded.created, updated = excluded.updated",
        params![map.id.as_bytes(), map.name, map.created, map.updated],
    )?;

    let old_nodes: HashMap<Uuid, &Node> = old
        .into_iter()
        .flat_map(|o| o.nodes())
        .map(|n| (n.id, n))
        .collect();
    let old_edges: HashMap<Uuid, &Edge> = old
        .into_iter()
        .flat_map(|o| o.edges())
        .map(|e| (e.id, e))
        .collect();
    // Each concept with what the database holds for it (`None` if it is new
    // or nothing is known). Unchanged ones, and their key points, are skipped.
    let nodes: Vec<(&Node, Option<&Node>)> = graph
        .nodes()
        .iter()
        .map(|n| (n, old_nodes.get(&n.id).copied()))
        .collect();
    let changed = |n: &Node, before: Option<&Node>| old.is_none() || before != Some(n);

    if let Some(old) = old {
        // Deletes come first. A concept's links and key points go with it
        // (ON DELETE CASCADE); the others are found by comparing.
        let kept_edges: HashSet<Uuid> = graph.edges().iter().map(|e| e.id).collect();
        let mut delete = conn.prepare("DELETE FROM edges WHERE id = ?1")?;
        for e in old.edges().iter().filter(|e| !kept_edges.contains(&e.id)) {
            delete.execute(params![e.id.as_bytes()])?;
        }
        let kept_nodes: HashSet<Uuid> = graph.nodes().iter().map(|n| n.id).collect();
        let mut delete = conn.prepare("DELETE FROM nodes WHERE id = ?1")?;
        for n in old.nodes().iter().filter(|n| !kept_nodes.contains(&n.id)) {
            delete.execute(params![n.id.as_bytes()])?;
        }
        let mut delete = conn.prepare("DELETE FROM key_points WHERE id = ?1")?;
        for &(n, before) in &nodes {
            let Some(before) = before.filter(|before| *before != n) else {
                continue;
            };
            let kept: HashSet<Uuid> = n.key_points.iter().map(|k| k.id).collect();
            for k in before.key_points.iter().filter(|k| !kept.contains(&k.id)) {
                delete.execute(params![k.id.as_bytes()])?;
            }
        }
    }

    // Upserts (not INSERT OR REPLACE): replacing would delete the old row
    // first and cascade-delete its links.
    {
        let mut upsert = conn.prepare(
            "INSERT INTO nodes (id, map_id, title, notes, reference, x, y, created, updated,
                                reference_locked, color)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
                 map_id = excluded.map_id, title = excluded.title, notes = excluded.notes,
                 reference = excluded.reference, x = excluded.x, y = excluded.y,
                 created = excluded.created, updated = excluded.updated,
                 reference_locked = excluded.reference_locked, color = excluded.color",
        )?;
        for &(n, before) in &nodes {
            if !changed(n, before) {
                continue;
            }
            upsert.execute(params![
                n.id.as_bytes(),
                n.map_id.as_bytes(),
                n.title,
                n.notes,
                n.reference,
                n.x,
                n.y,
                n.created,
                n.updated,
                n.reference_locked,
                n.color,
            ])?;
        }
    }
    if old.is_none() {
        // Deleting a node also deletes its stored links and key points
        // (ON DELETE CASCADE).
        delete_missing(conn, "nodes", map.id, graph.nodes().iter().map(|n| n.id))?;
    }

    {
        let mut upsert = conn.prepare(
            "INSERT INTO key_points (id, node_id, position, text, created, updated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                 node_id = excluded.node_id, position = excluded.position,
                 text = excluded.text,
                 created = excluded.created, updated = excluded.updated",
        )?;
        for &(n, before) in &nodes {
            if !changed(n, before) {
                continue;
            }
            for (position, k) in n.key_points.iter().enumerate() {
                // The same key point in the same place is already stored.
                if before.and_then(|b| b.key_points.get(position)) == Some(k) {
                    continue;
                }
                upsert.execute(params![
                    k.id.as_bytes(),
                    n.id.as_bytes(),
                    position as i64,
                    k.text,
                    k.created,
                    k.updated,
                ])?;
            }
        }
    }
    if old.is_none() {
        delete_missing_key_points(
            conn,
            map.id,
            graph
                .nodes()
                .iter()
                .flat_map(|n| n.key_points.iter().map(|k| k.id)),
        )?;
    }

    {
        let mut upsert = conn.prepare(
            "INSERT INTO edges (id, map_id, from_node, to_node, kind, created, updated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
                 map_id = excluded.map_id, from_node = excluded.from_node,
                 to_node = excluded.to_node, kind = excluded.kind,
                 created = excluded.created, updated = excluded.updated",
        )?;
        for e in graph.edges() {
            if old.is_some() && old_edges.get(&e.id).copied() == Some(e) {
                continue;
            }
            upsert.execute(params![
                e.id.as_bytes(),
                e.map_id.as_bytes(),
                e.from_node.as_bytes(),
                e.to_node.as_bytes(),
                e.kind,
                e.created,
                e.updated,
            ])?;
        }
    }
    if old.is_none() {
        delete_missing(conn, "edges", map.id, graph.edges().iter().map(|e| e.id))?;
    }
    Ok(())
}

fn delete_missing(
    conn: &Connection,
    table: &str,
    map_id: Uuid,
    keep: impl Iterator<Item = Uuid>,
) -> rusqlite::Result<()> {
    let keep: HashSet<Uuid> = keep.collect();
    let mut stmt = conn.prepare(&format!("SELECT id FROM {table} WHERE map_id = ?1"))?;
    let stored: Vec<Uuid> = stmt
        .query_map(params![map_id.as_bytes()], |row| uuid(row, 0))?
        .collect::<Result<_, _>>()?;
    let mut delete = conn.prepare(&format!("DELETE FROM {table} WHERE id = ?1"))?;
    for id in stored.iter().filter(|id| !keep.contains(*id)) {
        delete.execute(params![id.as_bytes()])?;
    }
    Ok(())
}

/// Like [`delete_missing`], for key points: they have no `map_id` of their
/// own, so they are found through their node.
fn delete_missing_key_points(
    conn: &Connection,
    map_id: Uuid,
    keep: impl Iterator<Item = Uuid>,
) -> rusqlite::Result<()> {
    let keep: HashSet<Uuid> = keep.collect();
    let mut stmt = conn.prepare(
        "SELECT k.id FROM key_points k JOIN nodes n ON n.id = k.node_id WHERE n.map_id = ?1",
    )?;
    let stored: Vec<Uuid> = stmt
        .query_map(params![map_id.as_bytes()], |row| uuid(row, 0))?
        .collect::<Result<_, _>>()?;
    let mut delete = conn.prepare("DELETE FROM key_points WHERE id = ?1")?;
    for id in stored.iter().filter(|id| !keep.contains(*id)) {
        delete.execute(params![id.as_bytes()])?;
    }
    Ok(())
}

/// Inserts a review and its marks on `conn`, which should be inside a
/// transaction (a `Transaction` derefs to a `Connection`).
fn insert_review(conn: &Connection, review: &Review) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO reviews
             (id, map_id, node_id, started, finished, answer, gave_up, rating, created, updated)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            review.id.as_bytes(),
            review.map_id.as_bytes(),
            review.node_id.as_bytes(),
            review.started,
            review.finished,
            review.answer,
            review.gave_up,
            review.rating,
            review.created,
            review.updated,
        ],
    )?;
    for (position, mark) in review.marks.iter().enumerate() {
        conn.execute(
            "INSERT INTO review_marks
                 (review_id, position, key_point_id, text, mark, note, mixed_up_with)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                review.id.as_bytes(),
                position as i64,
                mark.key_point_id.as_bytes(),
                mark.text,
                mark.mark,
                mark.note,
                mark.mixed_up_with
                    .as_ref()
                    .map(|id| id.as_bytes().as_slice()),
            ],
        )?;
    }
    Ok(())
}

/// Inserts one card answer on `conn`.
fn insert_card_answer(conn: &Connection, answer: &CardAnswer) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO card_answers
             (id, map_id, node_id, review_id, key_point_id, answer, correct, answered, created)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            answer.id.as_bytes(),
            answer.map_id.as_bytes(),
            answer.node_id.as_bytes(),
            answer.review_id.as_bytes(),
            answer.key_point_id.as_bytes(),
            answer.answer,
            answer.correct,
            answer.answered,
            answer.created,
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Linear algebra: vectors → matrices → determinants, plus an unlinked
    /// node. Matrices has a reference and two key points.
    fn sample_map() -> MapGraph {
        let mut g = MapGraph::new("Linear algebra");
        let v = g.add_node("Vectors", 0., 0.);
        let m = g.add_node("Matrices", 10., 106.);
        let d = g.add_node("Determinants", -5.5, 212.25);
        g.add_node("Notation", 400., 0.);
        g.set_notes(m, "Linear maps written as grids of numbers");
        g.set_reference(
            m,
            "A matrix is a grid of numbers that represents a linear map.",
        );
        g.add_key_point(m, "Rows × columns").unwrap();
        g.add_key_point(m, "Columns are the images of the basis vectors")
            .unwrap();
        g.set_reference_locked(m, true);
        g.add_requires(v, m).unwrap();
        g.add_requires(m, d).unwrap();
        g
    }

    fn count(store: &Store, table: &str) -> i64 {
        store
            .conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    /// A database file in the temp dir, removed when dropped.
    struct TempDb(std::path::PathBuf);

    impl TempDb {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("nella-test-{}.db", Uuid::now_v7())))
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn new_database_is_at_the_latest_schema() {
        let store = Store::open_in_memory().unwrap();
        let version: i64 = store
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as i64);
    }

    #[test]
    fn the_store_knows_its_file_and_schema_step() {
        let temp = TempDb::new();
        let store = Store::open(&temp.0).unwrap();
        assert_eq!(store.path(), Some(temp.0.as_path()));
        assert_eq!(store.schema_step(), MIGRATIONS.len());
        assert_eq!(Store::open_in_memory().unwrap().path(), None);
    }

    #[test]
    fn saved_map_loads_back_unchanged() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        assert_eq!(store.load_map(g.map().id).unwrap(), Some(g));
    }

    #[test]
    fn uses_any_id_finds_a_map_node_or_link_id() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        assert!(!store.uses_any_id(&g).unwrap());
        store.save_map(&g).unwrap();
        assert!(store.uses_any_id(&g).unwrap());
        // A copy shares no IDs.
        assert!(!store.uses_any_id(&g.duplicate("Copy")).unwrap());
        // A new map ID, but the nodes' IDs are taken.
        let mut map = g.map().clone();
        map.id = Uuid::now_v7();
        let nodes = g
            .nodes()
            .iter()
            .map(|n| Node {
                map_id: map.id,
                ..n.clone()
            })
            .collect();
        let taken_nodes = MapGraph::from_parts(map, nodes, Vec::new()).unwrap();
        assert!(store.uses_any_id(&taken_nodes).unwrap());
        // All new IDs except one link's.
        let copy = g.duplicate("Copy");
        let mut edges = copy.edges().to_vec();
        edges[0].id = g.edges()[0].id;
        let taken_link =
            MapGraph::from_parts(copy.map().clone(), copy.nodes().to_vec(), edges).unwrap();
        assert!(store.uses_any_id(&taken_link).unwrap());
    }

    #[test]
    fn uses_any_id_also_works_for_a_map_with_many_concepts() {
        // More IDs than `any_id_stored` looks up one by one, so it reads the table.
        let mut store = Store::open_in_memory().unwrap();
        let mut g = MapGraph::new("Big");
        for i in 0..600 {
            g.add_node(format!("Concept {i}"), i as f32, 0.);
        }
        assert!(!store.uses_any_id(&g).unwrap());
        store.save_map(&g).unwrap();
        assert!(store.uses_any_id(&g).unwrap());
        // A copy shares no IDs.
        let copy = g.duplicate("Copy");
        assert!(!store.uses_any_id(&copy).unwrap());
        // All new IDs except one concept's, in the middle.
        let mut nodes = copy.nodes().to_vec();
        nodes[300].id = g.nodes()[300].id;
        let one_taken = MapGraph::from_parts(copy.map().clone(), nodes, Vec::new()).unwrap();
        assert!(store.uses_any_id(&one_taken).unwrap());
    }

    /// Edits the sample map in many ways, saving after each. With
    /// `load_between` the saved map is also read back each time (which also
    /// refreshes the store's copy of it); without, each save is made from
    /// the copy the previous save left.
    fn edit_and_save(store: &mut Store, g: &mut MapGraph, load_between: bool) {
        fn save(store: &mut Store, g: &MapGraph, load_between: bool) {
            store.save_map(g).unwrap();
            if load_between {
                assert_eq!(store.load_map(g.map().id).unwrap().as_ref(), Some(g));
            }
        }
        let (first, second) = (g.nodes()[0].id, g.nodes()[1].id);
        g.move_node(first, 5., 6.);
        save(store, g, load_between);
        g.rename_node(second, "Renamed");
        save(store, g, load_between);
        g.set_color(first, Some(Tint::ALL[0]));
        save(store, g, load_between);
        let one = g.add_key_point(first, "One").unwrap();
        save(store, g, load_between);
        let two = g.add_key_point(first, "Two").unwrap();
        save(store, g, load_between);
        // The positions of the key points change.
        g.move_key_point(first, two, 0).unwrap();
        save(store, g, load_between);
        g.set_key_point(first, one, "One, edited");
        save(store, g, load_between);
        g.take_key_point(first, one).unwrap();
        save(store, g, load_between);
        // A concept with key points goes, and its links.
        g.remove_node(second);
        save(store, g, load_between);
        let added = g.add_node("New", 1., 1.);
        save(store, g, load_between);
        g.add_requires(first, added).unwrap();
        save(store, g, load_between);
        let link = g.edges()[0].id;
        g.remove_edge(link).unwrap();
        save(store, g, load_between);
        // Saving what is already saved is fine too.
        save(store, g, load_between);
    }

    #[test]
    fn saving_only_what_changed_leaves_what_saving_everything_would() {
        for load_between in [false, true] {
            let mut store = Store::open_in_memory().unwrap();
            let mut g = sample_map();
            store.save_map(&g).unwrap();
            edit_and_save(&mut store, &mut g, load_between);

            let mut fresh = Store::open_in_memory().unwrap();
            fresh.save_map(&g).unwrap();
            let loaded = store.load_map(g.map().id).unwrap().unwrap();
            assert_eq!(loaded, g, "load_between: {load_between}");
            assert_eq!(
                loaded,
                fresh.load_map(g.map().id).unwrap().unwrap(),
                "load_between: {load_between}"
            );
            for table in ["nodes", "key_points", "edges"] {
                assert_eq!(count(&store, table), count(&fresh, table), "{table}");
            }
        }
    }

    #[test]
    fn a_save_writes_only_what_changed() {
        let mut store = Store::open_in_memory().unwrap();
        let mut g = sample_map();
        let (first, second) = (g.nodes()[0].id, g.nodes()[1].id);
        store.save_map(&g).unwrap();
        // Something outside this store changes a stored title.
        store
            .conn
            .execute(
                "UPDATE nodes SET title = 'Edited elsewhere' WHERE id = ?1",
                params![first.as_bytes()],
            )
            .unwrap();
        // The next save changes another concept: the first one is left alone.
        g.move_node(second, 1., 2.);
        store.save_map(&g).unwrap();
        let loaded = store.load_map(g.map().id).unwrap().unwrap();
        assert_eq!(loaded.node(first).unwrap().title, "Edited elsewhere");
        assert_eq!(
            (
                loaded.node(second).unwrap().x,
                loaded.node(second).unwrap().y
            ),
            (1., 2.)
        );
    }

    #[test]
    fn deleting_a_map_and_saving_it_again_writes_it_whole() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        assert!(store.delete_map(g.map().id).unwrap());
        assert_eq!(count(&store, "nodes"), 0);
        store.save_map(&g).unwrap();
        assert_eq!(store.load_map(g.map().id).unwrap(), Some(g));
    }

    #[test]
    fn missing_map_loads_as_none() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.load_map(Uuid::now_v7()).unwrap(), None);
    }

    #[test]
    fn saving_again_applies_edits_and_deletions() {
        let mut store = Store::open_in_memory().unwrap();
        let mut g = sample_map();
        store.save_map(&g).unwrap();

        let ids: Vec<Uuid> = g.nodes().iter().map(|n| n.id).collect();
        g.rename("Linear algebra I");
        g.move_node(ids[0], 50., 60.);
        g.remove_node(ids[2]); // also drops the matrices → determinants link
        let first_link = g.edges()[0].id;
        g.remove_edge(first_link);
        let e = g.add_node("Eigenvalues", 0., 300.);
        g.add_requires(ids[1], e).unwrap();
        store.save_map(&g).unwrap();

        assert_eq!(store.load_map(g.map().id).unwrap(), Some(g));
        assert_eq!(count(&store, "nodes"), 4);
        assert_eq!(count(&store, "edges"), 1);
    }

    #[test]
    fn maps_are_kept_apart() {
        let mut store = Store::open_in_memory().unwrap();
        let a = sample_map();
        let mut b = MapGraph::new("Analysis");
        b.add_node("Limits", 0., 0.);
        store.save_map(&a).unwrap();
        store.save_map(&b).unwrap();

        let listed: Vec<Uuid> = store.list_maps().unwrap().iter().map(|m| m.id).collect();
        assert_eq!(listed.len(), 2);
        assert!(listed.contains(&a.map().id) && listed.contains(&b.map().id));
        assert_eq!(store.load_map(a.map().id).unwrap(), Some(a));
        assert_eq!(store.load_map(b.map().id).unwrap(), Some(b));
    }

    #[test]
    fn deleting_a_map_deletes_its_nodes_and_links() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        assert!(store.delete_map(g.map().id).unwrap());
        assert!(!store.delete_map(g.map().id).unwrap());
        assert_eq!(store.load_map(g.map().id).unwrap(), None);
        assert_eq!(count(&store, "nodes"), 0);
        assert_eq!(count(&store, "edges"), 0);
    }

    #[test]
    fn data_survives_reopening_the_file() {
        let db = TempDb::new();
        let g = sample_map();
        Store::open(&db.0).unwrap().save_map(&g).unwrap();
        let store = Store::open(&db.0).unwrap();
        assert_eq!(store.load_map(g.map().id).unwrap(), Some(g));
    }

    #[test]
    fn newer_schema_is_refused() {
        let db = TempDb::new();
        Connection::open(&db.0)
            .unwrap()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        assert!(matches!(
            Store::open(&db.0),
            Err(StoreError::TooNew { version: 99, .. })
        ));
    }

    #[test]
    fn stored_cycle_is_refused_on_load() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        // Close a cycle behind the model's back: determinants → vectors.
        let (v, d) = (g.nodes()[0].id, g.nodes()[2].id);
        store
            .conn
            .execute(
                "INSERT INTO edges (id, map_id, from_node, to_node, kind, created, updated)
                 VALUES (?1, ?2, ?3, ?4, 'requires', 0, 0)",
                params![
                    Uuid::now_v7().as_bytes(),
                    g.map().id.as_bytes(),
                    d.as_bytes(),
                    v.as_bytes(),
                ],
            )
            .unwrap();
        assert!(matches!(
            store.load_map(g.map().id),
            Err(StoreError::Invalid(LoadError::BadLink { .. }))
        ));
    }

    #[test]
    fn related_links_are_saved_and_loaded() {
        let mut store = Store::open_in_memory().unwrap();
        let mut g = sample_map();
        let (v, d) = (g.nodes()[0].id, g.nodes()[2].id);
        // Vectors and Determinants have no link between them yet.
        g.add_related(d, v).unwrap();
        store.save_map(&g).unwrap();
        let back = store.load_map(g.map().id).unwrap().unwrap();
        assert_eq!(back, g);
        assert_eq!(back.related_edges().count(), 1);
    }

    #[test]
    fn unknown_link_kind_is_an_error() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        store
            .conn
            .execute("UPDATE edges SET kind = 'friends'", [])
            .unwrap();
        assert!(matches!(
            store.load_map(g.map().id),
            Err(StoreError::Sqlite(_))
        ));
    }

    #[test]
    fn key_point_changes_are_saved_in_order() {
        let mut store = Store::open_in_memory().unwrap();
        let mut g = sample_map();
        store.save_map(&g).unwrap();
        assert_eq!(count(&store, "key_points"), 2);

        let m = g.nodes()[1].id;
        let first = g.nodes()[1].key_points[0].id;
        let second = g.nodes()[1].key_points[1].id;
        g.add_key_point(m, "Product is row times column").unwrap();
        g.set_key_point(m, second, "Columns are images of the basis");
        g.remove_key_point(m, first).unwrap();
        g.set_reference(m, "Changed");
        store.save_map(&g).unwrap();

        let loaded = store.load_map(g.map().id).unwrap().unwrap();
        let texts: Vec<&str> = loaded.nodes()[1]
            .key_points
            .iter()
            .map(|k| k.text.as_str())
            .collect();
        assert_eq!(
            texts,
            [
                "Columns are images of the basis",
                "Product is row times column"
            ]
        );
        assert_eq!(loaded, g);
        assert_eq!(count(&store, "key_points"), 2);
    }

    #[test]
    fn a_moved_key_point_is_saved_in_its_new_place() {
        let mut store = Store::open_in_memory().unwrap();
        let mut g = sample_map();
        store.save_map(&g).unwrap();

        let m = g.nodes()[1].id;
        let first = g.nodes()[1].key_points[0].id;
        assert!(g.move_key_point(m, first, 1).is_some());
        store.save_map(&g).unwrap();

        let loaded = store.load_map(g.map().id).unwrap().unwrap();
        let texts: Vec<&str> = loaded.nodes()[1]
            .key_points
            .iter()
            .map(|k| k.text.as_str())
            .collect();
        assert_eq!(
            texts,
            [
                "Columns are the images of the basis vectors",
                "Rows × columns"
            ]
        );
        assert_eq!(loaded, g);
    }

    #[test]
    fn deleting_a_node_or_a_map_deletes_its_key_points() {
        let mut store = Store::open_in_memory().unwrap();
        let mut g = sample_map();
        store.save_map(&g).unwrap();
        g.remove_node(g.nodes()[1].id);
        store.save_map(&g).unwrap();
        assert_eq!(count(&store, "key_points"), 0);

        let g = sample_map();
        store.save_map(&g).unwrap();
        assert_eq!(count(&store, "key_points"), 2);
        assert!(store.delete_map(g.map().id).unwrap());
        assert_eq!(count(&store, "key_points"), 0);
    }

    #[test]
    fn key_points_stay_with_their_own_map() {
        let mut store = Store::open_in_memory().unwrap();
        let a = sample_map();
        let b = sample_map();
        store.save_map(&a).unwrap();
        store.save_map(&b).unwrap();
        assert_eq!(count(&store, "key_points"), 4);
        // Saving `a` again must not touch `b`'s key points.
        store.save_map(&a).unwrap();
        assert_eq!(count(&store, "key_points"), 4);
        assert_eq!(store.load_map(b.map().id).unwrap(), Some(b));
    }

    #[test]
    fn uses_any_id_finds_a_key_point_id() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        // All IDs new except one key point's.
        let mut copy = g.duplicate("Copy");
        assert!(!store.uses_any_id(&copy).unwrap());
        let taken = g.nodes()[1].key_points[0].clone();
        let mut nodes = copy.nodes().to_vec();
        nodes[1].key_points[0] = taken;
        copy = MapGraph::from_parts(copy.map().clone(), nodes, copy.edges().to_vec()).unwrap();
        assert!(store.uses_any_id(&copy).unwrap());
    }

    /// A database written before references existed (schema step 1 only)
    /// opens, and its concepts come back with an empty reference.
    #[test]
    fn old_database_gains_empty_references() {
        let db = TempDb::new();
        let (map_id, node_id) = (Uuid::now_v7(), Uuid::now_v7());
        {
            let conn = Connection::open(&db.0).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute(
                "INSERT INTO maps (id, name, created, updated) VALUES (?1, 'Old', 1, 1)",
                params![map_id.as_bytes()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO nodes (id, map_id, title, notes, x, y, created, updated)
                 VALUES (?1, ?2, 'Vectors', 'kept', 1.5, 2.5, 1, 1)",
                params![node_id.as_bytes(), map_id.as_bytes()],
            )
            .unwrap();
        }
        let store = Store::open(&db.0).unwrap();
        let g = store.load_map(map_id).unwrap().unwrap();
        let node = g.node(node_id).unwrap();
        assert_eq!(node.title, "Vectors");
        assert_eq!(node.notes, "kept");
        assert_eq!(node.reference, "");
        assert!(node.key_points.is_empty());
    }

    /// A database from before the locked reference (schema version 2): its
    /// concepts come back unlocked, with their references intact.
    #[test]
    fn old_database_gains_unlocked_references() {
        let db = TempDb::new();
        let (map_id, node_id) = (Uuid::now_v7(), Uuid::now_v7());
        {
            let conn = Connection::open(&db.0).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.execute_batch(MIGRATIONS[1]).unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute(
                "INSERT INTO maps (id, name, created, updated) VALUES (?1, 'Old', 1, 1)",
                params![map_id.as_bytes()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO nodes (id, map_id, title, notes, reference, x, y, created, updated)
                 VALUES (?1, ?2, 'Vectors', '', 'kept', 1.5, 2.5, 1, 1)",
                params![node_id.as_bytes(), map_id.as_bytes()],
            )
            .unwrap();
        }
        let store = Store::open(&db.0).unwrap();
        let g = store.load_map(map_id).unwrap().unwrap();
        let node = g.node(node_id).unwrap();
        assert_eq!(node.reference, "kept");
        assert!(!node.reference_locked);
    }

    #[test]
    fn a_color_label_is_saved_changed_and_cleared() {
        let mut store = Store::open_in_memory().unwrap();
        let mut g = sample_map();
        let (map_id, id) = (g.map().id, g.nodes()[0].id);
        let color = |store: &Store| {
            store
                .load_map(map_id)
                .unwrap()
                .unwrap()
                .node(id)
                .unwrap()
                .color
        };
        g.set_color(id, Some(crate::model::Tint::Purple));
        store.save_map(&g).unwrap();
        assert_eq!(color(&store), Some(crate::model::Tint::Purple));
        g.set_color(id, Some(crate::model::Tint::Green));
        store.save_map(&g).unwrap();
        assert_eq!(color(&store), Some(crate::model::Tint::Green));
        g.set_color(id, None);
        store.save_map(&g).unwrap();
        assert_eq!(color(&store), None);
        assert_eq!(store.load_map(map_id).unwrap().unwrap(), g);
    }

    #[test]
    fn an_unknown_color_is_an_error() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        store
            .conn
            .execute("UPDATE nodes SET color = 'beige'", [])
            .unwrap();
        assert!(matches!(
            store.load_map(g.map().id),
            Err(StoreError::Sqlite(_))
        ));
    }

    #[test]
    fn locking_and_unlocking_a_reference_is_saved() {
        let mut store = Store::open_in_memory().unwrap();
        let mut g = sample_map();
        let (map_id, id) = (g.map().id, g.nodes()[0].id);
        store.save_map(&g).unwrap();
        let locked = |store: &Store| {
            store
                .load_map(map_id)
                .unwrap()
                .unwrap()
                .node(id)
                .unwrap()
                .reference_locked
        };
        assert!(!locked(&store));

        g.set_reference_locked(id, true);
        store.save_map(&g).unwrap();
        assert!(locked(&store));

        g.set_reference_locked(id, false);
        store.save_map(&g).unwrap();
        assert!(!locked(&store));
    }

    /// A review of "Matrices" (two key points) in `sample_map`.
    fn review_of(g: &MapGraph, marks: &[Mark], rating: Rating) -> Review {
        Review::new(&g.nodes()[1], 1, "my answer", false, marks, rating).unwrap()
    }

    #[test]
    fn a_review_loads_back_unchanged() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        let review = review_of(&g, &[Mark::Covered, Mark::Wrong], Rating::Again);
        store.add_review(&review).unwrap();

        assert_eq!(count(&store, "reviews"), 1);
        assert_eq!(count(&store, "review_marks"), 2);
        assert_eq!(
            store.reviews_for_node(review.node_id).unwrap(),
            vec![review]
        );
    }

    #[test]
    fn a_note_on_a_wrong_mark_loads_back() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        let review = review_of(&g, &[Mark::Covered, Mark::Wrong], Rating::Again)
            .with_notes(&[None, Some("mixed up rows and columns".into())])
            .unwrap();
        store.add_review(&review).unwrap();

        let back = store.reviews_for_node(review.node_id).unwrap();
        assert_eq!(back[0].marks[0].note, None);
        assert_eq!(
            back[0].marks[1].note.as_deref(),
            Some("mixed up rows and columns")
        );
        assert_eq!(back, vec![review]);
    }

    #[test]
    fn the_concept_a_wrong_mark_was_mixed_up_with_loads_back() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        let other = g.nodes()[0].id;
        let review = review_of(&g, &[Mark::Covered, Mark::Wrong], Rating::Again)
            .with_mixed_up_with(&[Some(other), Some(other)])
            .unwrap();
        store.add_review(&review).unwrap();

        let back = store.reviews_for_node(review.node_id).unwrap();
        assert_eq!(back[0].marks[0].mixed_up_with, None);
        assert_eq!(back[0].marks[1].mixed_up_with, Some(other));
        assert_eq!(back, vec![review]);
    }

    /// A database at schema step 6 has marks without the column: opening it
    /// adds the column and the old marks read back as mixed up with nothing.
    #[test]
    fn old_marks_gain_no_mixed_up_with() {
        let db = TempDb::new();
        let (map_id, node_id, review_id) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        {
            let conn = Connection::open(&db.0).unwrap();
            for step in &MIGRATIONS[..6] {
                conn.execute_batch(step).unwrap();
            }
            conn.pragma_update(None, "user_version", 6).unwrap();
            conn.execute(
                "INSERT INTO maps (id, name, created, updated) VALUES (?1, 'Old', 1, 1)",
                params![map_id.as_bytes()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO reviews
                     (id, map_id, node_id, started, finished, answer, gave_up, rating, created, updated)
                 VALUES (?1, ?2, ?3, 1, 2, 'old answer', 0, 1, 2, 2)",
                params![review_id.as_bytes(), map_id.as_bytes(), node_id.as_bytes()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO review_marks (review_id, position, key_point_id, text, mark, note)
                 VALUES (?1, 0, ?2, 'a point', 'wrong', 'a note')",
                params![review_id.as_bytes(), Uuid::now_v7().as_bytes()],
            )
            .unwrap();
        }
        let store = Store::open(&db.0).unwrap();
        let reviews = store.reviews_for_node(node_id).unwrap();
        assert_eq!(reviews[0].marks[0].note.as_deref(), Some("a note"));
        assert_eq!(reviews[0].marks[0].mixed_up_with, None);
    }

    /// A database at schema step 4 has marks without notes: opening it adds
    /// the column and the old marks read back with no note.
    #[test]
    fn old_marks_gain_an_empty_note() {
        let db = TempDb::new();
        let (map_id, node_id, review_id) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        {
            let conn = Connection::open(&db.0).unwrap();
            for step in &MIGRATIONS[..4] {
                conn.execute_batch(step).unwrap();
            }
            conn.pragma_update(None, "user_version", 4).unwrap();
            conn.execute(
                "INSERT INTO maps (id, name, created, updated) VALUES (?1, 'Old', 1, 1)",
                params![map_id.as_bytes()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO reviews
                     (id, map_id, node_id, started, finished, answer, gave_up, rating, created, updated)
                 VALUES (?1, ?2, ?3, 1, 2, 'old answer', 0, 1, 2, 2)",
                params![review_id.as_bytes(), map_id.as_bytes(), node_id.as_bytes()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO review_marks (review_id, position, key_point_id, text, mark)
                 VALUES (?1, 0, ?2, 'a point', 'wrong')",
                params![review_id.as_bytes(), Uuid::now_v7().as_bytes()],
            )
            .unwrap();
        }
        let store = Store::open(&db.0).unwrap();
        let reviews = store.reviews_for_node(node_id).unwrap();
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].marks.len(), 1);
        assert_eq!(reviews[0].marks[0].mark, Mark::Wrong);
        assert_eq!(reviews[0].marks[0].note, None);
    }

    #[test]
    fn reviews_come_back_newest_first_and_per_concept() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        let mut old = review_of(&g, &[Mark::Missed, Mark::Missed], Rating::Again);
        old.finished = 1_000;
        let mut new = review_of(&g, &[Mark::Covered, Mark::Covered], Rating::Good);
        new.finished = 2_000;
        // Saved newest first, to show the order doesn't come from saving.
        store.add_review(&new).unwrap();
        store.add_review(&old).unwrap();

        let loaded = store.reviews_for_node(new.node_id).unwrap();
        assert_eq!(loaded, vec![new, old]);
        assert_eq!(loaded[0].marks.len(), 2);
        assert!(store.reviews_for_node(g.nodes()[0].id).unwrap().is_empty());
    }

    #[test]
    fn reviews_survive_deleting_and_restoring_their_concept() {
        let mut store = Store::open_in_memory().unwrap();
        let mut g = sample_map();
        store.save_map(&g).unwrap();
        let review = review_of(&g, &[Mark::Partial, Mark::Covered], Rating::Hard);
        store.add_review(&review).unwrap();

        // Delete the concept and its key points, and save.
        let node_id = review.node_id;
        g.remove_node(node_id).unwrap();
        store.save_map(&g).unwrap();
        assert_eq!(store.reviews_for_node(node_id).unwrap(), vec![review]);
    }

    #[test]
    fn deleting_a_map_deletes_its_reviews() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        let review = review_of(&g, &[Mark::Covered, Mark::Covered], Rating::Good);
        store.add_review(&review).unwrap();

        assert!(store.delete_map(g.map().id).unwrap());
        assert_eq!(count(&store, "reviews"), 0);
        assert_eq!(count(&store, "review_marks"), 0);
        assert!(store.reviews_for_node(review.node_id).unwrap().is_empty());
    }

    #[test]
    fn reviews_for_a_map_cover_all_its_concepts_and_no_other_map() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        let other = sample_map().duplicate("Other");
        store.save_map(&g).unwrap();
        store.save_map(&other).unwrap();

        // Two reviews of "Matrices" in the first map, one in the other map.
        let mut older = review_of(&g, &[Mark::Missed, Mark::Missed], Rating::Again);
        older.finished = 1_000;
        let mut newer = review_of(&g, &[Mark::Covered, Mark::Covered], Rating::Good);
        newer.finished = 2_000;
        let elsewhere = review_of(&other, &[Mark::Partial, Mark::Partial], Rating::Hard);
        for review in [&older, &newer, &elsewhere] {
            store.add_review(review).unwrap();
        }

        let loaded = store.reviews_for_map(g.map().id).unwrap();
        assert_eq!(loaded, vec![newer, older]);
        assert_eq!(loaded[1].marks.len(), 2);
        assert_eq!(
            store.reviews_for_map(other.map().id).unwrap(),
            vec![elsewhere]
        );
    }

    #[test]
    fn a_review_of_an_unsaved_map_or_with_a_used_id_is_refused() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        let review = review_of(&g, &[Mark::Covered, Mark::Covered], Rating::Good);
        // The map was never saved.
        assert!(store.add_review(&review).is_err());
        assert_eq!(count(&store, "reviews"), 0);

        store.save_map(&g).unwrap();
        store.add_review(&review).unwrap();
        assert!(store.add_review(&review).is_err());
        assert_eq!(count(&store, "reviews"), 1);
        assert_eq!(count(&store, "review_marks"), 2);
    }

    /// A database from before reviews: opening it adds the empty tables and
    /// keeps the maps.
    #[test]
    fn old_database_gains_empty_reviews() {
        let db = TempDb::new();
        let (map_id, node_id) = (Uuid::now_v7(), Uuid::now_v7());
        {
            let conn = Connection::open(&db.0).unwrap();
            for step in &MIGRATIONS[..3] {
                conn.execute_batch(step).unwrap();
            }
            conn.pragma_update(None, "user_version", 3).unwrap();
            conn.execute(
                "INSERT INTO maps (id, name, created, updated) VALUES (?1, 'Old', 1, 1)",
                params![map_id.as_bytes()],
            )
            .unwrap();
        }
        let store = Store::open(&db.0).unwrap();
        assert!(store.load_map(map_id).unwrap().is_some());
        assert!(store.reviews_for_node(node_id).unwrap().is_empty());
        assert_eq!(count(&store, "reviews"), 0);
    }

    #[test]
    fn uses_any_review_id_finds_a_saved_review() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        let review = review_of(&g, &[Mark::Covered, Mark::Covered], Rating::Good);
        assert!(!store.uses_any_review_id(&[]).unwrap());
        assert!(
            !store
                .uses_any_review_id(std::slice::from_ref(&review))
                .unwrap()
        );
        store.add_review(&review).unwrap();
        assert!(store.uses_any_review_id(&[review]).unwrap());
    }

    #[test]
    fn import_map_saves_the_map_and_its_reviews() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        let first = review_of(&g, &[Mark::Covered, Mark::Wrong], Rating::Again);
        let second = review_of(&g, &[Mark::Covered, Mark::Covered], Rating::Good);
        store
            .import_map(&g, &[first.clone(), second.clone()], &[])
            .unwrap();
        assert_eq!(store.load_map(g.map().id).unwrap(), Some(g.clone()));
        let mut saved = store.reviews_for_map(g.map().id).unwrap();
        saved.sort_by_key(|r| r.id);
        let mut expected = [first, second];
        expected.sort_by_key(|r| r.id);
        assert_eq!(saved, expected);
    }

    #[test]
    fn a_failed_import_leaves_no_map_behind() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        let review = review_of(&g, &[Mark::Covered, Mark::Covered], Rating::Good);
        // The same review twice: the second insert hits the used ID.
        assert!(
            store
                .import_map(&g, &[review.clone(), review], &[])
                .is_err()
        );
        assert_eq!(count(&store, "maps"), 0);
        assert_eq!(count(&store, "nodes"), 0);
        assert_eq!(count(&store, "reviews"), 0);
        assert_eq!(count(&store, "review_marks"), 0);
    }

    /// A ⚠ review saved in `store`, with the card it makes.
    fn saved_card(store: &mut Store, g: &MapGraph) -> (Review, crate::card::Card) {
        let review = review_of(g, &[Mark::Covered, Mark::Wrong], Rating::Again);
        store.add_review(&review).unwrap();
        let card = crate::card::cards(g, std::slice::from_ref(&review), &[])
            .pop()
            .unwrap();
        (review, card)
    }

    #[test]
    fn a_card_answer_loads_back_newest_first() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        let (_, card) = saved_card(&mut store, &g);
        let mut first = CardAnswer::new(&card, "because rows", true);
        first.answered = 10;
        let mut second = CardAnswer::new(&card, "", false);
        second.answered = 20;
        store.add_card_answer(&first).unwrap();
        store.add_card_answer(&second).unwrap();

        assert_eq!(count(&store, "card_answers"), 2);
        assert_eq!(
            store.card_answers_for_map(g.map().id).unwrap(),
            vec![second, first]
        );
        assert!(
            store
                .card_answers_for_map(Uuid::now_v7())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn an_answer_to_an_unknown_review_or_with_a_used_id_is_refused() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        let (_, card) = saved_card(&mut store, &g);

        let mut stray = CardAnswer::new(&card, "x", true);
        stray.review_id = Uuid::now_v7();
        assert!(store.add_card_answer(&stray).is_err());

        let answer = CardAnswer::new(&card, "x", true);
        store.add_card_answer(&answer).unwrap();
        assert!(store.add_card_answer(&answer).is_err());
        assert_eq!(count(&store, "card_answers"), 1);
    }

    #[test]
    fn deleting_a_map_deletes_its_card_answers() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        let (_, card) = saved_card(&mut store, &g);
        store
            .add_card_answer(&CardAnswer::new(&card, "x", true))
            .unwrap();
        store.delete_map(g.map().id).unwrap();
        assert_eq!(count(&store, "card_answers"), 0);
    }

    #[test]
    fn card_answers_survive_deleting_and_restoring_their_concept() {
        let mut store = Store::open_in_memory().unwrap();
        let mut g = sample_map();
        store.save_map(&g).unwrap();
        let (_, card) = saved_card(&mut store, &g);
        store
            .add_card_answer(&CardAnswer::new(&card, "x", true))
            .unwrap();
        // No foreign key to the concept: saving the map without it keeps
        // the answers.
        g.remove_node(card.node_id);
        store.save_map(&g).unwrap();
        assert_eq!(store.card_answers_for_map(g.map().id).unwrap().len(), 1);
    }

    #[test]
    fn uses_any_card_answer_id_finds_a_saved_answer() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        let (_, card) = saved_card(&mut store, &g);
        let answer = CardAnswer::new(&card, "x", true);
        assert!(!store.uses_any_card_answer_id(&[]).unwrap());
        assert!(
            !store
                .uses_any_card_answer_id(std::slice::from_ref(&answer))
                .unwrap()
        );
        store.add_card_answer(&answer).unwrap();
        assert!(store.uses_any_card_answer_id(&[answer]).unwrap());
    }

    #[test]
    fn import_map_saves_the_card_answers_and_a_bad_one_undoes_it_all() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        let review = review_of(&g, &[Mark::Covered, Mark::Wrong], Rating::Again);
        let card = crate::card::cards(&g, std::slice::from_ref(&review), &[])
            .pop()
            .unwrap();
        let answer = CardAnswer::new(&card, "x", true);

        store
            .import_map(
                &g,
                std::slice::from_ref(&review),
                std::slice::from_ref(&answer),
            )
            .unwrap();
        assert_eq!(
            store.card_answers_for_map(g.map().id).unwrap(),
            vec![answer.clone()]
        );
        store.delete_map(g.map().id).unwrap();

        // The same answer twice: the second insert hits the used ID.
        assert!(
            store
                .import_map(&g, &[review], &[answer.clone(), answer])
                .is_err()
        );
        assert_eq!(count(&store, "maps"), 0);
        assert_eq!(count(&store, "reviews"), 0);
        assert_eq!(count(&store, "card_answers"), 0);
    }
}
