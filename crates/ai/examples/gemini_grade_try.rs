//! Tries Gemini's grading once, by hand, against the real service.
//!
//! The key and model come from the environment (the model name never lives
//! in code); the key is never printed. The answer is graded against a fixed
//! reference about eigenvalues, so you can try a good, a vague and a wrong
//! answer and see whether the verdicts make sense.
//!
//! ```text
//! read -rs GEMINI_API_KEY && export GEMINI_API_KEY
//! export NELLA_GEMINI_MODEL=<a model name from Google's model list>
//! cargo run -p nella-ai --example gemini_grade_try -- "It is a number that a matrix only stretches a vector by."
//! ```
//!
//! The one argument is the answer to grade.

use nella_ai::{GeminiProvider, GradeRequest, Provider, Verdict};

fn main() {
    let Some(answer) = std::env::args().nth(1) else {
        eprintln!("usage: gemini_grade_try <answer>");
        std::process::exit(2);
    };
    let Ok(model) = std::env::var("NELLA_GEMINI_MODEL") else {
        eprintln!("set NELLA_GEMINI_MODEL to a Gemini model name");
        std::process::exit(2);
    };
    let provider = GeminiProvider::new(std::env::var("GEMINI_API_KEY").ok(), model);

    let key_points = vec![
        "An eigenvector v of a matrix A is a non-zero vector that A only scales: Av = λv."
            .to_string(),
        "The scalar λ is the eigenvalue belonging to v.".to_string(),
        "Eigenvalues are the roots of det(A − λI) = 0.".to_string(),
        "The sum of the eigenvalues equals the trace of A.".to_string(),
    ];
    let request = GradeRequest {
        concept: "Eigenvalue".to_string(),
        map: "Linear algebra".to_string(),
        reference: "An eigenvalue of a square matrix A is a scalar λ for which some non-zero \
                    vector v satisfies Av = λv: A stretches v by λ without turning it."
            .to_string(),
        key_points: key_points.clone(),
        answer,
    };
    match provider.grade(&request) {
        Ok(grade) => {
            for (n, (point, graded)) in key_points.iter().zip(&grade.points).enumerate() {
                let mark = match graded.verdict {
                    Verdict::Covered => "✓",
                    Verdict::Partly => "~",
                    Verdict::Missed => "✗",
                    Verdict::Wrong => "⚠",
                };
                println!("{} {mark} {point}", n + 1);
                if let Some(note) = &graded.note {
                    println!("    note: {note}");
                }
            }
        }
        Err(error) => {
            eprintln!("failed: {error}");
            std::process::exit(1);
        }
    }
}
