//! Fits FSRS parameters to the reviews of one map and says whether they
//! predict better than the defaults nella uses. It only reads: the database
//! is opened read-only and nothing is saved or applied.
//!
//! ```text
//! cargo run --release -p nella-core --example fit_parameters -- <nella.db> <map name> [--no-short-term] [--no-cv]
//! ```
//!
//! Use a release build: training on thousands of reviews is slow in a debug
//! build. It prints, for the reviews after a concept's first:
//!
//! 1. the defaults on the later five sixths of the reviews (the part the
//!    cross-validation tests on);
//! 2. the fitted parameters on the later five sixths, tested on data they
//!    were not trained on (time-ordered cross-validation, five folds; skipped
//!    with `--no-cv`) — **this is the line to compare with 1**;
//! 3. the fitted parameters on all reviews, the same data they were trained
//!    on (always better than the truth; only an upper bound);
//! 4. the fitted parameters.
//!
//! Lines 1 and 2 weight recent reviews slightly differently, so treat small
//! differences as noise.
//!
//! Lower is better for both numbers: `log loss` (how good the predicted
//! chance of remembering is) and `rmse bins` (how far the predicted chance
//! is from the real share remembered, in bins). With fewer than 64 items the
//! optimiser hands back the defaults unchanged.
//!
//! `--no-short-term` leaves out the parameters for reviews within a day. A
//! map made only in nella has none of those (the minimum gap is one day);
//! an imported Anki history has many.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;
use std::time::Instant;

use fsrs::{
    ComputeParametersInput, FSRS, FSRSItem, FSRSReview, ModelEvaluation, compute_parameters,
    evaluate_with_time_series_splits,
};
use rusqlite::{Connection, OpenFlags, params};

const DAY_MILLIS: f64 = 86_400_000.0;

/// One review: the concept's ID, when it finished and its rating (1 to 4).
type Row = (Vec<u8>, i64, u32);

const USAGE: &str =
    "usage: fit_parameters <path to nella.db> <map name> [--no-short-term] [--no-cv]";

struct Args {
    db: PathBuf,
    map: String,
    short_term: bool,
    cross_validate: bool,
}

/// The training items of a map, oldest review first, with the card each
/// belongs to (the same position in both lists).
struct Dataset {
    items: Vec<FSRSItem>,
    card_ids: Vec<i64>,
    /// Reviews in total, including each concept's first.
    reviews: usize,
    /// Concepts with at least one review.
    concepts: usize,
}

fn parse_args() -> Result<Args, String> {
    let mut positional = Vec::new();
    let mut short_term = true;
    let mut cross_validate = true;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--no-short-term" => short_term = false,
            "--no-cv" => cross_validate = false,
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            _ => positional.push(arg),
        }
    }
    let [db, map] = <[String; 2]>::try_from(positional).map_err(|_| USAGE.to_string())?;
    Ok(Args {
        db: PathBuf::from(db),
        map,
        short_term,
        cross_validate,
    })
}

