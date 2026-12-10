use std::fmt;

/// What the AI is asked to write a reference for.
///
/// Plain text only (no IDs, no `nella-core` types): the provider needs
/// names, and this crate stays independent of the data model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The concept's title, e.g. "Eigenvalue".
    pub concept: String,
    /// The map's name: the subject, so "Kernel" is read in the right field.
    pub map: String,
    /// Titles of the concept's direct prerequisites.
    pub prerequisites: Vec<String>,
    /// Text the user attached for this topic (notes, lecture extracts; R5).
    /// Empty means "use general knowledge only".
    pub sources: Vec<String>,
}

/// A generated reference. No IDs: `nella-core` assigns them when the key
/// points are stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// A short explanation of the concept.
    pub reference: String,
    /// The reference broken into checklist items, in order.
    pub key_points: Vec<String>,
}

/// What the AI is asked to grade: one typed answer against a saved
/// reference. Plain text again: no IDs, no `nella-core` types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GradeRequest {
    /// The concept's title.
    pub concept: String,
    /// The map's name (the subject).
    pub map: String,
    /// The concept's reference explanation (what the key points came from).
    pub reference: String,
    /// The checklist, in the order the answer's grade must follow.
    pub key_points: Vec<String>,
    /// What the learner wrote from memory.
    pub answer: String,
}

/// How one key point fared in the learner's answer. The same four marks as
/// a self-grade; `nella-app` maps them onto `nella-core`'s `Mark`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The answer covers the point.
    Covered,
    /// The answer touches it, but only partly or vaguely.
    Partly,
    /// The answer does not mention it.
    Missed,
    /// The answer says something that contradicts it (a misconception).
    Wrong,
}

/// The verdict on one key point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointGrade {
    pub verdict: Verdict,
    /// For [`Verdict::Wrong`]: a short note on what the answer got wrong.
    /// `None` for every other verdict.
    pub note: Option<String>,
}

/// The AI's grade of one answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grade {
    /// One entry per key point of the request, in the same order.
    pub points: Vec<PointGrade>,
}

/// Why a request failed. The variants are what the UI needs to tell apart
/// ("set your API key" vs "try again later").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiError {
    /// No API key is configured.
    MissingKey,
    /// The service rejected the API key.
    InvalidKey,
    /// Too many requests or quota used up; trying again later may work.
    RateLimited,
    /// The service could not be reached.
    Network(String),
    /// The service answered, but not with a usable reference.
    BadResponse(String),
    /// The service declined to answer (for example a safety filter).
    Refused(String),
}

impl fmt::Display for AiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingKey => write!(f, "no API key is set"),
            Self::InvalidKey => write!(f, "the API key was rejected"),
            Self::RateLimited => write!(f, "too many requests; try again later"),
            Self::Network(msg) => write!(f, "could not reach the AI service: {msg}"),
            Self::BadResponse(msg) => write!(f, "unusable answer from the AI service: {msg}"),
            Self::Refused(msg) => write!(f, "the AI service declined to answer: {msg}"),
        }
    }
}

impl std::error::Error for AiError {}

/// An AI service that writes concept references and grades answers.
///
/// Blocking on purpose: this crate needs no async runtime, and the app runs
/// the call on a background task so the window stays responsive. `Send +
/// Sync` lets the app share one provider (`Arc<dyn Provider>`) with that
/// task.
pub trait Provider: Send + Sync {
    fn generate(&self, request: &Request) -> Result<Response, AiError>;

    /// Grades `request.answer` against the key points. On success the grade
    /// has exactly one entry per key point, in order; an implementation
    /// that gets any other count back from the service must fail with
    /// [`AiError::BadResponse`].
    fn grade(&self, request: &GradeRequest) -> Result<Grade, AiError>;
}
