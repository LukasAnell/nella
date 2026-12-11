//! Undo/redo for the edits to one map.
//!
//! The UI makes every edit through a [`History`], which performs it on the
//! [`MapGraph`] and records only what changed, not a copy of the map. A step
//! that no longer fits the map (possible only if something edited the map
//! without going through the history) is refused: the map is left as it was
//! and the history is cleared.

use std::collections::{HashMap, VecDeque};
use std::fmt;

use uuid::Uuid;

use crate::model::{Edge, KeyPoint, LinkError, LoadError, MapGraph, RemovedNode, Tint};

/// How many undo steps [`History::new`] keeps.
pub const DEFAULT_LIMIT: usize = 100;

type Pos = (f32, f32);

/// One recorded change, with enough to apply it in either direction.
#[derive(Debug, Clone, PartialEq)]
enum Edit {
    RenameMap {
        old: String,
        new: String,
    },
    /// A new node (without links).
    AddNode(RemovedNode),
    /// A removed node with its links.
    RemoveNode(RemovedNode),
    MoveNode {
        id: Uuid,
        from: Pos,
        to: Pos,
    },
    /// Many nodes moved at once (an auto-layout): `(id, from, to)` for each.
    MoveNodes(Vec<(Uuid, Pos, Pos)>),
    RenameNode {
        id: Uuid,
        old: String,
        new: String,
    },
    SetNotes {
        id: Uuid,
        old: String,
        new: String,
    },
    SetReference {
        id: Uuid,
        old: String,
        new: String,
    },
    /// The reference was locked (`new`) or unlocked.
    SetReferenceLocked {
        id: Uuid,
        old: bool,
        new: bool,
    },
    /// The color label was set, changed or cleared.
    SetColor {
        id: Uuid,
        old: Option<Tint>,
        new: Option<Tint>,
    },
    /// A new key point, at `index` in the node's list.
    AddKeyPoint {
        node: Uuid,
        index: usize,
        point: KeyPoint,
    },
    RemoveKeyPoint {
        node: Uuid,
        index: usize,
        point: KeyPoint,
    },
    /// The key point `point` moved from place `from` to place `to`.
    MoveKeyPoint {
        node: Uuid,
        point: Uuid,
        from: usize,
        to: usize,
    },
    /// New text for the key point with ID `point`.
    SetKeyPoint {
        node: Uuid,
        point: Uuid,
        old: String,
        new: String,
    },
    AddLink {
        index: usize,
        edge: Edge,
    },
    RemoveLink {
        index: usize,
        edge: Edge,
    },
    /// Edits undone and redone as one step; recorded in the order they were made.
    Batch(Vec<Edit>),
}

/// Why an undo or redo step couldn't be applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoError {
    /// The step needs a node or link that is no longer in the map.
    Missing(Uuid),
    /// A node or link can't be put back.
    Restore(LoadError),
}

impl fmt::Display for UndoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(id) => write!(f, "record {id} is no longer in the map"),
            Self::Restore(e) => write!(f, "can't put a record back: {e}"),
        }
    }
}

impl std::error::Error for UndoError {}

/// Undo and redo steps for one map. Use one per open map and drop it (or
/// [`clear`](Self::clear) it) when another map is opened.
#[derive(Debug, Clone)]
pub struct History {
    undo: VecDeque<Edit>,
    redo: Vec<Edit>,
    limit: usize,
    /// How many [`batch`](Self::batch) calls are running, and their edits.
    batch_depth: usize,
    pending: Vec<Edit>,
    /// The newest step is a text edit that the next edit of the same text
    /// joins, so typing a title is one step rather than one per key; or a
    /// new node that the next rename of it joins, so adding and naming a
    /// node is one step.
    text_open: bool,
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

impl History {
    /// Keeps the last [`DEFAULT_LIMIT`] steps.
    pub fn new() -> Self {
        Self::with_limit(DEFAULT_LIMIT)
    }

    /// Keeps the last `limit` steps; older ones are dropped.
    pub fn with_limit(limit: usize) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            limit,
            batch_depth: 0,
            pending: Vec::new(),
            text_open: false,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.text_open = false;
    }

    /// Ends the current text edit: the next change to a title, notes,
    /// reference, key point or the map name starts a new step. Call when a text field closes or loses
    /// focus.
    pub fn seal(&mut self) {
        self.text_open = false;
    }

    pub fn rename_map(&mut self, graph: &mut MapGraph, name: impl Into<String>) {
        let new = name.into();
        let old = graph.map().name.clone();
        if old != new {
            graph.rename(new.clone());
            self.record(Edit::RenameMap { old, new });
        }
    }

    /// Adds a node as one step. Renaming it next, before any other edit or
    /// [`seal`](Self::seal), joins that step, so undo removes the named node
    /// at once.
    pub fn add_node(
        &mut self,
        graph: &mut MapGraph,
        title: impl Into<String>,
        x: f32,
        y: f32,
    ) -> Uuid {
        let id = graph.add_node(title, x, y);
        let index = graph.nodes().len() - 1;
        self.record(Edit::AddNode(RemovedNode {
            index,
            node: graph.nodes()[index].clone(),
            edges: Vec::new(),
        }));
        id
    }

    /// Returns `false` if the map has no such node.
    pub fn rename_node(
        &mut self,
        graph: &mut MapGraph,
        id: Uuid,
        title: impl Into<String>,
    ) -> bool {
        let Some(old) = graph.node(id).map(|n| n.title.clone()) else {
            return false;
        };
        let new = title.into();
        if old != new {
            graph.rename_node(id, new.clone());
            self.record(Edit::RenameNode { id, old, new });
        }
        true
    }

    /// Returns `false` if the map has no such node.
    pub fn set_notes(&mut self, graph: &mut MapGraph, id: Uuid, notes: impl Into<String>) -> bool {
        let Some(old) = graph.node(id).map(|n| n.notes.clone()) else {
            return false;
        };
        let new = notes.into();
        if old != new {
            graph.set_notes(id, new.clone());
            self.record(Edit::SetNotes { id, old, new });
        }
        true
    }

