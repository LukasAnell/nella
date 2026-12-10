//! Tries the Gemini provider once, by hand, against the real service.
//!
//! The key and model come from the environment (the model name never lives
//! in code); the key is never printed.
//!
//! ```text
//! read -rs GEMINI_API_KEY && export GEMINI_API_KEY
//! export NELLA_GEMINI_MODEL=<a model name from Google's model list>
//! cargo run -p nella-ai --example gemini_try -- "Eigenvalue" "Linear algebra" "Vector" "Matrix"
//! ```
//!
//! Arguments: concept, map name, then any number of prerequisite titles.

use nella_ai::{GeminiProvider, Provider, Request};

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(concept), Some(map)) = (args.next(), args.next()) else {
        eprintln!("usage: gemini_try <concept> <map name> [prerequisite…]");
        std::process::exit(2);
    };
    let Ok(model) = std::env::var("NELLA_GEMINI_MODEL") else {
        eprintln!("set NELLA_GEMINI_MODEL to a Gemini model name");
        std::process::exit(2);
    };
    let provider = GeminiProvider::new(std::env::var("GEMINI_API_KEY").ok(), model);

    let request = Request {
        concept,
        map,
        prerequisites: args.collect(),
        sources: Vec::new(),
    };
    match provider.generate(&request) {
        Ok(response) => {
            println!("{}\n", response.reference);
            for (n, point) in response.key_points.iter().enumerate() {
                println!("{}. {point}", n + 1);
            }
        }
        Err(error) => {
            eprintln!("failed: {error}");
            std::process::exit(1);
        }
    }
}
