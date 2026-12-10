use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use uuid::Uuid;

/// Milliseconds since the Unix epoch (UTC).
pub type Millis = i64;

pub fn now_millis() -> Millis {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as Millis)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Map {
    pub id: Uuid,
    pub name: String,
    pub created: Millis,
    pub updated: Millis,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: Uuid,
    pub map_id: Uuid,
    pub title: String,
    pub notes: String,
    /// Top-left corner in graph space.
    pub x: f32,
    pub y: f32,
    pub created: Millis,
    pub updated: Millis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EdgeKind {
    /// `from_node` must be learned before `to_node`.
    Requires,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub id: Uuid,
    pub map_id: Uuid,
    /// The prerequisite.
    pub from_node: Uuid,
    /// The dependent.
    pub to_node: Uuid,
    pub kind: EdgeKind,
    pub created: Millis,
    pub updated: Millis,
}

/// Why a requires-link was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    UnknownNode(Uuid),
    SameNode,
    AlreadyLinked,
    WouldCreateCycle,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownNode(id) => write!(f, "node {id} is not in this map"),
            Self::SameNode => write!(f, "a concept can't require itself"),
            Self::AlreadyLinked => write!(f, "these concepts are already linked"),
            Self::WouldCreateCycle => write!(f, "this link would create a cycle"),
        }
    }
}

impl std::error::Error for LinkError {}