/// Every review of the map named `name` as `(concept, finished, rating)`,
/// each concept's reviews oldest first. Empty if there is no such map or it
/// has no reviews.
fn read_reviews(conn: &Connection, name: &str) -> Result<Vec<Row>, Box<dyn Error>> {
    let mut stmt = conn.prepare(
        "SELECT r.node_id, r.finished, r.rating
         FROM reviews r JOIN maps m ON m.id = r.map_id
         WHERE m.name = ?1
         ORDER BY r.node_id, r.finished, r.id",
    )?;
    let rows = stmt
        .query_map(params![name], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// The maps in the database with their number of reviews, for the message
/// when the name matches none.
fn list_maps(conn: &Connection) -> Result<Vec<(String, i64)>, Box<dyn Error>> {
    let mut stmt = conn.prepare(
        "SELECT m.name, (SELECT COUNT(*) FROM reviews r WHERE r.map_id = m.id)
         FROM maps m ORDER BY m.name",
    )?;
    let rows = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// One item per review after a concept's first: the concept's reviews up to
/// that one, each with the days since the one before (0 for the first). Items
/// go in the order the reviews happened, which the optimiser and the
/// time-ordered split expect.
fn build(rows: &[Row]) -> Dataset {
    let mut by_concept: BTreeMap<&[u8], Vec<(i64, u32)>> = BTreeMap::new();
    for (node, finished, rating) in rows {
        by_concept
            .entry(node.as_slice())
            .or_default()
            .push((*finished, *rating));
    }

    // (when the item's last review happened, card, item)
    let mut built: Vec<(i64, i64, FSRSItem)> = Vec::new();
    for (card, reviews) in by_concept.values().enumerate() {
        let mut so_far: Vec<FSRSReview> = Vec::with_capacity(reviews.len());
        let mut previous: Option<i64> = None;
        for &(finished, rating) in reviews {
            let delta_t =
                previous.map_or(0., |p| ((finished - p).max(0) as f64 / DAY_MILLIS) as f32);
            so_far.push(FSRSReview { rating, delta_t });
            previous = Some(finished);
            if so_far.len() >= 2 {
                built.push((
                    finished,
                    card as i64,
                    FSRSItem {
                        reviews: so_far.clone(),
                    },
                ));
            }
        }
    }
    built.sort_by_key(|(finished, card, _)| (*finished, *card));

    let (card_ids, items): (Vec<i64>, Vec<FSRSItem>) = built
        .into_iter()
        .map(|(_, card, item)| (card, item))
        .unzip();
    Dataset {
        items,
        card_ids,
        reviews: rows.len(),
        concepts: by_concept.len(),
    }
}

fn show(label: &str, evaluation: &ModelEvaluation) {
    println!(
        "{label:<46} log loss {:.4}   rmse bins {:.4}",
        evaluation.log_loss, evaluation.rmse_bins
    );
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = parse_args()?;
    if !args.db.exists() {
        return Err(format!("{} does not exist", args.db.display()).into());
    }
    let conn = Connection::open_with_flags(&args.db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;

    let rows = read_reviews(&conn, &args.map)?;
    if rows.is_empty() {
        let mut message = format!("no reviews for a map named `{}`. Maps:\n", args.map);
        for (name, count) in list_maps(&conn)? {
            message.push_str(&format!("  {name} ({count} reviews)\n"));
        }
        return Err(message.into());
    }
    let data = build(&rows);
    println!(
        "{}: {} reviews of {} concepts, {} items (reviews after a concept's first)",
        args.map,
        data.reviews,
        data.concepts,
        data.items.len()
    );
    if data.items.is_empty() {
        return Err("no concept has been reviewed twice, so there is nothing to fit".into());
    }
    if data.items.len() < 64 {
        println!("Fewer than 64 items: the optimiser will return the defaults unchanged.");
    }
    println!(
        "Short-term parameters: {}\n",
        if args.short_term { "on" } else { "off" }
    );

    let defaults = FSRS::default();
    let input = || ComputeParametersInput {
        train_set: data.items.clone(),
        card_ids: Some(data.card_ids.clone()),
        enable_short_term: args.short_term,
        ..Default::default()
    };

    // The cross-validation tests on everything after the first sixth.
    let later = data.items.len() / 6;
    let started = Instant::now();
    let on_later = defaults.evaluate_with_card_ids(
        data.items[later..].to_vec(),
        data.card_ids[later..].to_vec(),
        |_| true,
    )?;
    show("1. defaults, later five sixths", &on_later);

    if args.cross_validate {
        println!("   (cross-validating: five trainings, this takes a while)");
        let held_out = evaluate_with_time_series_splits(input(), |_| true)?;
        show("2. fitted, later five sixths, held out", &held_out);
        println!("   {:.0} s so far", started.elapsed().as_secs_f32());
    }

    println!("   (fitting on all items)");
    let fitted = compute_parameters(input())?;
    let in_sample = FSRS::new(&fitted)?.evaluate_with_card_ids(
        data.items.clone(),
        data.card_ids.clone(),
        |_| true,
    )?;
    let defaults_all =
        defaults.evaluate_with_card_ids(data.items.clone(), data.card_ids.clone(), |_| true)?;
    show("   defaults, all items", &defaults_all);
    show("3. fitted, all items (trained on them)", &in_sample);
    println!("   {:.0} s in total\n", started.elapsed().as_secs_f32());

    println!("4. fitted parameters ({}):", fitted.len());
    let text: Vec<String> = fitted.iter().map(|p| format!("{p:.4}")).collect();
    println!("[{}]", text.join(", "));
    Ok(())
}