    /// Locks or unlocks the node's reference as one step (it ends any typing
    /// run). Returns `false` if the map has no such node.
    pub fn set_reference_locked(&mut self, graph: &mut MapGraph, id: Uuid, locked: bool) -> bool {
        let Some(old) = graph.node(id).map(|n| n.reference_locked) else {
            return false;
        };
        if old != locked {
            graph.set_reference_locked(id, locked);
            self.record(Edit::SetReferenceLocked {
                id,
                old,
                new: locked,
            });
        }
        true
    }

    /// Sets or clears the node's color label as one step (it ends any typing
    /// run). Returns `false` if the map has no such node.
    pub fn set_color(&mut self, graph: &mut MapGraph, id: Uuid, color: Option<Tint>) -> bool {
        let Some(old) = graph.node(id).map(|n| n.color) else {
            return false;
        };
        if old != color {
            graph.set_color(id, color);
            self.record(Edit::SetColor {
                id,
                old,
                new: color,
            });
        }
        true
    }

    /// Returns `false` if the map has no such node, or its reference is
    /// locked.
    pub fn set_reference(
        &mut self,
        graph: &mut MapGraph,
        id: Uuid,
        reference: impl Into<String>,
    ) -> bool {
        let Some(node) = graph.node(id).filter(|n| !n.reference_locked) else {
            return false;
        };
        let old = node.reference.clone();
        let new = reference.into();
        if old != new {
            graph.set_reference(id, new.clone());
            self.record(Edit::SetReference { id, old, new });
        }
        true
    }

    /// Appends a key point as one step and returns its ID, or `None` if the
    /// map has no such node or its reference is locked. Setting its text
    /// next, before any other edit or [`seal`](Self::seal), joins that step,
    /// so undo removes the written key point at once.
    pub fn add_key_point(
        &mut self,
        graph: &mut MapGraph,
        node: Uuid,
        text: impl Into<String>,
    ) -> Option<Uuid> {
        if graph.node(node)?.reference_locked {
            return None;
        }
        let id = graph.add_key_point(node, text)?;
        let points = &graph.node(node)?.key_points;
        let index = points.len() - 1;
        let point = points[index].clone();
        self.record(Edit::AddKeyPoint { node, index, point });
        Some(id)
    }

    /// Returns `false` if the map has no such node, the node no such key
    /// point, or the node's reference is locked.
    pub fn set_key_point(
        &mut self,
        graph: &mut MapGraph,
        node: Uuid,
        point: Uuid,
        text: impl Into<String>,
    ) -> bool {
        let Some(old) = graph
            .node(node)
            .filter(|n| !n.reference_locked)
            .and_then(|n| n.key_points.iter().find(|k| k.id == point))
            .map(|k| k.text.clone())
        else {
            return false;
        };
        let new = text.into();
        if old != new {
            graph.set_key_point(node, point, new.clone());
            self.record(Edit::SetKeyPoint {
                node,
                point,
                old,
                new,
            });
        }
        true
    }

    /// Returns `false` if the map has no such node, the node no such key
    /// point, or the node's reference is locked.
    pub fn remove_key_point(&mut self, graph: &mut MapGraph, node: Uuid, point: Uuid) -> bool {
        if graph.node(node).is_none_or(|n| n.reference_locked) {
            return false;
        }
        let Some((index, point)) = graph.take_key_point(node, point) else {
            return false;
        };
        self.record(Edit::RemoveKeyPoint { node, index, point });
        true
    }

    /// Moves a key point to place `to` in the node's list (the last place if
    /// `to` is past the end) as one step. Moving it where it already is
    /// records nothing. Returns `false` if the map has no such node, the node
    /// no such key point, or the node's reference is locked.
    pub fn move_key_point(
        &mut self,
        graph: &mut MapGraph,
        node: Uuid,
        point: Uuid,
        to: usize,
    ) -> bool {
        if graph.node(node).is_none_or(|n| n.reference_locked) {
            return false;
        }
        let Some((from, to)) = graph.move_key_point(node, point, to) else {
            return false;
        };
        if from != to {
            self.record(Edit::MoveKeyPoint {
                node,
                point,
                from,
                to,
            });
        }
        true
    }

    /// Returns `false` if the map has no such node.
    pub fn move_node(&mut self, graph: &mut MapGraph, id: Uuid, x: f32, y: f32) -> bool {
        let Some(from) = graph.node(id).map(|n| (n.x, n.y)) else {
            return false;
        };
        graph.move_node(id, x, y);
        self.record_move(graph, id, from)
    }

    /// Moves many nodes at once, e.g. to the places an auto-layout worked
    /// out: `places` is `(id, x, y)` for each, every node at most once. One
    /// step to undo (one edit, not one per node), and one pass over the map
    /// (calling [`move_node`](Self::move_node) for each node looks every one
    /// up by scanning, which is quadratic for a whole map). Nodes already in
    /// place are left out. Returns `false`, changing nothing, if a node is
    /// not in the map.
    pub fn move_nodes(&mut self, graph: &mut MapGraph, places: &[(Uuid, f32, f32)]) -> bool {
        let now_at: HashMap<Uuid, Pos> = graph.nodes().iter().map(|n| (n.id, (n.x, n.y))).collect();
        let mut moves = Vec::new();
        for &(id, x, y) in places {
            let Some(&from) = now_at.get(&id) else {
                return false;
            };
            if from != (x, y) {
                moves.push((id, from, (x, y)));
            }
        }
        if moves.is_empty() {
            return true;
        }
        let to: Vec<(Uuid, Pos)> = moves.iter().map(|&(id, _, to)| (id, to)).collect();
        graph.move_nodes(&to);
        self.record(Edit::MoveNodes(moves));
        true
    }

