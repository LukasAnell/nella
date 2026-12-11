//! nella's core logic: no GPUI, so a later phone front end can reuse it.

pub mod card;
pub mod exchange;
pub mod history;
pub mod layout;
pub mod model;
pub mod review;
pub mod schedule;
pub mod settings;
pub mod skill_tree;
pub mod stats;
pub mod store;
pub mod study;

/// Re-exported so front ends can name record IDs without depending on `uuid`.
pub use uuid::Uuid;
