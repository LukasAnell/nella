use std::sync::Mutex;

use crate::provider::{AiError, Provider, Request, Response};

enum Outcome {
    /// Build a response from the request (see [`FakeProvider::new`]).
    Echo,
    Respond(Response),
    Fail(AiError),
}

/// A provider that never touches the network: for tests, and for building
/// the Generate button before Gemini exists. It remembers every request.
pub struct FakeProvider {
    outcome: Outcome,
    requests: Mutex<Vec<Request>>,
}

impl FakeProvider {
    /// Answers every request with a short reference and three key points
    /// that name the concept, so a test can see which request they came from.
    pub fn new() -> Self {
        Self::with(Outcome::Echo)
    }

    /// Always answers with `response`.
    pub fn with_response(response: Response) -> Self {
        Self::with(Outcome::Respond(response))
    }

    /// Always fails with `error`.
    pub fn failing(error: AiError) -> Self {
        Self::with(Outcome::Fail(error))
    }

    /// The requests received so far, oldest first.
    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().expect("requests lock").clone()
    }

    fn with(outcome: Outcome) -> Self {
        Self {
            outcome,
            requests: Mutex::new(Vec::new()),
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
}
