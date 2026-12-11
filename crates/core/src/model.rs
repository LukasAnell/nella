use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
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

/// One item of a concept's reference checklist. It belongs to a node; the
/// node's `key_points` list holds the order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPoint {
    pub id: Uuid,
    pub text: String,
    pub created: Millis,
    pub updated: Millis,
}

/// A color label for a concept, from a small fixed palette so the app can
/// pick shades that read well in every theme. Stored and exported by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tint {
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
}

impl Tint {
    /// Every color, in the order a menu lists them.
    pub const ALL: [Tint; 8] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Teal,
        Self::Blue,
        Self::Purple,
        Self::Pink,
    ];

    /// The color's name, as written to the database and to export files.
    pub fn name(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Teal => "teal",
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Pink => "pink",
        }
    }

    /// The color called `name`, if there is one.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: Uuid,
    pub map_id: Uuid,
    pub title: String,
    pub notes: String,
    /// The short reference explanation reviews are graded against; empty
    /// until one is written.
    pub reference: String,
    /// The reference as a checklist, in order.
    pub key_points: Vec<KeyPoint>,
    /// A locked reference: `History` refuses to change the reference and key
    /// points, so neither a hand edit nor Generate can overwrite them.
    pub reference_locked: bool,
    /// The concept's color label, if it has one.
    pub color: Option<Tint>,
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
    /// The two concepts are easy to mix up. Has no direction (which end is
    /// `from_node` carries no meaning) and never affects unlocking.
    Related,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub id: Uuid,
    pub map_id: Uuid,
    /// The prerequisite (for a related link: the end it was drawn from).
    pub from_node: Uuid,
    /// The dependent (for a related link: the end it was drawn to).
    pub to_node: Uuid,
    pub kind: EdgeKind,
    pub created: Millis,
    pub updated: Millis,
}

impl Edge {
    /// Whether this link joins `a` and `b`, in either direction.
    pub fn joins(&self, a: Uuid, b: Uuid) -> bool {
        (self.from_node == a && self.to_node == b) || (self.from_node == b && self.to_node == a)
    }
}

/// Why a link was refused.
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
            Self::SameNode => write!(f, "a concept can't be linked to itself"),
            Self::AlreadyLinked => write!(f, "these concepts are already linked"),
            Self::WouldCreateCycle => write!(f, "this link would create a cycle"),
        }
    }
}

impl std::error::Error for LinkError {}

/// Why stored records don't form a valid map (see [`MapGraph::from_parts`]),
/// or why a removed record can't be put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// A node or link belongs to a different map.
    WrongMap(Uuid),
    /// Two records share this ID.
    DuplicateId(Uuid),
    /// This link would be refused by [`MapGraph::add_requires`] or
    /// [`MapGraph::add_related`].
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

/// A node taken out of a map, with its links and where each one was, so
/// [`MapGraph::restore_node`] can put everything back in the same order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RemovedNode {
    /// Position in the map's node list.
    pub index: usize,
    pub node: Node,
    /// The node's links with their positions in the link list, ascending.
    pub edges: Vec<(usize, Edge)>,
}

/// A stamp that changes whenever the thing it belongs to is edited, so a
/// cache can tell cheaply that it is out of date. Stamps come from one
/// counter for the whole process, so two graphs (or a graph and its clone
/// after different edits) never share one. Every stamp is equal to every
/// other: comparing two graphs compares what is in them, not their history.
#[derive(Debug, Clone, Copy)]
struct Stamp(u64);

