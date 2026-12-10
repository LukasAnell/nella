//! Writes a sample map (linked concepts plus a few unlinked ones, laid out
//! with `layout::layout`) to a nella database, for trying the graph view
//! before concepts can be added in the app:
//!
//! ```text
//! cargo run -p nella-core --example sample_map -- ~/.local/share/nella/nella.db
//! ```
//!
//! Each run adds a new map; delete it from the app's sidebar. The app reads
//! the map list on startup, so restart it afterwards.

use std::error::Error;
use std::path::PathBuf;

use nella_core::layout::{Spacing, layout};
use nella_core::model::MapGraph;
use nella_core::store::Store;

const LINKED: usize = 30;
const UNLINKED: usize = 5;

fn main() -> Result<(), Box<dyn Error>> {
    let path = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("usage: sample_map <path to nella.db>")?,
    );
    let edges = sample_edges();
    let positions = layout(LINKED + UNLINKED, &edges, &Spacing::default())?;

    let mut graph = MapGraph::new("Sample map");
    let ids: Vec<_> = positions
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| graph.add_node(format!("Concept {}", i + 1), x, y))
        .collect();
    for &(prerequisite, dependent) in &edges {
        graph.add_requires(ids[prerequisite], ids[dependent])?;
    }

    let mut store = Store::open(&path)?;
    store.save_map(&graph)?;
    println!(
        "Added \"{}\" ({} concepts, {} links) to {}",
        graph.map().name,
        graph.nodes().len(),
        graph.edges().len(),
        path.display()
    );
    Ok(())
}

/// A deterministic random DAG over the first `LINKED` nodes (the rest stay
/// unlinked). Every link points from a lower to a higher index, so there are
/// no cycles; duplicates are skipped.
fn sample_edges() -> Vec<(usize, usize)> {
    let mut seed: u64 = 0x5eed;
    let mut next = move |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) as usize) % n
    };
    let mut edges = Vec::new();
    for i in 3..LINKED {
        for _ in 0..1 + next(2) {
            let j = i - 1 - next(i.min(8));
            if !edges.contains(&(j, i)) {
                edges.push((j, i));
            }
        }
    }
    edges
}
