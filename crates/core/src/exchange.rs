//! Maps in and out of nella as text: each format turns a [`MapGraph`] into
//! a file's contents and back. Reading and writing files, and naming an
//! imported map, is up to the caller.
//!
//! [`MapGraph`]: crate::model::MapGraph

pub mod json;
