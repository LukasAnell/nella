//! Moves saved reviews (and the card answers given to their ⚠ marks) back in
//! time, so due cards, due concepts, at-risk marks and the "Pulled in"
//! section can be seen without waiting days:
//!
//! ```text
//! cargo run -p nella-core --example age_reviews -- <nella.db> <days> [--map NAME] [--concept TITLE] [--apply]
//! ```
//!
//! - `<days>` may be fractional (`0.25` = 6 hours) and must be above 0.
//! - `--map` and `--concept` limit it to the maps with that exact name and
//!   the concepts with that exact title; without them every review in the
//!   database moves.
//! - Without `--apply` it only lists what would move. With `--apply` it first
//!   copies the database to `<nella.db>.bak-<time>`, then moves the times of
//!   each selected review (`started`, `finished`, `created`, `updated`) and
//!   of the card answers that belong to it (`answered`, `created`).
//!
//! Close the app first and restart it afterwards: it reads the reviews when a
//! map is opened. Running it twice moves the reviews twice.
//!
//! Example: to see a due follow-up card, give a concept a ⚠ mark in the app,
//! close the app, then run this with `1.1 --concept "Concept 4" --apply`.

use std::error::Error;
use std::fs;
use std::path::PathBuf;

use nella_core::model::{Millis, now_millis};
use nella_core::review::Rating;
use nella_core::store::Store;
use rusqlite::{Connection, params};

const DAY_MILLIS: f64 = 86_400_000.0;

const USAGE: &str =
    "usage: age_reviews <path to nella.db> <days> [--map NAME] [--concept TITLE] [--apply]";

struct Args {
    db: PathBuf,
    days: f64,
    map: Option<String>,
    concept: Option<String>,
    apply: bool,
}

/// One review picked by the filters.
struct Picked {
    id: Vec<u8>,
    map: String,
    concept: String,
    rating: i64,
    finished: Millis,
    answers: i64,
}

fn parse_args() -> Result<Args, String> {
    let mut positional = Vec::new();
    let mut map = None;
    let mut concept = None;
    let mut apply = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--map" => map = Some(args.next().ok_or("--map needs a name")?),
            "--concept" => concept = Some(args.next().ok_or("--concept needs a title")?),
            "--apply" => apply = true,
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            _ => positional.push(arg),
        }
    }
    let [db, days] = <[String; 2]>::try_from(positional).map_err(|_| USAGE.to_string())?;
    let days: f64 = days
        .parse()
        .map_err(|_| format!("`{days}` is not a number of days"))?;
    if !days.is_finite() || days <= 0.0 {
        return Err("days must be a number above 0".to_string());
    }
    Ok(Args {
        db: PathBuf::from(db),
        days,
        map,
        concept,
        apply,
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = parse_args()?;
    if !args.db.exists() {
        return Err(format!("{} does not exist", args.db.display()).into());
    }
    // Opening through `Store` checks the schema version (and brings an older
    // database up to date); the rest is plain SQL, because reviews are never
    // changed through the `Store` API.
    drop(Store::open(&args.db)?);
    let mut conn = Connection::open(&args.db)?;

    let picked = {
        let mut stmt = conn.prepare(
            "SELECT r.id, m.name, COALESCE(n.title, '(deleted concept)'), r.rating, r.finished,
                    (SELECT COUNT(*) FROM card_answers a WHERE a.review_id = r.id)
             FROM reviews r
             JOIN maps m ON m.id = r.map_id
             LEFT JOIN nodes n ON n.id = r.node_id
             WHERE (?1 IS NULL OR m.name = ?1) AND (?2 IS NULL OR n.title = ?2)
             ORDER BY r.finished",
        )?;
        stmt.query_map(params![args.map, args.concept], |row| {
            Ok(Picked {
                id: row.get(0)?,
                map: row.get(1)?,
                concept: row.get(2)?,
                rating: row.get(3)?,
                finished: row.get(4)?,
                answers: row.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?
    };
    if picked.is_empty() {
        println!("No review matches; nothing to do.");
        return Ok(());
    }

    let delta = (args.days * DAY_MILLIS).round() as Millis;
    let now = now_millis();
    println!(
        "{} {} review(s) back by {} day(s):",
        if args.apply { "Moving" } else { "Would move" },
        picked.len(),
        args.days
    );
    for p in &picked {
        let rating = u8::try_from(p.rating)
            .ok()
            .and_then(Rating::from_number)
            .map_or_else(|| format!("rating {}", p.rating), |r| format!("{r:?}"));
        println!(
            "  [{}] {} ({rating}, {} card answer(s)): {:.2} -> {:.2} days ago",
            p.map,
            p.concept,
            p.answers,
            (now - p.finished) as f64 / DAY_MILLIS,
            (now - p.finished + delta) as f64 / DAY_MILLIS,
        );
    }
    if !args.apply {
        println!("Nothing changed. Add --apply to do it (the database is copied first).");
        return Ok(());
    }

    let backup = PathBuf::from(format!("{}.bak-{now}", args.db.display()));
    fs::copy(&args.db, &backup)?;
    println!("Backup: {}", backup.display());

    let tx = conn.transaction()?;
    for p in &picked {
        tx.execute(
            "UPDATE reviews
             SET started = started - ?1, finished = finished - ?1,
                 created = created - ?1, updated = updated - ?1
             WHERE id = ?2",
            params![delta, p.id],
        )?;
        tx.execute(
            "UPDATE card_answers SET answered = answered - ?1, created = created - ?1
             WHERE review_id = ?2",
            params![delta, p.id],
        )?;
    }
    tx.commit()?;
    println!("Done. Restart the app.");
    Ok(())
}
