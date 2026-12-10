//! nella's AI side: the [`Provider`] trait that writes concept references
//! and grades answers, the [`GeminiProvider`] that implements it over
//! Google's REST API, and a [`FakeProvider`] for tests. No GPUI, and no dependency on `nella-core`.

mod fake;
mod gemini;
mod provider;

pub use fake::FakeProvider;
pub use gemini::GeminiProvider;
pub use provider::{
    AiError, Grade, GradeRequest, PointGrade, Provider, Request, Response, Verdict,
};
