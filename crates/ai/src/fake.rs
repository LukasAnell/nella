use std::sync::Mutex;

use crate::provider::{
    AiError, Grade, GradeRequest, PointGrade, Provider, Request, Response, Verdict,
};

enum Outcome<T> {
    /// Build an answer from the request (see [`FakeProvider::new`]).
    Echo,
    Respond(T),
    Fail(AiError),
}

/// A provider that never touches the network: for tests, and for building
/// the Generate button before Gemini exists. It remembers every request.
pub struct FakeProvider {
    outcome: Outcome<Response>,
    requests: Mutex<Vec<Request>>,
    grade_outcome: Outcome<Grade>,
    grade_requests: Mutex<Vec<GradeRequest>>,
}

impl FakeProvider {
    /// Answers every request with a short reference and three key points
    /// that name the concept, so a test can see which request they came from.
    /// Grades the key points in turn Covered, Partly, Missed, Wrong, Covered,
    /// … (a Wrong one carries a placeholder note), so every mark shows up.
    pub fn new() -> Self {
        Self::with(Outcome::Echo, Outcome::Echo)
    }

    /// Always answers `generate` with `response` (`grade` still echoes).
    pub fn with_response(response: Response) -> Self {
        Self::with(Outcome::Respond(response), Outcome::Echo)
    }

    /// Always answers `grade` with `grade` (`generate` still echoes), even
    /// if it has the wrong number of points, so a caller's check can be
    /// tested.
    pub fn with_grade(grade: Grade) -> Self {
        Self::with(Outcome::Echo, Outcome::Respond(grade))
    }

    /// Always fails, `generate` and `grade` alike, with `error`.
    pub fn failing(error: AiError) -> Self {
        Self::with(Outcome::Fail(error.clone()), Outcome::Fail(error))
    }

    /// The `generate` requests received so far, oldest first.
    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().expect("requests lock").clone()
    }

    /// The `grade` requests received so far, oldest first.
    pub fn grade_requests(&self) -> Vec<GradeRequest> {
        self.grade_requests
            .lock()
            .expect("grade requests lock")
            .clone()
    }

    fn with(outcome: Outcome<Response>, grade_outcome: Outcome<Grade>) -> Self {
        Self {
            outcome,
            requests: Mutex::new(Vec::new()),
            grade_outcome,
            grade_requests: Mutex::new(Vec::new()),
        }
    }
}

