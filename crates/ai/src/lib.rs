//! nella's AI side: the [`Provider`] trait that writes concept references,
//! and a [`FakeProvider`] for tests. No GPUI, and no dependency on
//! `nella-core`.

mod fake;
mod provider;

pub use fake::FakeProvider;
pub use provider::{AiError, Provider, Request, Response};