/// Why stored records don't form a valid map (see [`MapGraph::from_parts`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// A node or link belongs to a different map.
    WrongMap(Uuid),
    /// Two records share this ID.
    DuplicateId(Uuid),
    /// This link would be refused by [`MapGraph::add_requires`].
    BadLink { id: Uuid, reason: LinkError },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongMap(id) => write!(f, "record {id} belongs to another map"),
            Self::DuplicateId(id) => write!(f, "ID {id} is used twice"),
            Self::BadLink { id, reason } => write!(f, "link {id} is invalid: {reason}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// One map with its nodes and links. Links never form a cycle.
#[derive(Debug, Clone, PartialEq)]
pub struct MapGraph {
    map: Map,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

impl MapGraph {
    pub fn new(name: impl Into<String>) -> Self {
        let now = now_millis();
        Self {
            map: Map {
                id: Uuid::now_v7(),
                name: name.into(),
                created: now,
                updated: now,
            },
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }

    /// Rebuilds a map from stored records, checking everything
    /// [`add_requires`](Self::add_requires) would: IDs unique, every record
    /// in this map, links between existing nodes, no duplicates, no cycles.
    /// Nodes and links keep the given order.
    pub fn from_parts(map: Map, nodes: Vec<Node>, edges: Vec<Edge>) -> Result<Self, LoadError> {
        let mut ids = HashSet::new();
        let records = nodes
            .iter()
            .map(|n| (n.id, n.map_id))
            .chain(edges.iter().map(|e| (e.id, e.map_id)));
        for (id, map_id) in records {
            if map_id != map.id {
                return Err(LoadError::WrongMap(id));
            }
            if !ids.insert(id) {
                return Err(LoadError::DuplicateId(id));
            }
        }
        let mut graph = Self {
            map,
            nodes,
            edges: Vec::with_capacity(edges.len()),
        };
        for edge in edges {
            graph
                .check_requires(edge.from_node, edge.to_node)
                .map_err(|reason| LoadError::BadLink {
                    id: edge.id,
                    reason,
                })?;
            graph.edges.push(edge);
        }
        Ok(graph)
    }

    pub fn map(&self) -> &Map {
        &self.map
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    pub fn node(&self, id: Uuid) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn rename(&mut self, name: impl Into<String>) {
        self.map.name = name.into();
        self.map.updated = now_millis();
    }

    /// Adds a node with empty notes and returns its ID.
    pub fn add_node(&mut self, title: impl Into<String>, x: f32, y: f32) -> Uuid {
        let now = now_millis();
        let id = Uuid::now_v7();
        self.nodes.push(Node {
            id,
            map_id: self.map.id,
            title: title.into(),
            notes: String::new(),
            x,
            y,
            created: now,
            updated: now,
        });
        self.map.updated = now;
        id
    }

    /// Returns `false` if the map has no such node.
    pub fn rename_node(&mut self, id: Uuid, title: impl Into<String>) -> bool {
        self.edit_node(id, |n| n.title = title.into())
    }

    /// Returns `false` if the map has no such node.
    pub fn set_notes(&mut self, id: Uuid, notes: impl Into<String>) -> bool {
        self.edit_node(id, |n| n.notes = notes.into())
    }

    /// Returns `false` if the map has no such node.
    pub fn move_node(&mut self, id: Uuid, x: f32, y: f32) -> bool {
        self.edit_node(id, |n| (n.x, n.y) = (x, y))
    }

    fn edit_node(&mut self, id: Uuid, edit: impl FnOnce(&mut Node)) -> bool {
        let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) else {
            return false;
        };
        let now = now_millis();
        node.updated = now;
        edit(node);
        self.map.updated = now;
        true
    }

    /// Removes the node and every link touching it; returns both (for undo).
    pub fn remove_node(&mut self, id: Uuid) -> Option<(Node, Vec<Edge>)> {
        let index = self.nodes.iter().position(|n| n.id == id)?;
        let node = self.nodes.remove(index);
        let (removed, kept): (Vec<Edge>, Vec<Edge>) = std::mem::take(&mut self.edges)
            .into_iter()
            .partition(|e| e.from_node == id || e.to_node == id);
        self.edges = kept;
        self.map.updated = now_millis();
        Some((node, removed))
    }

    /// Links `prerequisite` → `dependent` and returns the link's ID, unless
    /// [`check_requires`](Self::check_requires) refuses it.
    pub fn add_requires(&mut self, prerequisite: Uuid, dependent: Uuid) -> Result<Uuid, LinkError> {
        self.check_requires(prerequisite, dependent)?;
        let now = now_millis();
        let id = Uuid::now_v7();
        self.edges.push(Edge {
            id,
            map_id: self.map.id,
            from_node: prerequisite,
            to_node: dependent,
            kind: EdgeKind::Requires,
            created: now,
            updated: now,
        });
        self.map.updated = now;
        Ok(id)
    }

    /// Whether [`add_requires`](Self::add_requires) would accept this link,
    /// without changing anything — lets the UI show a refusal mid-drag.
    pub fn check_requires(&self, prerequisite: Uuid, dependent: Uuid) -> Result<(), LinkError> {
        for id in [prerequisite, dependent] {
            if self.node(id).is_none() {
                return Err(LinkError::UnknownNode(id));
            }
        }
        if prerequisite == dependent {
            return Err(LinkError::SameNode);
        }
        let exists = self.edges.iter().any(|e| {
            e.kind == EdgeKind::Requires && e.from_node == prerequisite && e.to_node == dependent
        });
        if exists {
            return Err(LinkError::AlreadyLinked);
        }
        // The new link closes a cycle iff the prerequisite already depends,
        // directly or indirectly, on the dependent.
        if self.requires_path(dependent, prerequisite) {
            return Err(LinkError::WouldCreateCycle);
        }
        Ok(())
    }

    /// Whether `to` is reachable from `from` along requires-links
    /// (prerequisite → dependent).
    fn requires_path(&self, from: Uuid, to: Uuid) -> bool {
        let mut dependents: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for e in self.edges.iter().filter(|e| e.kind == EdgeKind::Requires) {
            dependents.entry(e.from_node).or_default().push(e.to_node);
        }
        let mut seen = HashSet::new();
        let mut stack = vec![from];
        while let Some(n) = stack.pop() {
            if n == to {
                return true;
            }
            if seen.insert(n)
                && let Some(ds) = dependents.get(&n)
            {
                stack.extend(ds);
            }
        }
        false
    }

    /// Removes a link and returns it (for undo).
    pub fn remove_edge(&mut self, id: Uuid) -> Option<Edge> {
        let index = self.edges.iter().position(|e| e.id == id)?;
        self.map.updated = now_millis();
        Some(self.edges.remove(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Spacing, layout};

    fn map_with(titles: &[&str]) -> (MapGraph, Vec<Uuid>) {
        let mut g = MapGraph::new("Test");
        let ids = titles.iter().map(|t| g.add_node(*t, 0., 0.)).collect();
        (g, ids)
    }

    #[test]
    fn new_map_has_v7_id_and_timestamps() {
        let g = MapGraph::new("Linear algebra");
        assert_eq!(g.map().name, "Linear algebra");
        assert_eq!(g.map().id.get_version_num(), 7);
        assert!(g.map().created > 0);
        assert_eq!(g.map().created, g.map().updated);
    }

    #[test]
    fn added_node_belongs_to_the_map() {
        let (g, ids) = map_with(&["Vectors"]);
        let node = g.node(ids[0]).unwrap();
        assert_eq!(node.map_id, g.map().id);
        assert_eq!(node.title, "Vectors");
        assert_eq!(node.notes, "");
        assert_ne!(node.id, g.map().id);
    }

    #[test]
    fn edits_change_the_node() {
        let (mut g, ids) = map_with(&["Vectors"]);
        assert!(g.rename_node(ids[0], "Vector spaces"));
        assert!(g.set_notes(ids[0], "Closed under + and scaling"));
        assert!(g.move_node(ids[0], 10., 20.));
        let node = g.node(ids[0]).unwrap();
        assert_eq!(node.title, "Vector spaces");
        assert_eq!(node.notes, "Closed under + and scaling");
        assert_eq!((node.x, node.y), (10., 20.));
        assert!(node.updated >= node.created);
    }

    #[test]
    fn edits_to_a_missing_node_return_false() {
        let (mut g, _) = map_with(&["Vectors"]);
        let missing = Uuid::now_v7();
        assert!(!g.rename_node(missing, "x"));
        assert!(!g.set_notes(missing, "x"));
        assert!(!g.move_node(missing, 1., 1.));
        assert_eq!(g.remove_node(missing), None);
    }

    #[test]
    fn requires_link_is_added() {
        let (mut g, ids) = map_with(&["Vectors", "Matrices"]);
        let id = g.add_requires(ids[0], ids[1]).unwrap();
        let edge = &g.edges()[0];
        assert_eq!(edge.id, id);
        assert_eq!((edge.from_node, edge.to_node), (ids[0], ids[1]));
        assert_eq!(edge.kind, EdgeKind::Requires);
        assert_eq!(edge.map_id, g.map().id);
    }

    #[test]
    fn self_link_is_refused() {
        let (mut g, ids) = map_with(&["Vectors"]);
        assert_eq!(g.add_requires(ids[0], ids[0]), Err(LinkError::SameNode));
        assert!(g.edges().is_empty());
    }

    #[test]
    fn link_to_unknown_node_is_refused() {
        let (mut g, ids) = map_with(&["Vectors"]);
        let missing = Uuid::now_v7();
        assert_eq!(
            g.add_requires(ids[0], missing),
            Err(LinkError::UnknownNode(missing))
        );
    }

    #[test]
    fn duplicate_link_is_refused() {
        let (mut g, ids) = map_with(&["Vectors", "Matrices"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        assert_eq!(
            g.add_requires(ids[0], ids[1]),
            Err(LinkError::AlreadyLinked)
        );
        assert_eq!(g.edges().len(), 1);
    }

    #[test]
    fn reverse_link_is_a_cycle() {
        let (mut g, ids) = map_with(&["Vectors", "Matrices"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        assert_eq!(
            g.add_requires(ids[1], ids[0]),
            Err(LinkError::WouldCreateCycle)
        );
    }

    #[test]
    fn long_cycle_is_refused() {
        let (mut g, ids) = map_with(&["a", "b", "c", "d"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        g.add_requires(ids[1], ids[2]).unwrap();
        g.add_requires(ids[2], ids[3]).unwrap();
        assert_eq!(
            g.add_requires(ids[3], ids[0]),
            Err(LinkError::WouldCreateCycle)
        );
    }

    #[test]
    fn diamond_and_shortcut_are_allowed() {
        let (mut g, ids) = map_with(&["a", "b", "c", "d"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        g.add_requires(ids[0], ids[2]).unwrap();
        g.add_requires(ids[1], ids[3]).unwrap();
        g.add_requires(ids[2], ids[3]).unwrap();
        // a → d is redundant but not a cycle.
        assert!(g.add_requires(ids[0], ids[3]).is_ok());
    }

    #[test]
    fn check_requires_changes_nothing() {
        let (g, ids) = map_with(&["Vectors", "Matrices"]);
        let before = g.clone();
        assert_eq!(g.check_requires(ids[0], ids[1]), Ok(()));
        assert_eq!(g, before);
    }

    #[test]
    fn removing_a_node_removes_its_links() {
        let (mut g, ids) = map_with(&["a", "b", "c"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        g.add_requires(ids[1], ids[2]).unwrap();
        let keep = g.add_requires(ids[0], ids[2]).unwrap();
        let (node, removed) = g.remove_node(ids[1]).unwrap();
        assert_eq!(node.id, ids[1]);
        assert_eq!(removed.len(), 2);
        assert_eq!(g.nodes().len(), 2);
        assert_eq!(g.edges().len(), 1);
        assert_eq!(g.edges()[0].id, keep);
    }

    #[test]
    fn removing_a_link() {
        let (mut g, ids) = map_with(&["a", "b"]);
        let id = g.add_requires(ids[0], ids[1]).unwrap();
        assert_eq!(g.remove_edge(id).map(|e| e.id), Some(id));
        assert!(g.edges().is_empty());
        assert_eq!(g.remove_edge(id), None);
        // With the link gone, the reverse link is allowed.
        assert!(g.add_requires(ids[1], ids[0]).is_ok());
    }

    /// Whatever links are attempted, the accepted ones can always be laid out.
    #[test]
    fn random_links_never_break_layout() {
        let n = 40;
        let titles: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
        let titles: Vec<&str> = titles.iter().map(String::as_str).collect();
        let (mut g, ids) = map_with(&titles);
        let mut seed: u64 = 0x5eed;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n
        };
        let mut refused_cycles = 0;
        for _ in 0..400 {
            let (a, b) = (next(), next());
            if g.add_requires(ids[a], ids[b]) == Err(LinkError::WouldCreateCycle) {
                refused_cycles += 1;
            }
        }
        assert!(refused_cycles > 0, "the test should exercise cycle refusal");
        let index: HashMap<Uuid, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let edges: Vec<(usize, usize)> = g
            .edges()
            .iter()
            .map(|e| (index[&e.from_node], index[&e.to_node]))
            .collect();
        assert!(layout(n, &edges, &Spacing::default()).is_ok());
    }

    /// A map a → b → c, split into the records `from_parts` takes.
    fn chain_parts() -> (Map, Vec<Node>, Vec<Edge>) {
        let (mut g, ids) = map_with(&["a", "b", "c"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        g.add_requires(ids[1], ids[2]).unwrap();
        (g.map().clone(), g.nodes().to_vec(), g.edges().to_vec())
    }

    #[test]
    fn from_parts_rebuilds_the_same_map() {
        let (map, nodes, edges) = chain_parts();
        let g = MapGraph::from_parts(map.clone(), nodes.clone(), edges.clone()).unwrap();
        assert_eq!(g.map(), &map);
        assert_eq!(g.nodes(), nodes.as_slice());
        assert_eq!(g.edges(), edges.as_slice());
    }

    #[test]
    fn from_parts_refuses_a_cycle() {
        let (map, nodes, mut edges) = chain_parts();
        let mut back = edges[0].clone();
        back.id = Uuid::now_v7();
        (back.from_node, back.to_node) = (nodes[2].id, nodes[0].id);
        edges.push(back.clone());
        assert_eq!(
            MapGraph::from_parts(map, nodes, edges),
            Err(LoadError::BadLink {
                id: back.id,
                reason: LinkError::WouldCreateCycle,
            })
        );
    }

    #[test]
    fn from_parts_refuses_a_link_to_a_missing_node() {
        let (map, mut nodes, edges) = chain_parts();
        let gone = nodes.remove(2).id;
        assert_eq!(
            MapGraph::from_parts(map, nodes, edges.clone()),
            Err(LoadError::BadLink {
                id: edges[1].id,
                reason: LinkError::UnknownNode(gone),
            })
        );
    }

    #[test]
    fn from_parts_refuses_records_of_another_map() {
        let (map, mut nodes, edges) = chain_parts();
        nodes[1].map_id = Uuid::now_v7();
        let id = nodes[1].id;
        assert_eq!(
            MapGraph::from_parts(map, nodes, edges),
            Err(LoadError::WrongMap(id))
        );
    }

    #[test]
    fn from_parts_refuses_duplicate_ids() {
        let (map, mut nodes, edges) = chain_parts();
        nodes.push(nodes[0].clone());
        let id = nodes[0].id;
        assert_eq!(
            MapGraph::from_parts(map, nodes, edges),
            Err(LoadError::DuplicateId(id))
        );
    }
}