    /// For drags: the UI moves the node with [`MapGraph::move_node`] while
    /// dragging, then calls this on release with where the drag started.
    /// Records one step from `from` to where the node is now (nothing if it
    /// didn't move). Returns `false` if the map has no such node.
    pub fn record_move(&mut self, graph: &MapGraph, id: Uuid, from: (f32, f32)) -> bool {
        let Some(to) = graph.node(id).map(|n| (n.x, n.y)) else {
            return false;
        };
        if from != to {
            self.record(Edit::MoveNode { id, from, to });
        }
        true
    }

    /// Removes the node and its links. Returns `false` if there's no such node.
    pub fn remove_node(&mut self, graph: &mut MapGraph, id: Uuid) -> bool {
        let Some(removed) = graph.take_node(id) else {
            return false;
        };
        self.record(Edit::RemoveNode(removed));
        true
    }

    /// Like [`MapGraph::add_requires`]; a refused link records nothing.
    pub fn add_requires(
        &mut self,
        graph: &mut MapGraph,
        prerequisite: Uuid,
        dependent: Uuid,
    ) -> Result<Uuid, LinkError> {
        let id = graph.add_requires(prerequisite, dependent)?;
        let index = graph.edges().len() - 1;
        self.record(Edit::AddLink {
            index,
            edge: graph.edges()[index].clone(),
        });
        Ok(id)
    }

    /// Like [`MapGraph::add_related`]; a refused link records nothing.
    pub fn add_related(
        &mut self,
        graph: &mut MapGraph,
        a: Uuid,
        b: Uuid,
    ) -> Result<Uuid, LinkError> {
        let id = graph.add_related(a, b)?;
        let index = graph.edges().len() - 1;
        self.record(Edit::AddLink {
            index,
            edge: graph.edges()[index].clone(),
        });
        Ok(id)
    }

    /// Returns `false` if the map has no such link.
    pub fn remove_edge(&mut self, graph: &mut MapGraph, id: Uuid) -> bool {
        let Some((index, edge)) = graph.take_edge(id) else {
            return false;
        };
        self.record(Edit::RemoveLink { index, edge });
        true
    }

    /// Runs `f` and records every edit it makes through the history as one
    /// step, e.g. deleting a multi-selection or an auto-layout. Nested calls
    /// join the outermost step.
    pub fn batch<R>(
        &mut self,
        graph: &mut MapGraph,
        f: impl FnOnce(&mut Self, &mut MapGraph) -> R,
    ) -> R {
        self.batch_depth += 1;
        let result = f(self, graph);
        self.batch_depth -= 1;
        if self.batch_depth == 0 && !self.pending.is_empty() {
            let mut edits = std::mem::take(&mut self.pending);
            let edit = if edits.len() == 1 {
                edits.remove(0)
            } else {
                Edit::Batch(edits)
            };
            // A batch never joins or is joined by a text edit.
            self.text_open = false;
            self.record(edit);
            self.text_open = false;
        }
        result
    }

    /// Undoes the newest step. `Ok(false)` if there is none (or a
    /// [`batch`](Self::batch) is running). On error the map is unchanged and
    /// the history is cleared.
    pub fn undo(&mut self, graph: &mut MapGraph) -> Result<bool, UndoError> {
        if self.batch_depth > 0 {
            return Ok(false);
        }
        self.text_open = false;
        let Some(edit) = self.undo.pop_back() else {
            return Ok(false);
        };
        match apply(graph, &edit, false) {
            Ok(()) => {
                self.redo.push(edit);
                Ok(true)
            }
            Err(e) => {
                self.clear();
                Err(e)
            }
        }
    }

    /// Redoes the newest undone step; otherwise like [`undo`](Self::undo).
    pub fn redo(&mut self, graph: &mut MapGraph) -> Result<bool, UndoError> {
        if self.batch_depth > 0 {
            return Ok(false);
        }
        self.text_open = false;
        let Some(edit) = self.redo.pop() else {
            return Ok(false);
        };
        match apply(graph, &edit, true) {
            Ok(()) => {
                self.undo.push_back(edit);
                Ok(true)
            }
            Err(e) => {
                self.clear();
                Err(e)
            }
        }
    }

    fn record(&mut self, edit: Edit) {
        if self.batch_depth > 0 {
            self.pending.push(edit);
            return;
        }
        self.redo.clear();
        let is_text = matches!(
            edit,
            Edit::RenameMap { .. }
                | Edit::RenameNode { .. }
                | Edit::SetNotes { .. }
                | Edit::SetReference { .. }
                | Edit::SetKeyPoint { .. }
        );
        if is_text
            && self.text_open
            && let Some(last) = self.undo.back_mut()
            && merge(last, &edit)
        {
            // Typed back to where the step started: nothing left to undo.
            if is_noop(last) {
                self.undo.pop_back();
                self.text_open = false;
            }
            return;
        }
        self.text_open = is_text || matches!(edit, Edit::AddNode(_) | Edit::AddKeyPoint { .. });
        self.undo.push_back(edit);
        if self.undo.len() > self.limit {
            self.undo.pop_front();
        }
    }
}

/// Joins `next` into `last` if both edit the same text, or if `next` names
/// the node, or writes the key point, that `last` added.
fn merge(last: &mut Edit, next: &Edit) -> bool {
    match (last, next) {
        (Edit::AddNode(added), Edit::RenameNode { id, new, .. }) if added.node.id == *id => {
            added.node.title.clone_from(new);
            true
        }
        (
            Edit::AddKeyPoint { node, point, .. },
            Edit::SetKeyPoint {
                node: next_node,
                point: next_point,
                new,
                ..
            },
        ) if node == next_node && point.id == *next_point => {
            point.text.clone_from(new);
            true
        }
        (Edit::RenameMap { new, .. }, Edit::RenameMap { new: next_new, .. }) => {
            new.clone_from(next_new);
            true
        }
        (
            Edit::SetKeyPoint {
                node, point, new, ..
            },
            Edit::SetKeyPoint {
                node: next_node,
                point: next_point,
                new: next_new,
                ..
            },
        ) if node == next_node && point == next_point => {
            new.clone_from(next_new);
            true
        }
        (
            Edit::RenameNode { id, new, .. },
            Edit::RenameNode {
                id: next_id,
                new: next_new,
                ..
            },
        )
        | (
            Edit::SetNotes { id, new, .. },
            Edit::SetNotes {
                id: next_id,
                new: next_new,
                ..
            },
        )
        | (
            Edit::SetReference { id, new, .. },
            Edit::SetReference {
                id: next_id,
                new: next_new,
                ..
            },
        ) if *id == *next_id => {
            new.clone_from(next_new);
            true
        }
        _ => false,
    }
}