impl Stamp {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl PartialEq for Stamp {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// One map with its nodes and links. Links never form a cycle.
#[derive(Debug, Clone, PartialEq)]
pub struct MapGraph {
    map: Map,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    /// Changes with every edit (`revision`).
    revision: Stamp,
    /// Changes with every edit except moving concepts (`content`).
    content: Stamp,
    /// Changes when a concept, a link or a key point is added or removed
    /// (`structure`).
    structure: Stamp,
}

/// How much an edit changes; each kind includes the ones before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Edit {
    /// Only where concepts are.
    Move,
    /// A text, a color or the order of key points.
    Content,
    /// A concept, a link or a key point added or removed.
    Structure,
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
            revision: Stamp::next(),
            content: Stamp::next(),
            structure: Stamp::next(),
        }
    }

    /// Rebuilds a map from stored records, checking everything
    /// [`add_requires`](Self::add_requires) would: IDs unique, every record
    /// in this map, links between existing nodes, no duplicates, no cycles.
    /// Nodes and links keep the given order.
    pub fn from_parts(map: Map, nodes: Vec<Node>, edges: Vec<Edge>) -> Result<Self, LoadError> {
        let mut ids = HashSet::new();
        // A key point belongs to its node's map.
        let records = nodes
            .iter()
            .flat_map(|n| {
                std::iter::once((n.id, n.map_id))
                    .chain(n.key_points.iter().map(|k| (k.id, n.map_id)))
            })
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
            revision: Stamp::next(),
            content: Stamp::next(),
            structure: Stamp::next(),
        };
        for edge in edges {
            graph
                .check_link(edge.kind, edge.from_node, edge.to_node)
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

    /// A number that is different after every edit of the map (a concept,
    /// key point or link added, changed, moved or removed, an undo or redo of
    /// one), and never repeats for another map. A cache of something worked
    /// out from the whole map is current while this is the same. Two equal
    /// numbers say nothing about whether two maps are equal.
    pub fn revision(&self) -> u64 {
        self.revision.0
    }

    /// Like [`revision`](Self::revision), but not changed by moving concepts:
    /// for what depends on the concepts' texts and colors, the links and the
    /// order, not on where the concepts are.
    pub fn content(&self) -> u64 {
        self.content.0
    }

    /// Like [`content`](Self::content), but changed only when a concept, a
    /// link or a key point is added or removed (an undo or redo of one too),
    /// not by editing a text or a color: for what depends on which concepts,
    /// links and key points there are.
    pub fn structure(&self) -> u64 {
        self.structure.0
    }

    /// Marks an edit; every method that changes the map calls it.
    fn touch(&mut self, edit: Edit) {
        self.revision = Stamp::next();
        if edit >= Edit::Content {
            self.content = self.revision;
        }
        if edit == Edit::Structure {
            self.structure = self.revision;
        }
    }

    /// The requires-links only, in link order.
    pub fn requires_edges(&self) -> impl Iterator<Item = &Edge> {
        self.edges.iter().filter(|e| e.kind == EdgeKind::Requires)
    }

    /// The related links only, in link order.
    pub fn related_edges(&self) -> impl Iterator<Item = &Edge> {
        self.edges.iter().filter(|e| e.kind == EdgeKind::Related)
    }

    pub fn node(&self, id: Uuid) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn rename(&mut self, name: impl Into<String>) {
        self.map.name = name.into();
        self.map.updated = now_millis();
        self.touch(Edit::Content);
    }

    /// Adds a node with empty notes and reference, no key points and an
    /// unlocked reference, and returns its ID.
    pub fn add_node(&mut self, title: impl Into<String>, x: f32, y: f32) -> Uuid {
        let now = now_millis();
        let id = Uuid::now_v7();
        self.nodes.push(Node {
            id,
            map_id: self.map.id,
            title: title.into(),
            notes: String::new(),
            reference: String::new(),
            key_points: Vec::new(),
            reference_locked: false,
            color: None,
            x,
            y,
            created: now,
            updated: now,
        });
        self.map.updated = now;
        self.touch(Edit::Structure);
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
    pub fn set_reference(&mut self, id: Uuid, reference: impl Into<String>) -> bool {
        self.edit_node(id, |n| n.reference = reference.into())
    }

    /// Locks or unlocks the node's reference. This only sets the flag; the
    /// refusal to edit a locked reference is in `History`. Returns `false` if
    /// the map has no such node.
    pub fn set_reference_locked(&mut self, id: Uuid, locked: bool) -> bool {
        self.edit_node(id, |n| n.reference_locked = locked)
    }

    /// Sets or clears the node's color label. Returns `false` if the map has
    /// no such node.
    pub fn set_color(&mut self, id: Uuid, color: Option<Tint>) -> bool {
        self.edit_node(id, |n| n.color = color)
    }

    /// Appends a key point to the node's checklist and returns its ID, or
    /// `None` if the map has no such node.
    pub fn add_key_point(&mut self, node: Uuid, text: impl Into<String>) -> Option<Uuid> {
        let id = Uuid::now_v7();
        let text = text.into();
        self.edit_node_as(node, Edit::Structure, |n| {
            // `edit_node_as` has already set `updated` to now.
            let now = n.updated;
            n.key_points.push(KeyPoint {
                id,
                text,
                created: now,
                updated: now,
            });
        })
        .then_some(id)
    }

    /// Returns `false` if the map has no such node, or the node no such key
    /// point.
    pub fn set_key_point(&mut self, node: Uuid, point: Uuid, text: impl Into<String>) -> bool {
        let exists = self
            .node(node)
            .is_some_and(|n| n.key_points.iter().any(|k| k.id == point));
        if !exists {
            return false;
        }
        let text = text.into();
        self.edit_node(node, |n| {
            let now = n.updated;
            if let Some(k) = n.key_points.iter_mut().find(|k| k.id == point) {
                k.text = text;
                k.updated = now;
            }
        })
    }

    /// Moves a key point to place `to` in the node's list (the last place if
    /// `to` is past the end). Returns where it was and where it is now, or
    /// `None` if the map has no such node, or the node no such key point.
    /// The node is marked as changed only if the point actually moved.
    pub fn move_key_point(&mut self, node: Uuid, point: Uuid, to: usize) -> Option<(usize, usize)> {
        let points = &self.node(node)?.key_points;
        let from = points.iter().position(|k| k.id == point)?;
        let to = to.min(points.len() - 1);
        if from != to {
            self.edit_node(node, |n| {
                let moved = n.key_points.remove(from);
                n.key_points.insert(to, moved);
            });
        }
        Some((from, to))
    }

    /// Removes a key point and returns it, or `None` if the map has no such
    /// node, or the node no such key point.
    pub fn remove_key_point(&mut self, node: Uuid, point: Uuid) -> Option<KeyPoint> {
        self.take_key_point(node, point).map(|(_, k)| k)
    }

    /// Like [`remove_key_point`](Self::remove_key_point), but also returns
    /// the key point's position, for
    /// [`restore_key_point`](Self::restore_key_point).
    pub(crate) fn take_key_point(&mut self, node: Uuid, point: Uuid) -> Option<(usize, KeyPoint)> {
        let index = self
            .node(node)?
            .key_points
            .iter()
            .position(|k| k.id == point)?;
        let mut removed = None;
        self.edit_node_as(node, Edit::Structure, |n| {
            removed = Some(n.key_points.remove(index))
        });
        removed.map(|k| (index, k))
    }

    /// Puts back a key point at `index` (or at the end, if the list is
    /// shorter), unless its ID is used. `created` is kept, `updated` is set
    /// to now. A node that isn't in the map is reported as
    /// [`LoadError::WrongMap`] for the key point.
    pub(crate) fn restore_key_point(
        &mut self,
        node: Uuid,
        index: usize,
        mut point: KeyPoint,
    ) -> Result<(), LoadError> {
        let Some(map_id) = self.node(node).map(|n| n.map_id) else {
            return Err(LoadError::WrongMap(point.id));
        };
        self.check_new_record(point.id, map_id)?;
        self.edit_node_as(node, Edit::Structure, |n| {
            point.updated = n.updated;
            let at = index.min(n.key_points.len());
            n.key_points.insert(at, point);
        });
        Ok(())
    }

    /// Returns `false` if the map has no such node.
    pub fn move_node(&mut self, id: Uuid, x: f32, y: f32) -> bool {
        self.edit_node_as(id, Edit::Move, |n| (n.x, n.y) = (x, y))
    }

    /// Moves many nodes at once, each to its place, in one pass over the
    /// map (calling [`move_node`](Self::move_node) for each would look every
    /// node up by scanning, which is quadratic for a whole map). If any ID is
    /// not in the map, returns `false` and moves nothing.
    pub fn move_nodes(&mut self, moves: &[(Uuid, (f32, f32))]) -> bool {
        let slot: HashMap<Uuid, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        let Some(slots) = moves
            .iter()
            .map(|(id, _)| slot.get(id).copied())
            .collect::<Option<Vec<usize>>>()
        else {
            return false;
        };
        let now = now_millis();
        for (&i, &(_, (x, y))) in slots.iter().zip(moves) {
            let node = &mut self.nodes[i];
            (node.x, node.y) = (x, y);
            node.updated = now;
        }
        if !moves.is_empty() {
            self.map.updated = now;
            self.touch(Edit::Move);
        }
        true
    }

    fn edit_node(&mut self, id: Uuid, edit: impl FnOnce(&mut Node)) -> bool {
        self.edit_node_as(id, Edit::Content, edit)
    }

    fn edit_node_as(&mut self, id: Uuid, kind: Edit, edit: impl FnOnce(&mut Node)) -> bool {
        let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) else {
            return false;
        };
        let now = now_millis();
        node.updated = now;
        edit(node);
        self.map.updated = now;
        self.touch(kind);
        true
    }

    /// Removes the node and every link touching it; returns both.
    pub fn remove_node(&mut self, id: Uuid) -> Option<(Node, Vec<Edge>)> {
        let removed = self.take_node(id)?;
        let edges = removed.edges.into_iter().map(|(_, e)| e).collect();
        Some((removed.node, edges))
    }

    /// Like [`remove_node`](Self::remove_node), but remembers positions so
    /// [`restore_node`](Self::restore_node) can undo it exactly.
    pub(crate) fn take_node(&mut self, id: Uuid) -> Option<RemovedNode> {
        let index = self.nodes.iter().position(|n| n.id == id)?;
        let node = self.nodes.remove(index);
        let mut edges = Vec::new();
        let mut kept = Vec::with_capacity(self.edges.len());
        for (i, e) in std::mem::take(&mut self.edges).into_iter().enumerate() {
            if e.from_node == id || e.to_node == id {
                edges.push((i, e));
            } else {
                kept.push(e);
            }
        }
        self.edges = kept;
        self.map.updated = now_millis();
        self.touch(Edit::Structure);
        Some(RemovedNode { index, node, edges })
    }

    /// Puts back a node from [`take_node`](Self::take_node) with its links,
    /// at their old positions. Checks everything
    /// [`from_parts`](Self::from_parts) does; on error the map is unchanged.
    /// `created` is kept, `updated` is set to now.
    pub(crate) fn restore_node(&mut self, removed: RemovedNode) -> Result<(), LoadError> {
        let RemovedNode {
            index,
            mut node,
            edges,
        } = removed;
        let id = node.id;
        self.check_new_node(&node)?;
        let now = now_millis();
        node.updated = now;
        self.nodes.insert(index.min(self.nodes.len()), node);
        self.map.updated = now;
        self.touch(Edit::Structure);
        // Ascending positions rebuild the original order: every earlier link
        // is back in place by the time each one is inserted.
        for (i, edge) in edges {
            if let Err(e) = self.restore_edge(i, edge) {
                self.take_node(id); // also drops the links restored so far
                return Err(e);
            }
        }
        Ok(())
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
        self.touch(Edit::Structure);
        Ok(id)
    }

    /// Whether [`add_requires`](Self::add_requires) would accept this link,
    /// without changing anything — lets the UI show a refusal mid-drag.
    pub fn check_requires(&self, prerequisite: Uuid, dependent: Uuid) -> Result<(), LinkError> {
        self.check_pair(prerequisite, dependent)?;
        // One link per pair of concepts: a related link blocks a requires-link
        // in either direction. (A requires-link the other way round is
        // reported as a cycle, below.)
        let exists = self.edges.iter().any(|e| match e.kind {
            EdgeKind::Requires => e.from_node == prerequisite && e.to_node == dependent,
            EdgeKind::Related => e.joins(prerequisite, dependent),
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

    /// Links two concepts that are easy to mix up and returns the link's ID,
    /// unless [`check_related`](Self::check_related) refuses it. The link has
    /// no direction; `a` is stored as `from_node`.
    pub fn add_related(&mut self, a: Uuid, b: Uuid) -> Result<Uuid, LinkError> {
        self.check_related(a, b)?;
        let now = now_millis();
        let id = Uuid::now_v7();
        self.edges.push(Edge {
            id,
            map_id: self.map.id,
            from_node: a,
            to_node: b,
            kind: EdgeKind::Related,
            created: now,
            updated: now,
        });
        self.map.updated = now;
        self.touch(Edit::Structure);
        Ok(id)
    }

    /// Whether [`add_related`](Self::add_related) would accept this link,
    /// without changing anything. Two concepts have at most one link between
    /// them, of either kind and in either direction. A related link can't
    /// close a cycle.
    pub fn check_related(&self, a: Uuid, b: Uuid) -> Result<(), LinkError> {
        self.check_pair(a, b)?;
        if self.edges.iter().any(|e| e.joins(a, b)) {
            return Err(LinkError::AlreadyLinked);
        }
        Ok(())
    }

    /// The checks every kind of link shares: both concepts exist and differ.
    fn check_pair(&self, a: Uuid, b: Uuid) -> Result<(), LinkError> {
        for id in [a, b] {
            if self.node(id).is_none() {
                return Err(LinkError::UnknownNode(id));
            }
        }
        if a == b {
            return Err(LinkError::SameNode);
        }
        Ok(())
    }

    fn check_link(&self, kind: EdgeKind, from: Uuid, to: Uuid) -> Result<(), LinkError> {
        match kind {
            EdgeKind::Requires => self.check_requires(from, to),
            EdgeKind::Related => self.check_related(from, to),
        }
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

    /// Removes a link and returns it.
    pub fn remove_edge(&mut self, id: Uuid) -> Option<Edge> {
        self.take_edge(id).map(|(_, e)| e)
    }

    /// Like [`remove_edge`](Self::remove_edge), but also returns the link's
    /// position, for [`restore_edge`](Self::restore_edge).
    pub(crate) fn take_edge(&mut self, id: Uuid) -> Option<(usize, Edge)> {
        let index = self.edges.iter().position(|e| e.id == id)?;
        self.map.updated = now_millis();
        self.touch(Edit::Structure);
        Some((index, self.edges.remove(index)))
    }

    /// Puts back a link at `index` (or at the end, if the list is shorter),
    /// unless [`check_requires`](Self::check_requires) or an ID check refuses
    /// it. `created` is kept, `updated` is set to now.
    pub(crate) fn restore_edge(&mut self, index: usize, mut edge: Edge) -> Result<(), LoadError> {
        self.check_new_record(edge.id, edge.map_id)?;
        self.check_link(edge.kind, edge.from_node, edge.to_node)
            .map_err(|reason| LoadError::BadLink {
                id: edge.id,
                reason,
            })?;
        let now = now_millis();
        edge.updated = now;
        self.edges.insert(index.min(self.edges.len()), edge);
        self.map.updated = now;
        self.touch(Edit::Structure);
        Ok(())
    }

    /// A record being put back must belong to this map and have an unused ID.
    fn check_new_record(&self, id: Uuid, map_id: Uuid) -> Result<(), LoadError> {
        if map_id != self.map.id {
            return Err(LoadError::WrongMap(id));
        }
        let used = self
            .nodes
            .iter()
            .any(|n| n.id == id || n.key_points.iter().any(|k| k.id == id))
            || self.edges.iter().any(|e| e.id == id);
        if used {
            return Err(LoadError::DuplicateId(id));
        }
        Ok(())
    }

    /// Like [`check_new_record`](Self::check_new_record) for a node and its
    /// key points, which must also have different IDs from each other.
    fn check_new_node(&self, node: &Node) -> Result<(), LoadError> {
        self.check_new_record(node.id, node.map_id)?;
        let mut seen = HashSet::from([node.id]);
        for k in &node.key_points {
            self.check_new_record(k.id, node.map_id)?;
            if !seen.insert(k.id) {
                return Err(LoadError::DuplicateId(k.id));
            }
        }
        Ok(())
    }

    /// A copy of the map named `name`, with new IDs for the map, its nodes,
    /// their key points and links, all created now. Titles, notes,
    /// references, key points, positions, links and their order are the
    /// same.
    pub fn duplicate(&self, name: impl Into<String>) -> Self {
        let now = now_millis();
        let map_id = Uuid::now_v7();
        let new_ids: HashMap<Uuid, Uuid> =
            self.nodes.iter().map(|n| (n.id, Uuid::now_v7())).collect();
        Self {
            map: Map {
                id: map_id,
                name: name.into(),
                created: now,
                updated: now,
            },
            nodes: self
                .nodes
                .iter()
                .map(|n| Node {
                    id: new_ids[&n.id],
                    map_id,
                    created: now,
                    updated: now,
                    key_points: n
                        .key_points
                        .iter()
                        .map(|k| KeyPoint {
                            id: Uuid::now_v7(),
                            created: now,
                            updated: now,
                            ..k.clone()
                        })
                        .collect(),
                    ..n.clone()
                })
                .collect(),
            edges: self
                .edges
                .iter()
                .map(|e| Edge {
                    id: Uuid::now_v7(),
                    map_id,
                    from_node: new_ids[&e.from_node],
                    to_node: new_ids[&e.to_node],
                    kind: e.kind,
                    created: now,
                    updated: now,
                })
                .collect(),
            revision: Stamp::next(),
            content: Stamp::next(),
            structure: Stamp::next(),
        }
    }
}

#[cfg(test)]
impl MapGraph {
    /// A copy with every `updated` set to 0, to compare maps before and after
    /// an undo (which bumps `updated`).
    pub(crate) fn without_updated(&self) -> Self {
        let mut g = self.clone();
        g.map.updated = 0;
        for n in &mut g.nodes {
            n.updated = 0;
            n.key_points.iter_mut().for_each(|k| k.updated = 0);
        }
        g.edges.iter_mut().for_each(|e| e.updated = 0);
        g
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
    fn related_link_has_no_direction_and_is_one_per_pair() {
        let (mut g, ids) = map_with(&["Mean", "Median", "Mode"]);
        let id = g.add_related(ids[0], ids[1]).unwrap();
        let edge = g.edges().iter().find(|e| e.id == id).unwrap();
        assert_eq!(edge.kind, EdgeKind::Related);
        assert_eq!((edge.from_node, edge.to_node), (ids[0], ids[1]));
        assert_eq!(edge.map_id, g.map().id);
        // The same pair again, in either order, is refused.
        assert_eq!(g.add_related(ids[0], ids[1]), Err(LinkError::AlreadyLinked));
        assert_eq!(g.add_related(ids[1], ids[0]), Err(LinkError::AlreadyLinked));
        assert_eq!(g.related_edges().count(), 1);
        assert_eq!(g.requires_edges().count(), 0);
        assert_eq!(g.check_related(ids[0], ids[2]), Ok(()));
        assert_eq!(g.check_related(ids[2], ids[2]), Err(LinkError::SameNode));
        let missing = Uuid::now_v7();
        assert_eq!(
            g.add_related(ids[0], missing),
            Err(LinkError::UnknownNode(missing))
        );
    }

    #[test]
    fn a_pair_has_one_link_of_either_kind() {
        let (mut g, ids) = map_with(&["Mean", "Median", "Mode"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        assert_eq!(g.add_related(ids[1], ids[0]), Err(LinkError::AlreadyLinked));
        g.add_related(ids[1], ids[2]).unwrap();
        assert_eq!(
            g.add_requires(ids[2], ids[1]),
            Err(LinkError::AlreadyLinked)
        );
        assert_eq!(
            g.add_requires(ids[1], ids[2]),
            Err(LinkError::AlreadyLinked)
        );
    }

    #[test]
    fn related_links_do_not_count_for_cycles() {
        let (mut g, ids) = map_with(&["a", "b", "c"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        g.add_requires(ids[1], ids[2]).unwrap();
        // c and a are related; a requires-link a → c is refused as a
        // duplicate pair, but a requires-link b → a would still be a cycle.
        g.add_related(ids[2], ids[0]).unwrap();
        assert_eq!(
            g.add_requires(ids[1], ids[0]),
            Err(LinkError::WouldCreateCycle)
        );
        assert_eq!(g.requires_edges().count(), 2);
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

    /// a → b → c, a → c, plus an unlinked d; links mixed so b's two links are
    /// not next to each other in the list.
    fn mixed_map() -> (MapGraph, Vec<Uuid>) {
        let (mut g, ids) = map_with(&["a", "b", "c", "d"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        g.add_requires(ids[0], ids[2]).unwrap();
        g.add_requires(ids[1], ids[2]).unwrap();
        (g, ids)
    }

    #[test]
    fn restoring_a_node_puts_everything_back_in_order() {
        let (mut g, ids) = mixed_map();
        let before = g.without_updated();
        let removed = g.take_node(ids[1]).unwrap();
        assert_eq!(removed.index, 1);
        assert_eq!(
            removed.edges.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
            [0, 2]
        );
        g.restore_node(removed).unwrap();
        assert_eq!(g.without_updated(), before);
    }

    #[test]
    fn restoring_keeps_created_and_bumps_updated() {
        let (mut g, ids) = mixed_map();
        let mut removed = g.take_node(ids[1]).unwrap();
        let created = removed.node.created;
        removed.node.updated = 1;
        removed.edges[0].1.updated = 1;
        g.restore_node(removed).unwrap();
        let node = g.node(ids[1]).unwrap();
        assert_eq!(node.created, created);
        assert!(node.updated > 1);
        assert!(g.edges().iter().all(|e| e.updated > 1));
    }

    #[test]
    fn restoring_a_node_whose_id_is_taken_changes_nothing() {
        let (mut g, ids) = mixed_map();
        let mut removed = g.take_node(ids[1]).unwrap();
        removed.node.id = ids[3];
        let before = g.clone();
        assert_eq!(g.restore_node(removed), Err(LoadError::DuplicateId(ids[3])));
        assert_eq!(g, before);
    }

    #[test]
    fn restoring_a_node_of_another_map_is_refused() {
        let (mut g, ids) = mixed_map();
        let mut removed = g.take_node(ids[3]).unwrap();
        removed.node.map_id = Uuid::now_v7();
        assert_eq!(g.restore_node(removed), Err(LoadError::WrongMap(ids[3])));
    }

    #[test]
    fn restoring_a_node_with_a_bad_link_rolls_back() {
        let (mut g, ids) = mixed_map();
        let removed = g.take_node(ids[1]).unwrap();
        // Meanwhile a → c was replaced by c → a, so a → b → c would close a
        // cycle.
        let a_to_c = g.edges()[0].id;
        g.remove_edge(a_to_c);
        g.add_requires(ids[2], ids[0]).unwrap();
        let before = g.clone();
        let bad = removed.edges[1].1.id; // b → c, restored after a → b
        assert_eq!(
            g.restore_node(removed),
            Err(LoadError::BadLink {
                id: bad,
                reason: LinkError::WouldCreateCycle,
            })
        );
        assert_eq!(g.nodes(), before.nodes());
        assert_eq!(g.edges(), before.edges());
    }

    #[test]
    fn restoring_a_link_puts_it_back_in_place() {
        let (mut g, _) = mixed_map();
        let before = g.without_updated();
        let middle = g.edges()[1].id;
        let (index, edge) = g.take_edge(middle).unwrap();
        assert_eq!(index, 1);
        g.restore_edge(index, edge.clone()).unwrap();
        assert_eq!(g.without_updated(), before);
        assert_eq!(
            g.restore_edge(index, edge.clone()),
            Err(LoadError::DuplicateId(edge.id))
        );
    }

    #[test]
    fn restoring_a_link_that_would_close_a_cycle_is_refused() {
        let (mut g, ids) = mixed_map();
        let (index, edge) = g.take_edge(g.edges()[0].id).unwrap(); // a → b
        g.add_requires(ids[1], ids[0]).unwrap();
        assert_eq!(
            g.restore_edge(index, edge.clone()),
            Err(LoadError::BadLink {
                id: edge.id,
                reason: LinkError::WouldCreateCycle,
            })
        );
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
    fn from_parts_refuses_a_second_link_between_a_pair() {
        let (map, nodes, mut edges) = chain_parts();
        let mut twin = edges[0].clone();
        twin.id = Uuid::now_v7();
        twin.kind = EdgeKind::Related;
        (twin.from_node, twin.to_node) = (edges[0].to_node, edges[0].from_node);
        edges.push(twin.clone());
        assert_eq!(
            MapGraph::from_parts(map, nodes, edges),
            Err(LoadError::BadLink {
                id: twin.id,
                reason: LinkError::AlreadyLinked,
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

    fn texts(g: &MapGraph, node: Uuid) -> Vec<&str> {
        let points = &g.node(node).unwrap().key_points;
        points.iter().map(|k| k.text.as_str()).collect()
    }

    #[test]
    fn a_new_node_has_no_reference_or_key_points() {
        let (g, ids) = map_with(&["Vectors"]);
        let node = g.node(ids[0]).unwrap();
        assert_eq!(node.reference, "");
        assert!(node.key_points.is_empty());
        assert!(!node.reference_locked);
    }

    #[test]
    fn a_color_label_is_set_cleared_and_copied_by_duplicate() {
        let (mut g, ids) = map_with(&["Vectors", "Matrices"]);
        assert_eq!(g.node(ids[0]).unwrap().color, None);
        assert!(g.set_color(ids[0], Some(Tint::Teal)));
        assert_eq!(g.node(ids[0]).unwrap().color, Some(Tint::Teal));
        assert_eq!(g.node(ids[1]).unwrap().color, None);

        let copy = g.duplicate("Copy");
        assert_eq!(copy.nodes()[0].color, Some(Tint::Teal));
        assert_eq!(copy.nodes()[1].color, None);

        assert!(g.set_color(ids[0], None));
        assert_eq!(g.node(ids[0]).unwrap().color, None);
        assert!(!g.set_color(Uuid::now_v7(), Some(Tint::Red)));
    }

    #[test]
    fn every_color_is_found_again_by_its_name() {
        for tint in Tint::ALL {
            assert_eq!(Tint::from_name(tint.name()), Some(tint));
        }
        assert_eq!(Tint::from_name("beige"), None);
    }

    #[test]
    fn the_reference_lock_is_set_and_copied_by_duplicate() {
        let (mut g, ids) = map_with(&["Vectors", "Matrices"]);
        assert!(g.set_reference_locked(ids[0], true));
        assert!(g.node(ids[0]).unwrap().reference_locked);
        assert!(!g.node(ids[1]).unwrap().reference_locked);

        let copy = g.duplicate("Copy");
        assert!(copy.nodes()[0].reference_locked);
        assert!(!copy.nodes()[1].reference_locked);

        assert!(g.set_reference_locked(ids[0], false));
        assert!(!g.node(ids[0]).unwrap().reference_locked);
        assert!(!g.set_reference_locked(Uuid::now_v7(), true));
    }

    #[test]
    fn reference_and_key_points_are_edited() {
        let (mut g, ids) = map_with(&["Vectors"]);
        assert!(g.set_reference(ids[0], "Elements of a vector space"));
        let first = g.add_key_point(ids[0], "Closed under +").unwrap();
        let second = g.add_key_point(ids[0], "Closed under scaling").unwrap();
        assert_ne!(first, second);
        assert_eq!(
            g.node(ids[0]).unwrap().reference,
            "Elements of a vector space"
        );
        assert_eq!(
            texts(&g, ids[0]),
            ["Closed under +", "Closed under scaling"]
        );

        assert!(g.set_key_point(ids[0], first, "Closed under addition"));
        assert_eq!(
            texts(&g, ids[0]),
            ["Closed under addition", "Closed under scaling"]
        );

        let removed = g.remove_key_point(ids[0], first).unwrap();
        assert_eq!(removed.id, first);
        assert_eq!(removed.text, "Closed under addition");
        assert_eq!(texts(&g, ids[0]), ["Closed under scaling"]);
    }

    #[test]
    fn key_point_edits_bump_updated_and_keep_created() {
        let (mut g, ids) = map_with(&["Vectors"]);
        let point = g.add_key_point(ids[0], "one").unwrap();
        let before = g.node(ids[0]).unwrap().key_points[0].clone();
        assert_eq!(before.id, point);
        assert_eq!(before.created, before.updated);
        assert!(g.set_key_point(ids[0], point, "two"));
        let after = &g.node(ids[0]).unwrap().key_points[0];
        assert_eq!(after.created, before.created);
        assert!(after.updated >= before.updated);
        assert!(g.node(ids[0]).unwrap().updated >= after.updated);
        assert!(g.map().updated >= after.updated);
    }

    #[test]
    fn key_point_edits_to_something_missing_change_nothing() {
        let (mut g, ids) = map_with(&["Vectors", "Matrices"]);
        let point = g.add_key_point(ids[0], "one").unwrap();
        let missing = Uuid::now_v7();
        let before = g.clone();
        assert_eq!(g.add_key_point(missing, "x"), None);
        assert!(!g.set_reference(missing, "x"));
        assert!(!g.set_key_point(missing, point, "x"));
        assert!(!g.set_key_point(ids[0], missing, "x"));
        // A key point is looked up in its own node only.
        assert!(!g.set_key_point(ids[1], point, "x"));
        assert_eq!(g.remove_key_point(missing, point), None);
        assert_eq!(g.remove_key_point(ids[0], missing), None);
        assert_eq!(g.remove_key_point(ids[1], point), None);
        assert_eq!(g, before);
    }

    #[test]
    fn removing_a_node_takes_its_key_points_and_restoring_returns_them() {
        let (mut g, ids) = mixed_map();
        g.set_reference(ids[1], "ref");
        g.add_key_point(ids[1], "one").unwrap();
        g.add_key_point(ids[1], "two").unwrap();
        let before = g.without_updated();
        let removed = g.take_node(ids[1]).unwrap();
        assert_eq!(removed.node.key_points.len(), 2);
        g.restore_node(removed).unwrap();
        assert_eq!(g.without_updated(), before);
    }

    #[test]
    fn restoring_a_key_point_puts_it_back_in_place() {
        let (mut g, ids) = map_with(&["a"]);
        let points: Vec<Uuid> = ["one", "two", "three"]
            .iter()
            .map(|t| g.add_key_point(ids[0], *t).unwrap())
            .collect();
        let before = g.without_updated();
        let (index, point) = g.take_key_point(ids[0], points[1]).unwrap();
        assert_eq!(index, 1);
        assert_eq!(texts(&g, ids[0]), ["one", "three"]);
        g.restore_key_point(ids[0], index, point.clone()).unwrap();
        assert_eq!(g.without_updated(), before);
        assert_eq!(
            g.restore_key_point(ids[0], index, point.clone()),
            Err(LoadError::DuplicateId(point.id))
        );
    }

    #[test]
    fn restoring_a_key_point_keeps_created_and_bumps_updated() {
        let (mut g, ids) = map_with(&["a"]);
        let id = g.add_key_point(ids[0], "one").unwrap();
        let (index, mut point) = g.take_key_point(ids[0], id).unwrap();
        let created = point.created;
        point.updated = 1;
        g.restore_key_point(ids[0], index, point).unwrap();
        let back = &g.node(ids[0]).unwrap().key_points[0];
        assert_eq!(back.created, created);
        assert!(back.updated > 1);
    }

    #[test]
    fn restoring_a_key_point_to_a_missing_node_is_refused() {
        let (mut g, ids) = map_with(&["a"]);
        let id = g.add_key_point(ids[0], "one").unwrap();
        let (index, point) = g.take_key_point(ids[0], id).unwrap();
        let missing = Uuid::now_v7();
        let before = g.clone();
        assert_eq!(
            g.restore_key_point(missing, index, point),
            Err(LoadError::WrongMap(id))
        );
        assert_eq!(g, before);
    }

    #[test]
    fn restoring_a_node_whose_key_point_id_is_taken_changes_nothing() {
        let (mut g, ids) = mixed_map();
        g.add_key_point(ids[1], "one").unwrap();
        let taken = g.add_key_point(ids[3], "other").unwrap();
        let mut removed = g.take_node(ids[1]).unwrap();
        removed.node.key_points[0].id = taken;
        let before = g.clone();
        assert_eq!(g.restore_node(removed), Err(LoadError::DuplicateId(taken)));
        assert_eq!(g, before);
    }

    #[test]
    fn restoring_a_node_with_a_repeated_key_point_id_is_refused() {
        let (mut g, ids) = mixed_map();
        g.add_key_point(ids[1], "one").unwrap();
        g.add_key_point(ids[1], "two").unwrap();
        let mut removed = g.take_node(ids[1]).unwrap();
        let repeated = removed.node.key_points[0].id;
        removed.node.key_points[1].id = repeated;
        let before = g.clone();
        assert_eq!(
            g.restore_node(removed),
            Err(LoadError::DuplicateId(repeated))
        );
        assert_eq!(g, before);
    }

    #[test]
    fn from_parts_refuses_a_key_point_id_used_twice() {
        let (map, mut nodes, edges) = chain_parts();
        let mut g = MapGraph::new("x");
        let n = g.add_node("n", 0., 0.);
        let point = g.add_key_point(n, "one").unwrap();
        let mut stray = g.node(n).unwrap().key_points[0].clone();
        stray.text = "same id".into();
        nodes[0].key_points.push(stray.clone());
        nodes[1].key_points.push(stray);
        assert_eq!(
            MapGraph::from_parts(map, nodes, edges),
            Err(LoadError::DuplicateId(point))
        );
    }

    #[test]
    fn duplicate_gives_key_points_new_ids() {
        let (mut g, ids) = map_with(&["a", "b"]);
        g.set_reference(ids[0], "ref");
        g.add_key_point(ids[0], "one").unwrap();
        g.add_key_point(ids[0], "two").unwrap();
        g.add_key_point(ids[1], "three").unwrap();
        let copy = g.duplicate("Copy");
        let old: HashSet<Uuid> = g
            .nodes()
            .iter()
            .flat_map(|n| n.key_points.iter().map(|k| k.id))
            .collect();
        assert_eq!(old.len(), 3);
        for (a, b) in g.nodes().iter().zip(copy.nodes()) {
            assert_eq!(a.reference, b.reference);
            let texts = |n: &Node| {
                n.key_points
                    .iter()
                    .map(|k| k.text.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(texts(a), texts(b));
            assert!(b.key_points.iter().all(|k| !old.contains(&k.id)));
        }
        let rebuilt = MapGraph::from_parts(
            copy.map().clone(),
            copy.nodes().to_vec(),
            copy.edges().to_vec(),
        );
        assert_eq!(rebuilt, Ok(copy));
    }

    #[test]
    fn duplicate_has_new_ids_and_the_same_content() {
        let (mut g, ids) = map_with(&["a", "b", "c"]);
        g.set_notes(ids[0], "notes");
        g.move_node(ids[1], 10., 20.);
        g.add_requires(ids[0], ids[1]).unwrap();
        g.add_requires(ids[1], ids[2]).unwrap();
        let copy = g.duplicate("Copy");

        assert_eq!(copy.map().name, "Copy");
        assert_ne!(copy.map().id, g.map().id);
        let old_ids: HashSet<Uuid> = g
            .nodes()
            .iter()
            .map(|n| n.id)
            .chain(g.edges().iter().map(|e| e.id))
            .collect();
        for (a, b) in g.nodes().iter().zip(copy.nodes()) {
            assert!(!old_ids.contains(&b.id));
            assert_eq!(b.map_id, copy.map().id);
            assert_eq!(
                (&a.title, &a.notes, a.x, a.y),
                (&b.title, &b.notes, b.x, b.y)
            );
        }
        // Same links between the corresponding nodes, in the same order.
        let index = |graph: &MapGraph, id| graph.nodes().iter().position(|n| n.id == id);
        for (a, b) in g.edges().iter().zip(copy.edges()) {
            assert!(!old_ids.contains(&b.id));
            assert_eq!(b.map_id, copy.map().id);
            assert_eq!(index(&g, a.from_node), index(&copy, b.from_node));
            assert_eq!(index(&g, a.to_node), index(&copy, b.to_node));
        }
        assert_eq!(copy.nodes().len(), g.nodes().len());
        assert_eq!(copy.edges().len(), g.edges().len());
        // It passes the same checks as a map loaded from the database.
        let rebuilt = MapGraph::from_parts(
            copy.map().clone(),
            copy.nodes().to_vec(),
            copy.edges().to_vec(),
        );
        assert_eq!(rebuilt, Ok(copy));
    }

    /// Runs `edit` and returns the revision, content and structure numbers
    /// before and after.
    fn stamps_around(g: &mut MapGraph, edit: impl FnOnce(&mut MapGraph)) -> [[u64; 3]; 2] {
        let stamps = |g: &MapGraph| [g.revision(), g.content(), g.structure()];
        let before = stamps(g);
        edit(g);
        [before, stamps(g)]
    }

    /// Asserts that `edit` changes the revision, and the content and the
    /// structure as far as `kind` says.
    fn changes(g: &mut MapGraph, name: &str, kind: Edit, edit: impl FnOnce(&mut MapGraph)) {
        let [before, after] = stamps_around(g, edit);
        assert_ne!(before[0], after[0], "{name} left the revision");
        assert_eq!(
            before[1] != after[1],
            kind >= Edit::Content,
            "{name}: content"
        );
        assert_eq!(
            before[2] != after[2],
            kind == Edit::Structure,
            "{name}: structure"
        );
    }

    #[test]
    fn every_edit_changes_the_revision() {
        let (mut g, ids) = map_with(&["A", "B", "C"]);
        let (a, b, c) = (ids[0], ids[1], ids[2]);
        let point = g.add_key_point(a, "first").unwrap();
        g.add_key_point(a, "second").unwrap();
        let link = g.add_requires(a, b).unwrap();
        changes(&mut g, "rename", Edit::Content, |g| g.rename("Other"));
        changes(&mut g, "rename_node", Edit::Content, |g| {
            g.rename_node(a, "A2");
        });
        changes(&mut g, "set_notes", Edit::Content, |g| {
            g.set_notes(a, "n");
        });
        changes(&mut g, "set_reference", Edit::Content, |g| {
            g.set_reference(a, "r");
        });
        changes(&mut g, "set_reference_locked", Edit::Content, |g| {
            g.set_reference_locked(a, true);
        });
        changes(&mut g, "set_color", Edit::Content, |g| {
            g.set_color(a, Some(Tint::Teal));
        });
        changes(&mut g, "set_key_point", Edit::Content, |g| {
            g.set_key_point(a, point, "y");
        });
        changes(&mut g, "move_key_point", Edit::Content, |g| {
            g.move_key_point(a, point, 1);
        });
        changes(&mut g, "move_node", Edit::Move, |g| {
            g.move_node(a, 5., 6.);
        });
        changes(&mut g, "move_nodes", Edit::Move, |g| {
            g.move_nodes(&[(a, (1., 1.)), (b, (2., 2.))]);
        });
        changes(&mut g, "add_node", Edit::Structure, |g| {
            g.add_node("D", 0., 0.);
        });
        changes(&mut g, "add_key_point", Edit::Structure, |g| {
            g.add_key_point(b, "x");
        });
        changes(&mut g, "remove_key_point", Edit::Structure, |g| {
            g.remove_key_point(a, point);
        });
        changes(&mut g, "add_related", Edit::Structure, |g| {
            g.add_related(b, c).unwrap();
        });
        changes(&mut g, "remove_edge", Edit::Structure, |g| {
            g.remove_edge(link);
        });
        changes(&mut g, "remove_node", Edit::Structure, |g| {
            g.remove_node(c);
        });
    }

    #[test]
    fn restoring_changes_the_revision_and_the_structure() {
        let (mut g, ids) = map_with(&["A", "B"]);
        let a = ids[0];
        let first = g.add_key_point(a, "one").unwrap();
        let (index, point) = g.take_key_point(a, first).unwrap();
        changes(&mut g, "restore_key_point", Edit::Structure, |g| {
            g.restore_key_point(a, index, point).unwrap();
        });
        let link = g.add_requires(ids[0], ids[1]).unwrap();
        let (index, edge) = g.take_edge(link).unwrap();
        changes(&mut g, "restore_edge", Edit::Structure, |g| {
            g.restore_edge(index, edge).unwrap();
        });
        let removed = g.take_node(ids[1]).unwrap();
        changes(&mut g, "restore_node", Edit::Structure, |g| {
            g.restore_node(removed).unwrap();
        });
    }

    #[test]
    fn a_refused_edit_leaves_the_revision() {
        let (mut g, ids) = map_with(&["A", "B"]);
        g.add_requires(ids[0], ids[1]).unwrap();
        let stranger = Uuid::now_v7();
        let [before, after] = stamps_around(&mut g, |g| {
            assert!(g.add_requires(ids[1], ids[0]).is_err());
            assert!(!g.rename_node(stranger, "x"));
            assert!(!g.move_nodes(&[(stranger, (0., 0.))]));
            assert!(g.remove_edge(stranger).is_none());
        });
        assert_eq!(before, after);
    }

    #[test]
    fn maps_and_copies_do_not_share_a_revision() {
        let (g, _) = map_with(&["A"]);
        let other = MapGraph::new("Other");
        let copy = g.duplicate("Copy");
        let mut clone = g.clone();
        assert_eq!(clone.revision(), g.revision());
        clone.add_node("B", 0., 0.);
        let all = [
            g.revision(),
            other.revision(),
            copy.revision(),
            clone.revision(),
        ];
        let distinct: HashSet<u64> = all.into_iter().collect();
        assert_eq!(distinct.len(), 4);
    }

    #[test]
    fn equal_maps_are_equal_whatever_their_revisions() {
        let (g, _) = map_with(&["A"]);
        let rebuilt =
            MapGraph::from_parts(g.map().clone(), g.nodes().to_vec(), g.edges().to_vec()).unwrap();
        assert_ne!(rebuilt.revision(), g.revision());
        assert_eq!(rebuilt, g);
    }
}
