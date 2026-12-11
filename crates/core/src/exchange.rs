//! Maps in and out of nella as text: each format turns a [`MapGraph`] into
//! a file's contents and back. Reading and writing files, and naming an
//! imported map, is up to the caller.

use std::collections::HashMap;

use uuid::Uuid;

use crate::layout::{Spacing, layout};
use crate::model::MapGraph;

pub mod csv;
pub mod json;
pub mod outline;
pub mod reviews;

/// Places every concept with [`layout`], for formats that carry no
/// positions. A valid map has no cycles, so the layout can't fail; if it
/// did, the positions are left as they are.
fn arrange(graph: &mut MapGraph) {
    let index: HashMap<Uuid, usize> = graph
        .nodes()
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id, i))
        .collect();
    let links: Vec<(usize, usize)> = graph
        .requires_edges()
        .map(|e| (index[&e.from_node], index[&e.to_node]))
        .collect();
    let ids: Vec<Uuid> = graph.nodes().iter().map(|n| n.id).collect();
    if let Ok(positions) = layout(ids.len(), &links, &Spacing::default()) {
        for (id, (x, y)) in ids.into_iter().zip(positions) {
            graph.move_node(id, x, y);
        }
    }
}