fn is_noop(edit: &Edit) -> bool {
    match edit {
        Edit::RenameMap { old, new }
        | Edit::RenameNode { old, new, .. }
        | Edit::SetNotes { old, new, .. }
        | Edit::SetReference { old, new, .. }
        | Edit::SetKeyPoint { old, new, .. } => old == new,
        Edit::MoveNode { from, to, .. } => from == to,
        _ => false,
    }
}

/// Applies `edit` (`forward`) or its reverse. On error the map is unchanged.
fn apply(graph: &mut MapGraph, edit: &Edit, forward: bool) -> Result<(), UndoError> {
    let pick = |old: &String, new: &String| if forward { new.clone() } else { old.clone() };
    match edit {
        Edit::RenameMap { old, new } => {
            graph.rename(pick(old, new));
            Ok(())
        }
        Edit::AddNode(removed) if forward => restore_node(graph, removed),
        Edit::RemoveNode(removed) if !forward => restore_node(graph, removed),
        Edit::AddNode(removed) | Edit::RemoveNode(removed) => {
            let id = removed.node.id;
            graph
                .take_node(id)
                .map(|_| ())
                .ok_or(UndoError::Missing(id))
        }
        Edit::MoveNode { id, from, to } => {
            let (x, y) = if forward { *to } else { *from };
            found(graph.move_node(*id, x, y), *id)
        }
        Edit::MoveNodes(moves) => {
            let places: Vec<(Uuid, Pos)> = moves
                .iter()
                .map(|&(id, from, to)| (id, if forward { to } else { from }))
                .collect();
            // Never empty: `History::move_nodes` records nothing for no moves.
            found(graph.move_nodes(&places), moves[0].0)
        }
        Edit::RenameNode { id, old, new } => found(graph.rename_node(*id, pick(old, new)), *id),
        Edit::SetNotes { id, old, new } => found(graph.set_notes(*id, pick(old, new)), *id),
        Edit::SetReference { id, old, new } => found(graph.set_reference(*id, pick(old, new)), *id),
        Edit::SetReferenceLocked { id, old, new } => found(
            graph.set_reference_locked(*id, if forward { *new } else { *old }),
            *id,
        ),
        Edit::SetColor { id, old, new } => {
            found(graph.set_color(*id, if forward { *new } else { *old }), *id)
        }
        Edit::SetKeyPoint {
            node,
            point,
            old,
            new,
        } => found(graph.set_key_point(*node, *point, pick(old, new)), *point),
        Edit::AddKeyPoint { node, index, point } if forward => {
            restore_key_point(graph, *node, *index, point)
        }
        Edit::RemoveKeyPoint { node, index, point } if !forward => {
            restore_key_point(graph, *node, *index, point)
        }
        Edit::AddKeyPoint { node, point, .. } | Edit::RemoveKeyPoint { node, point, .. } => graph
            .take_key_point(*node, point.id)
            .map(|_| ())
            .ok_or(UndoError::Missing(point.id)),
        Edit::MoveKeyPoint {
            node,
            point,
            from,
            to,
        } => graph
            .move_key_point(*node, *point, if forward { *to } else { *from })
            .map(|_| ())
            .ok_or(UndoError::Missing(*point)),
        Edit::AddLink { index, edge } if forward => restore_edge(graph, *index, edge),
        Edit::RemoveLink { index, edge } if !forward => restore_edge(graph, *index, edge),
        Edit::AddLink { edge, .. } | Edit::RemoveLink { edge, .. } => graph
            .take_edge(edge.id)
            .map(|_| ())
            .ok_or(UndoError::Missing(edge.id)),
        Edit::Batch(edits) => apply_batch(graph, edits, forward),
    }
}

fn found(ok: bool, id: Uuid) -> Result<(), UndoError> {
    if ok {
        Ok(())
    } else {
        Err(UndoError::Missing(id))
    }
}

fn restore_node(graph: &mut MapGraph, removed: &RemovedNode) -> Result<(), UndoError> {
    graph
        .restore_node(removed.clone())
        .map_err(UndoError::Restore)
}

fn restore_key_point(
    graph: &mut MapGraph,
    node: Uuid,
    index: usize,
    point: &KeyPoint,
) -> Result<(), UndoError> {
    graph
        .restore_key_point(node, index, point.clone())
        .map_err(UndoError::Restore)
}

fn restore_edge(graph: &mut MapGraph, index: usize, edge: &Edge) -> Result<(), UndoError> {
    graph
        .restore_edge(index, edge.clone())
        .map_err(UndoError::Restore)
}

