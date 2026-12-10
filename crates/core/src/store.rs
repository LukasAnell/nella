//! SQLite storage for maps.
//!
//! IDs are stored as 16-byte blobs (the layout rusqlite's own `uuid` feature
//! uses), timestamps as integer milliseconds. A map is always saved whole, in
//! one transaction, so a crash mid-save leaves the previous save intact.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, ToSql, params};
use uuid::Uuid;

use crate::model::{Edge, EdgeKind, LoadError, Map, MapGraph, Node};

/// Schema steps, oldest first; `PRAGMA user_version` counts how many have
/// run. Never change a step once it has shipped — append a new one.
const MIGRATIONS: &[&str] = &[r#"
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
"#];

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
            other => Err(FromSqlError::Other(
                format!("unknown edge kind {other:?}").into(),
            )),
        }
    }
}

fn uuid(row: &Row<'_>, idx: usize) -> rusqlite::Result<Uuid> {
    Ok(Uuid::from_bytes(row.get(idx)?))
}

/// An open nella database.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Opens (or creates) the database file and brings its schema up to date.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::init(Connection::open(path)?)
    }

    /// A throwaway database, for tests.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self, StoreError> {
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
        Ok(Self { conn })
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
            "SELECT id, map_id, title, notes, x, y, created, updated
             FROM nodes WHERE map_id = ?1 ORDER BY rowid",
        )?;
        let nodes = stmt
            .query_map(params![id.as_bytes()], |row| {
                Ok(Node {
                    id: uuid(row, 0)?,
                    map_id: uuid(row, 1)?,
                    title: row.get(2)?,
                    notes: row.get(3)?,
                    x: row.get(4)?,
                    y: row.get(5)?,
                    created: row.get(6)?,
                    updated: row.get(7)?,
                })
            })?
            .collect::<Result<_, _>>()?;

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

        Ok(Some(MapGraph::from_parts(map, nodes, edges)?))
    }

    /// Writes the whole map in one transaction: inserts new records, updates
    /// changed ones, deletes ones no longer in the map.
    pub fn save_map(&mut self, graph: &MapGraph) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let map = graph.map();
        tx.execute(
            "INSERT INTO maps (id, name, created, updated) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name, created = excluded.created, updated = excluded.updated",
            params![map.id.as_bytes(), map.name, map.created, map.updated],
        )?;

        // Upserts (not INSERT OR REPLACE): replacing would delete the old row
        // first and cascade-delete its links.
        {
            let mut upsert = tx.prepare(
                "INSERT INTO nodes (id, map_id, title, notes, x, y, created, updated)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                     map_id = excluded.map_id, title = excluded.title, notes = excluded.notes,
                     x = excluded.x, y = excluded.y,
                     created = excluded.created, updated = excluded.updated",
            )?;
            for n in graph.nodes() {
                upsert.execute(params![
                    n.id.as_bytes(),
                    n.map_id.as_bytes(),
                    n.title,
                    n.notes,
                    n.x,
                    n.y,
                    n.created,
                    n.updated,
                ])?;
            }
        }
        // Deleting a node also deletes its stored links (ON DELETE CASCADE).
        delete_missing(&tx, "nodes", map.id, graph.nodes().iter().map(|n| n.id))?;

        {
            let mut upsert = tx.prepare(
                "INSERT INTO edges (id, map_id, from_node, to_node, kind, created, updated)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                     map_id = excluded.map_id, from_node = excluded.from_node,
                     to_node = excluded.to_node, kind = excluded.kind,
                     created = excluded.created, updated = excluded.updated",
            )?;
            for e in graph.edges() {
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
        delete_missing(&tx, "edges", map.id, graph.edges().iter().map(|e| e.id))?;

        tx.commit()?;
        Ok(())
    }

    /// Whether any ID of the map, its nodes or its links is already in the
    /// database. Check before saving a map from outside (an import):
    /// [`save_map`](Self::save_map) would update a record of another map
    /// that has the same ID, moving it into this one.
    pub fn uses_any_id(&self, graph: &MapGraph) -> Result<bool, StoreError> {
        let tables = [
            ("maps", vec![graph.map().id]),
            ("nodes", graph.nodes().iter().map(|n| n.id).collect()),
            ("edges", graph.edges().iter().map(|e| e.id).collect()),
        ];
        for (table, ids) in tables {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT EXISTS(SELECT 1 FROM {table} WHERE id = ?1)"
            ))?;
            for id in ids {
                if stmt.query_row(params![id.as_bytes()], |row| row.get::<_, bool>(0))? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Deletes the map with all its nodes and links. Returns `false` if there
    /// was no such map.
    pub fn delete_map(&self, id: Uuid) -> Result<bool, StoreError> {
        let deleted = self
            .conn
            .execute("DELETE FROM maps WHERE id = ?1", params![id.as_bytes()])?;
        Ok(deleted > 0)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Linear algebra: vectors → matrices → determinants, plus an unlinked node.
    fn sample_map() -> MapGraph {
        let mut g = MapGraph::new("Linear algebra");
        let v = g.add_node("Vectors", 0., 0.);
        let m = g.add_node("Matrices", 10., 106.);
        let d = g.add_node("Determinants", -5.5, 212.25);
        g.add_node("Notation", 400., 0.);
        g.set_notes(m, "Linear maps written as grids of numbers");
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
    fn unknown_link_kind_is_an_error() {
        let mut store = Store::open_in_memory().unwrap();
        let g = sample_map();
        store.save_map(&g).unwrap();
        store
            .conn
            .execute("UPDATE edges SET kind = 'related'", [])
            .unwrap();
        assert!(matches!(
            store.load_map(g.map().id),
            Err(StoreError::Sqlite(_))
        ));
    }
}