impl Default for FakeProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl Provider for FakeProvider {
    fn generate(&self, request: &Request) -> Result<Response, AiError> {
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.clone());
        match &self.outcome {
            Outcome::Echo => Ok(Response {
                reference: format!(
                    "{} (in {}): a placeholder reference.",
                    request.concept, request.map
                ),
                key_points: (1..=3)
                    .map(|n| format!("{}: key point {n}", request.concept))
                    .collect(),
            }),
            Outcome::Respond(response) => Ok(response.clone()),
            Outcome::Fail(error) => Err(error.clone()),
        }
    }

    fn grade(&self, request: &GradeRequest) -> Result<Grade, AiError> {
        self.grade_requests
            .lock()
            .expect("grade requests lock")
            .push(request.clone());
        match &self.grade_outcome {
            Outcome::Echo => Ok(Grade {
                points: (0..request.key_points.len())
                    .map(|n| {
                        let verdict = [
                            Verdict::Covered,
                            Verdict::Partly,
                            Verdict::Missed,
                            Verdict::Wrong,
                        ][n % 4];
                        PointGrade {
                            verdict,
                            note: (verdict == Verdict::Wrong)
                                .then(|| "a placeholder note".to_string()),
                        }
                    })
                    .collect(),
            }),
            Outcome::Respond(grade) => Ok(grade.clone()),
            Outcome::Fail(error) => Err(error.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(concept: &str) -> Request {
        Request {
            concept: concept.to_string(),
            map: "Linear algebra".to_string(),
            prerequisites: vec!["Vector".to_string()],
            sources: Vec::new(),
        }
    }

    #[test]
    fn echo_names_the_concept() {
        let provider = FakeProvider::new();
        let response = provider.generate(&request("Eigenvalue")).unwrap();
        assert!(response.reference.contains("Eigenvalue"));
        assert!(response.reference.contains("Linear algebra"));
        assert_eq!(response.key_points.len(), 3);
        assert!(response.key_points.iter().all(|p| p.contains("Eigenvalue")));
    }

    #[test]
    fn fixed_response_is_returned_every_time() {
        let fixed = Response {
            reference: "r".to_string(),
            key_points: vec!["a".to_string(), "b".to_string()],
        };
        let provider = FakeProvider::with_response(fixed.clone());
        assert_eq!(provider.generate(&request("X")).unwrap(), fixed);
        assert_eq!(provider.generate(&request("Y")).unwrap(), fixed);
    }

    #[test]
    fn failing_returns_the_error() {
        let provider = FakeProvider::failing(AiError::RateLimited);
        assert_eq!(
            provider.generate(&request("X")).unwrap_err(),
            AiError::RateLimited
        );
    }

    #[test]
    fn requests_are_recorded_in_order() {
        let provider = FakeProvider::failing(AiError::MissingKey);
        let _ = provider.generate(&request("First"));
        let _ = provider.generate(&request("Second"));
        let seen: Vec<String> = provider.requests().into_iter().map(|r| r.concept).collect();
        assert_eq!(seen, ["First", "Second"]);
    }

    #[test]
    fn works_as_a_shared_trait_object() {
        let provider: std::sync::Arc<dyn Provider> = std::sync::Arc::new(FakeProvider::new());
        let worker = std::sync::Arc::clone(&provider);
        let handle = std::thread::spawn(move || worker.generate(&request("Threaded")));
        assert!(handle.join().unwrap().is_ok());
    }

    #[test]
    fn errors_have_readable_messages() {
        assert_eq!(AiError::MissingKey.to_string(), "no API key is set");
        assert!(
            AiError::Network("timeout".into())
                .to_string()
                .contains("timeout")
        );
    }

    fn grade_request(points: usize) -> GradeRequest {
        GradeRequest {
            concept: "Eigenvalue".to_string(),
            map: "Linear algebra".to_string(),
            reference: "A scalar a matrix only stretches.".to_string(),
            key_points: (1..=points).map(|n| format!("point {n}")).collect(),
            answer: "It is a number.".to_string(),
        }
    }

    #[test]
    fn echo_grade_has_one_entry_per_key_point_and_cycles_the_verdicts() {
        let provider = FakeProvider::new();
        let grade = provider.grade(&grade_request(5)).unwrap();
        let verdicts: Vec<Verdict> = grade.points.iter().map(|p| p.verdict).collect();
        assert_eq!(
            verdicts,
            [
                Verdict::Covered,
                Verdict::Partly,
                Verdict::Missed,
                Verdict::Wrong,
                Verdict::Covered
            ]
        );
        // Only a Wrong point has a note.
        let noted: Vec<bool> = grade.points.iter().map(|p| p.note.is_some()).collect();
        assert_eq!(noted, [false, false, false, true, false]);
    }

    #[test]
    fn fixed_grade_is_returned_as_given() {
        let fixed = Grade {
            points: vec![PointGrade {
                verdict: Verdict::Covered,
                note: None,
            }],
        };
        let provider = FakeProvider::with_grade(fixed.clone());
        assert_eq!(provider.grade(&grade_request(3)).unwrap(), fixed);
        // generate is unaffected.
        assert!(provider.generate(&request("X")).is_ok());
    }

    #[test]
    fn failing_fails_grading_too_and_grade_requests_are_recorded() {
        let provider = FakeProvider::failing(AiError::RateLimited);
        assert_eq!(
            provider.grade(&grade_request(2)).unwrap_err(),
            AiError::RateLimited
        );
        assert_eq!(provider.grade_requests(), [grade_request(2)]);
        assert!(provider.requests().is_empty());
    }
}