/// Redo runs the edits in order, undo newest first. If one fails, the ones
/// already applied are reversed, so the map is as it was.
fn apply_batch(graph: &mut MapGraph, edits: &[Edit], forward: bool) -> Result<(), UndoError> {
    let ordered: Vec<&Edit> = if forward {
        edits.iter().collect()
    } else {
        edits.iter().rev().collect()
    };
    for (done, edit) in ordered.iter().enumerate() {
        if let Err(e) = apply(graph, edit, forward) {
            for edit in ordered[..done].iter().rev() {
                // Reversing an edit that just succeeded can't fail.
                let _ = apply(graph, edit, !forward);
            }
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nodes a, b, c, d; links a → b, a → c, b → c (b's links not adjacent).
    fn sample() -> (MapGraph, Vec<Uuid>) {
        let mut g = MapGraph::new("Sample");
        let ids: Vec<Uuid> = ["a", "b", "c", "d"]
            .iter()
            .enumerate()
            .map(|(i, t)| g.add_node(*t, i as f32 * 100., 0.))
            .collect();
        g.add_requires(ids[0], ids[1]).unwrap();
        g.add_requires(ids[0], ids[2]).unwrap();
        g.add_requires(ids[1], ids[2]).unwrap();
        (g, ids)
    }

    /// Makes one edit through a fresh history on the sample map, then checks
    /// that undo restores the map and redo the edit, twice over.
    fn round_trip(name: &str, edit: impl FnOnce(&mut History, &mut MapGraph, &[Uuid])) {
        round_trip_after(name, |_, _| {}, edit);
    }

    /// Like [`round_trip`], with `setup` changing the sample map first,
    /// outside the history.
    fn round_trip_after(
        name: &str,
        setup: impl FnOnce(&mut MapGraph, &[Uuid]),
        edit: impl FnOnce(&mut History, &mut MapGraph, &[Uuid]),
    ) {
        let (mut g, ids) = sample();
        setup(&mut g, &ids);
        let mut h = History::new();
        let before = g.without_updated();
        edit(&mut h, &mut g, &ids);
        let after = g.without_updated();
        assert_ne!(after, before, "{name}: the edit should change the map");
        for _ in 0..2 {
            assert_eq!(h.undo(&mut g), Ok(true), "{name}: undo");
            assert_eq!(g.without_updated(), before, "{name}: after undo");
            assert!(!h.can_undo(), "{name}: should be one step");
            assert_eq!(h.redo(&mut g), Ok(true), "{name}: redo");
            assert_eq!(g.without_updated(), after, "{name}: after redo");
            assert!(!h.can_redo(), "{name}: redo list should be empty");
        }
    }

    #[test]
    fn move_nodes_refuses_a_missing_node_and_changes_nothing() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let before = g.without_updated();
        let missing = Uuid::now_v7();
        let places = [(ids[0], 5., 5.), (missing, 1., 1.)];
        assert!(!h.move_nodes(&mut g, &places));
        assert_eq!(g.without_updated(), before);
        assert!(!h.can_undo());
    }

    #[test]
    fn move_nodes_records_no_step_when_nothing_moves() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let places: Vec<_> = ids
            .iter()
            .map(|&id| {
                let n = g.node(id).unwrap();
                (id, n.x, n.y)
            })
            .collect();
        assert!(h.move_nodes(&mut g, &places));
        assert!(!h.can_undo());
    }

    #[test]
    fn every_edit_undoes_and_redoes() {
        round_trip("rename map", |h, g, _| h.rename_map(g, "Renamed"));
        round_trip("add node", |h, g, _| {
            h.add_node(g, "e", 400., 0.);
        });
        round_trip("rename node", |h, g, ids| {
            assert!(h.rename_node(g, ids[0], "A"));
        });
        round_trip("set notes", |h, g, ids| {
            assert!(h.set_notes(g, ids[0], "Some notes"));
        });
        round_trip("set reference", |h, g, ids| {
            assert!(h.set_reference(g, ids[0], "A reference"));
        });
        round_trip("lock reference", |h, g, ids| {
            assert!(h.set_reference_locked(g, ids[0], true));
        });
        round_trip_after(
            "unlock reference",
            |g, ids| {
                g.set_reference_locked(ids[0], true);
            },
            |h, g, ids| {
                assert!(h.set_reference_locked(g, ids[0], false));
            },
        );
        round_trip("add key point", |h, g, ids| {
            h.add_key_point(g, ids[0], "One").unwrap();
        });
        round_trip("add and write key point", |h, g, ids| {
            let k = h.add_key_point(g, ids[0], "").unwrap();
            assert!(h.set_key_point(g, ids[0], k, "Written"));
        });
        round_trip_after(
            "edit key point",
            |g, ids| {
                g.add_key_point(ids[0], "One").unwrap();
            },
            |h, g, ids| {
                let k = g.node(ids[0]).unwrap().key_points[0].id;
                assert!(h.set_key_point(g, ids[0], k, "Two"));
            },
        );
        round_trip_after(
            "remove the middle key point",
            |g, ids| {
                for text in ["One", "Two", "Three"] {
                    g.add_key_point(ids[0], text).unwrap();
                }
            },
            |h, g, ids| {
                let k = g.node(ids[0]).unwrap().key_points[1].id;
                assert!(h.remove_key_point(g, ids[0], k));
            },
        );
        round_trip_after(
            "move a key point",
            |g, ids| {
                for text in ["One", "Two", "Three"] {
                    g.add_key_point(ids[0], text).unwrap();
                }
            },
            |h, g, ids| {
                let k = g.node(ids[0]).unwrap().key_points[0].id;
                assert!(h.move_key_point(g, ids[0], k, 2));
                let texts: Vec<_> = g
                    .node(ids[0])
                    .unwrap()
                    .key_points
                    .iter()
                    .map(|k| k.text.clone())
                    .collect();
                assert_eq!(texts, ["Two", "Three", "One"]);
            },
        );
        round_trip_after(
            "remove node with key points",
            |g, ids| {
                g.set_reference(ids[1], "A reference");
                g.add_key_point(ids[1], "One").unwrap();
                g.add_key_point(ids[1], "Two").unwrap();
            },
            |h, g, ids| assert!(h.remove_node(g, ids[1])),
        );
        round_trip("move node", |h, g, ids| {
            assert!(h.move_node(g, ids[0], 10., 20.));
        });
        round_trip("move many nodes", |h, g, ids| {
            let places: Vec<_> = ids
                .iter()
                .enumerate()
                .map(|(i, &id)| (id, 100. + i as f32, 200. - i as f32))
                .collect();
            assert!(h.move_nodes(g, &places));
        });
        round_trip("drag", |h, g, ids| {
            let start = g.node(ids[0]).map(|n| (n.x, n.y)).unwrap();
            g.move_node(ids[0], 5., 5.);
            g.move_node(ids[0], 10., 20.);
            assert!(h.record_move(g, ids[0], start));
        });
        round_trip("remove node with links", |h, g, ids| {
            assert!(h.remove_node(g, ids[1]));
        });
        round_trip("add link", |h, g, ids| {
            h.add_requires(g, ids[2], ids[3]).unwrap();
        });
        round_trip("add related link", |h, g, ids| {
            h.add_related(g, ids[3], ids[0]).unwrap();
        });
        round_trip_after(
            "remove node with a related link",
            |g, ids| {
                g.add_related(ids[1], ids[3]).unwrap();
            },
            |h, g, ids| assert!(h.remove_node(g, ids[1])),
        );
        round_trip("remove link", |h, g, _| {
            let middle = g.edges()[1].id;
            assert!(h.remove_edge(g, middle));
        });
        round_trip("batch", |h, g, ids| {
            h.batch(g, |h, g| {
                assert!(h.remove_node(g, ids[1]));
                h.add_requires(g, ids[2], ids[3]).unwrap();
                assert!(h.move_node(g, ids[3], 0., 300.));
                // A nested batch joins the outer one.
                h.batch(g, |h, g| h.rename_map(g, "Renamed"));
            });
        });
    }

    #[test]
    fn refused_and_unchanged_edits_record_nothing() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        assert_eq!(
            h.add_requires(&mut g, ids[2], ids[0]),
            Err(LinkError::WouldCreateCycle)
        );
        assert_eq!(
            h.add_related(&mut g, ids[1], ids[0]),
            Err(LinkError::AlreadyLinked)
        );
        h.rename_map(&mut g, "Sample");
        assert!(h.rename_node(&mut g, ids[0], "a"));
        assert!(h.set_notes(&mut g, ids[0], ""));
        assert!(h.move_node(&mut g, ids[0], 0., 0.));
        assert!(h.record_move(&g, ids[0], (0., 0.)));
        h.batch(&mut g, |_, _| {});
        let missing = Uuid::now_v7();
        assert!(!h.rename_node(&mut g, missing, "x"));
        assert!(!h.move_node(&mut g, missing, 1., 1.));
        assert!(!h.remove_node(&mut g, missing));
        assert!(!h.remove_edge(&mut g, missing));
        assert!(!h.can_undo());
        assert_eq!(h.undo(&mut g), Ok(false));
        assert_eq!(h.redo(&mut g), Ok(false));
    }

    #[test]
    fn typing_a_title_is_one_step() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        for title in ["V", "Ve", "Vec"] {
            h.rename_node(&mut g, ids[0], title);
        }
        h.undo(&mut g).unwrap();
        assert_eq!(g.node(ids[0]).unwrap().title, "a");
        assert!(!h.can_undo());
        h.redo(&mut g).unwrap();
        assert_eq!(g.node(ids[0]).unwrap().title, "Vec");
    }

    #[test]
    fn seal_and_other_edits_end_a_text_step() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        h.set_notes(&mut g, ids[0], "one");
        h.seal();
        h.set_notes(&mut g, ids[0], "one two");
        h.move_node(&mut g, ids[0], 1., 1.);
        h.set_notes(&mut g, ids[0], "one two three");
        h.set_notes(&mut g, ids[1], "other node");
        let notes = |g: &MapGraph| g.node(ids[0]).unwrap().notes.clone();
        h.undo(&mut g).unwrap(); // other node
        assert_eq!(notes(&g), "one two three");
        h.undo(&mut g).unwrap();
        assert_eq!(notes(&g), "one two");
        h.undo(&mut g).unwrap(); // the move
        h.undo(&mut g).unwrap();
        assert_eq!(notes(&g), "one");
        h.undo(&mut g).unwrap();
        assert_eq!(notes(&g), "");
        assert!(!h.can_undo());
    }

    #[test]
    fn typing_a_reference_or_key_point_is_one_step_each() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let (first, second) = (
            g.add_key_point(ids[0], "").unwrap(),
            g.add_key_point(ids[0], "").unwrap(),
        );
        for text in ["A", "A g", "A grid"] {
            h.set_reference(&mut g, ids[0], text);
        }
        for text in ["R", "Ro", "Rows"] {
            h.set_key_point(&mut g, ids[0], first, text);
        }
        for text in ["C", "Co", "Cols"] {
            h.set_key_point(&mut g, ids[0], second, text);
        }
        let node = |g: &MapGraph| g.node(ids[0]).unwrap().clone();
        h.undo(&mut g).unwrap(); // second key point
        assert_eq!(node(&g).key_points[1].text, "");
        assert_eq!(node(&g).key_points[0].text, "Rows");
        h.undo(&mut g).unwrap(); // first key point
        assert_eq!(node(&g).key_points[0].text, "");
        assert_eq!(node(&g).reference, "A grid");
        h.undo(&mut g).unwrap(); // reference
        assert_eq!(node(&g).reference, "");
        assert!(!h.can_undo());
    }

    #[test]
    fn adding_and_writing_a_key_point_is_one_step() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        h.move_node(&mut g, ids[0], 1., 1.);
        let k = h.add_key_point(&mut g, ids[0], "").unwrap();
        h.set_key_point(&mut g, ids[0], k, "Cl");
        h.set_key_point(&mut g, ids[0], k, "Closed under +");
        h.undo(&mut g).unwrap();
        assert!(g.node(ids[0]).unwrap().key_points.is_empty());
        assert_eq!(g.node(ids[0]).map(|n| (n.x, n.y)), Some((1., 1.)));
        h.redo(&mut g).unwrap();
        assert_eq!(g.node(ids[0]).unwrap().key_points[0].text, "Closed under +");
    }

    #[test]
    fn moving_a_key_point_keeps_the_others_in_order_and_ignores_no_moves() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let points: Vec<Uuid> = ["One", "Two", "Three"]
            .into_iter()
            .map(|t| g.add_key_point(ids[0], t).unwrap())
            .collect();
        let order = |g: &MapGraph| -> Vec<String> {
            g.node(ids[0])
                .unwrap()
                .key_points
                .iter()
                .map(|k| k.text.clone())
                .collect()
        };

        // Where it already is, and past the end (the last place).
        assert!(h.move_key_point(&mut g, ids[0], points[1], 1));
        assert!(!h.can_undo());
        assert!(h.move_key_point(&mut g, ids[0], points[0], 99));
        assert_eq!(order(&g), ["Two", "Three", "One"]);
        assert!(h.move_key_point(&mut g, ids[0], points[0], 0));
        assert_eq!(order(&g), ["One", "Two", "Three"]);

        // Unknown node or point.
        assert!(!h.move_key_point(&mut g, Uuid::now_v7(), points[0], 1));
        assert!(!h.move_key_point(&mut g, ids[0], Uuid::now_v7(), 1));

        // Undo twice gives the start; the IDs travelled with their text.
        assert_eq!(h.undo(&mut g), Ok(true));
        assert_eq!(order(&g), ["Two", "Three", "One"]);
        assert_eq!(h.undo(&mut g), Ok(true));
        assert_eq!(order(&g), ["One", "Two", "Three"]);
        let ids_now: Vec<Uuid> = g
            .node(ids[0])
            .unwrap()
            .key_points
            .iter()
            .map(|k| k.id)
            .collect();
        assert_eq!(ids_now, points);
    }

    #[test]
    fn a_locked_reference_refuses_moving_key_points() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let first = h.add_key_point(&mut g, ids[0], "One").unwrap();
        h.add_key_point(&mut g, ids[0], "Two").unwrap();
        h.seal();
        assert!(h.set_reference_locked(&mut g, ids[0], true));
        let locked = g.clone();
        assert!(!h.move_key_point(&mut g, ids[0], first, 1));
        assert_eq!(g, locked);
    }

    #[test]
    fn a_locked_reference_refuses_reference_and_key_point_edits() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        h.set_reference(&mut g, ids[0], "Grid");
        let k = h.add_key_point(&mut g, ids[0], "Rows").unwrap();
        h.seal();
        assert!(h.set_reference_locked(&mut g, ids[0], true));
        let locked = g.clone();

        assert!(!h.set_reference(&mut g, ids[0], "Other"));
        assert_eq!(h.add_key_point(&mut g, ids[0], "New"), None);
        assert!(!h.set_key_point(&mut g, ids[0], k, "Other"));
        assert!(!h.remove_key_point(&mut g, ids[0], k));
        assert_eq!(g, locked);

        // Other concepts, and other edits of this one, are not affected.
        assert!(h.set_reference(&mut g, ids[1], "Elsewhere"));
        assert!(h.rename_node(&mut g, ids[0], "Renamed"));
        assert!(h.move_node(&mut g, ids[0], 5., 5.));

        // Unlocking allows edits again.
        assert!(h.set_reference_locked(&mut g, ids[0], false));
        assert!(h.set_reference(&mut g, ids[0], "Other"));
        assert!(h.remove_key_point(&mut g, ids[0], k));
    }

    #[test]
    fn a_color_label_undoes_and_redoes_and_a_repeat_records_nothing() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        assert!(h.set_color(&mut g, ids[0], Some(Tint::Blue)));
        assert!(h.set_color(&mut g, ids[0], Some(Tint::Blue)));
        assert!(h.set_color(&mut g, ids[0], None));
        assert!(!h.set_color(&mut g, Uuid::now_v7(), Some(Tint::Red)));
        assert_eq!(g.node(ids[0]).unwrap().color, None);

        assert_eq!(h.undo(&mut g), Ok(true));
        assert_eq!(g.node(ids[0]).unwrap().color, Some(Tint::Blue));
        assert_eq!(h.undo(&mut g), Ok(true));
        assert_eq!(g.node(ids[0]).unwrap().color, None);
        // The repeat made no step: nothing is left to undo.
        assert_eq!(h.undo(&mut g), Ok(false));
        assert_eq!(h.redo(&mut g), Ok(true));
        assert_eq!(g.node(ids[0]).unwrap().color, Some(Tint::Blue));
    }

    #[test]
    fn undo_reaches_the_lock_before_the_edits_it_protects() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        h.set_reference(&mut g, ids[0], "Grid");
        h.set_reference_locked(&mut g, ids[0], true);
        // Undo steps back over the lock first, then over the text.
        assert_eq!(h.undo(&mut g), Ok(true));
        assert!(!g.node(ids[0]).unwrap().reference_locked);
        assert_eq!(g.node(ids[0]).unwrap().reference, "Grid");
        assert_eq!(h.undo(&mut g), Ok(true));
        assert_eq!(g.node(ids[0]).unwrap().reference, "");
        // And forward again.
        assert_eq!(h.redo(&mut g), Ok(true));
        assert_eq!(h.redo(&mut g), Ok(true));
        let node = g.node(ids[0]).unwrap();
        assert_eq!(
            (node.reference.as_str(), node.reference_locked),
            ("Grid", true)
        );
    }

    #[test]
    fn locking_ends_the_typing_run_and_a_repeat_records_nothing() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        h.set_reference(&mut g, ids[0], "A");
        h.set_reference_locked(&mut g, ids[0], true);
        // Already locked: no new step.
        assert!(h.set_reference_locked(&mut g, ids[0], true));
        h.set_reference_locked(&mut g, ids[0], false);
        // Typing after unlocking is a new step, not joined to the old text.
        h.set_reference(&mut g, ids[0], "AB");
        h.undo(&mut g).unwrap();
        assert_eq!(g.node(ids[0]).unwrap().reference, "A");
        // Missing node.
        assert!(!h.set_reference_locked(&mut g, Uuid::now_v7(), true));
    }

    #[test]
    fn seal_ends_writing_a_new_key_point() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let k = h.add_key_point(&mut g, ids[0], "").unwrap();
        h.seal();
        h.set_key_point(&mut g, ids[0], k, "text");
        h.undo(&mut g).unwrap();
        assert_eq!(g.node(ids[0]).unwrap().key_points[0].text, "");
        h.undo(&mut g).unwrap();
        assert!(g.node(ids[0]).unwrap().key_points.is_empty());
    }

    #[test]
    fn key_point_edits_to_missing_things_record_nothing() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let k = g.add_key_point(ids[0], "One").unwrap();
        let missing = Uuid::now_v7();
        assert!(h.add_key_point(&mut g, missing, "x").is_none());
        assert!(!h.set_reference(&mut g, missing, "x"));
        assert!(!h.set_key_point(&mut g, missing, k, "x"));
        assert!(!h.set_key_point(&mut g, ids[0], missing, "x"));
        assert!(!h.remove_key_point(&mut g, ids[0], missing));
        assert!(h.set_key_point(&mut g, ids[0], k, "One"));
        assert!(h.set_reference(&mut g, ids[0], ""));
        assert!(!h.can_undo());
    }

    #[test]
    fn a_key_point_step_that_no_longer_fits_is_refused() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let k = h.add_key_point(&mut g, ids[0], "One").unwrap();
        g.remove_key_point(ids[0], k); // bypasses the history
        let before = g.clone();
        assert_eq!(h.undo(&mut g), Err(UndoError::Missing(k)));
        assert_eq!(g, before);
        assert!(!h.can_undo() && !h.can_redo());
    }

    #[test]
    fn typing_back_to_the_start_leaves_no_step() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        h.rename_node(&mut g, ids[0], "ab");
        h.rename_node(&mut g, ids[0], "a");
        assert!(!h.can_undo());
    }

    #[test]
    fn adding_and_naming_a_node_is_one_step() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        h.move_node(&mut g, ids[0], 1., 1.);
        let e = h.add_node(&mut g, "New concept", 0., 0.);
        h.rename_node(&mut g, e, "Eigen");
        h.rename_node(&mut g, e, "Eigenvalues");
        h.undo(&mut g).unwrap();
        assert!(g.node(e).is_none());
        assert_eq!(g.node(ids[0]).map(|n| (n.x, n.y)), Some((1., 1.)));
        h.redo(&mut g).unwrap();
        assert_eq!(g.node(e).unwrap().title, "Eigenvalues");
    }

    #[test]
    fn seal_and_other_edits_end_naming_a_new_node() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let e = h.add_node(&mut g, "e", 0., 0.);
        h.seal();
        h.rename_node(&mut g, e, "sealed");
        let f = h.add_node(&mut g, "f", 0., 0.);
        h.move_node(&mut g, ids[0], 1., 1.);
        h.rename_node(&mut g, f, "after a move");
        let title = |g: &MapGraph, id| g.node(id).map(|n| n.title.clone());
        h.undo(&mut g).unwrap();
        assert_eq!(title(&g, f).as_deref(), Some("f"));
        h.undo(&mut g).unwrap(); // the move
        h.undo(&mut g).unwrap();
        assert_eq!(title(&g, f), None);
        h.undo(&mut g).unwrap();
        assert_eq!(title(&g, e).as_deref(), Some("e"));
        h.undo(&mut g).unwrap();
        assert_eq!(title(&g, e), None);
        assert!(!h.can_undo());
    }

    #[test]
    fn a_new_edit_clears_redo() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        h.move_node(&mut g, ids[0], 1., 1.);
        h.undo(&mut g).unwrap();
        assert!(h.can_redo());
        h.move_node(&mut g, ids[0], 2., 2.);
        assert!(!h.can_redo());
    }

    #[test]
    fn only_the_newest_steps_are_kept() {
        let (mut g, ids) = sample();
        let mut h = History::with_limit(3);
        for i in 1..=5 {
            h.move_node(&mut g, ids[0], i as f32, 0.);
        }
        while h.undo(&mut g).unwrap() {}
        assert_eq!(g.node(ids[0]).unwrap().x, 2.);
    }

    #[test]
    fn a_step_that_no_longer_fits_is_refused_and_clears_history() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        h.move_node(&mut g, ids[0], 1., 1.);
        let e = h.add_node(&mut g, "e", 0., 0.);
        g.remove_node(e); // bypasses the history
        let before = g.clone();
        assert_eq!(h.undo(&mut g), Err(UndoError::Missing(e)));
        assert_eq!(g, before);
        assert!(!h.can_undo() && !h.can_redo());
    }

    #[test]
    fn a_failing_batch_is_rolled_back() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let e = h.batch(&mut g, |h, g| {
            let e = h.add_node(g, "e", 0., 0.);
            h.move_node(g, ids[0], 1., 1.);
            e
        });
        g.remove_node(e); // bypasses the history
        let before = g.without_updated();
        // Undo moves a back first, then fails on e and moves a forward again.
        assert_eq!(h.undo(&mut g), Err(UndoError::Missing(e)));
        assert_eq!(g.without_updated(), before);
    }

    #[test]
    fn a_restore_that_would_close_a_cycle_is_refused() {
        let (mut g, ids) = sample();
        let mut h = History::new();
        let a_to_b = g.edges()[0].id;
        h.remove_edge(&mut g, a_to_b);
        g.add_requires(ids[1], ids[0]).unwrap(); // bypasses the history
        let err = h.undo(&mut g).unwrap_err();
        assert!(matches!(
            err,
            UndoError::Restore(LoadError::BadLink {
                reason: LinkError::WouldCreateCycle,
                ..
            })
        ));
    }
}
