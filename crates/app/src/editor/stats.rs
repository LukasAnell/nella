//! The "Stats" button in the map header and the dialog it opens: counts,
//! streaks and a forecast of what comes due, for the open map. The numbers
//! come from `nella_core::stats`; this module reads the reviews when the
//! dialog opens (like History does) and lays them out. Nothing is stored or
//! changed.

use std::collections::HashMap;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use nella_core::Uuid;
use nella_core::model::{MapGraph, Millis, now_millis};
use nella_core::skill_tree::{self, Standing};
use nella_core::stats::{
    self, Blocker, Calendar, Confusion, Dependents, Forecast, Overrides, Overview, RetentionBucket,
    WeakPoint,
};

use super::due::span;
use super::{Editor, report};

/// How many days the forecast bars cover, today included.
const FORECAST_DAYS: usize = 14;

/// How many weeks the heatmap covers, this week included.
const HEATMAP_WEEKS: usize = 30;

/// The side of one heatmap square, in pixels.
const CELL: f32 = 12.;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// How many weak key points and confusion pairs are listed.
const LIST_LIMIT: usize = 10;

/// A key point needs this many marks before it can be called weak: one bad
/// day is not a pattern.
const MIN_ATTEMPTS: u32 = 2;

/// The key-point lists, as text ready to show: a line and a muted line under
/// it for each entry.
struct KeyPoints {
    weak: Vec<(String, String)>,
    confused: Vec<(String, String)>,
    overrides: Overrides,
}

/// The title of concept `id`, or a stand-in if it has been deleted.
fn title_of(graph: &MapGraph, id: Uuid) -> String {
    graph
        .node(id)
        .map_or_else(|| "(deleted concept)".to_string(), |n| n.title.clone())
}

/// A weak key point: its wording, then where it is and how it was marked.
fn weak_line(point: &WeakPoint, title: &str) -> (String, String) {
    (
        point.text.clone(),
        format!(
            "{title} · marked {} times: ✓ {}, ~ {}, ✗ {}, ⚠ {}",
            point.attempts, point.covered, point.partial, point.missed, point.wrong
        ),
    )
}

/// A confusion pair: who was mixed up with whom, then how often and when.
fn confusion_line(pair: &Confusion, title: &str, other: &str, now: Millis) -> (String, String) {
    (
        format!("{title} mixed up with {other}"),
        format!(
            "{} {} · last {} ago",
            pair.count,
            if pair.count == 1 { "time" } else { "times" },
            span((now - pair.last).max(0))
        ),
    )
}

/// The lists for the open map's reviews.
fn key_points(graph: &MapGraph, reviews: &[nella_core::review::Review], now: Millis) -> KeyPoints {
    let weak = stats::weak_points(graph, reviews, MIN_ATTEMPTS)
        .iter()
        .take(LIST_LIMIT)
        .map(|p| weak_line(p, &title_of(graph, p.node_id)))
        .collect();
    let confused = stats::confusions(reviews)
        .iter()
        .take(LIST_LIMIT)
        .map(|c| {
            confusion_line(
                c,
                &title_of(graph, c.node_id),
                &title_of(graph, c.other_id),
                now,
            )
        })
        .collect();
    KeyPoints {
        weak,
        confused,
        overrides: stats::rating_overrides(reviews),
    }
}

/// One entry of a list: a line, and a muted line under it.
fn entry(lines: &(String, String), muted: Hsla) -> Div {
    v_flex()
        .child(div().child(lines.0.clone()))
        .child(div().text_sm().text_color(muted).child(lines.1.clone()))
}

/// The key-point part of the dialog.
fn key_points_section(kp: &KeyPoints, muted: Hsla) -> Div {
    let note = |text: &'static str| div().text_sm().text_color(muted).child(text);
    let o = kp.overrides;
    let total = o.total() as usize;

    let weak = v_flex()
        .gap_2()
        .child(heading("Weakest key points"))
        .children(kp.weak.iter().map(|l| entry(l, muted)))
        .child(note(if kp.weak.is_empty() {
            "Nothing yet: a key point is listed once it has been marked at least twice \
             in reviews made in nella, and not always ✓."
        } else {
            "Reviews imported from Anki are left out: their marks are made up from the rating."
        }));

    let confused = v_flex()
        .gap_2()
        .child(heading("Mixed up most often"))
        .children(kp.confused.iter().map(|l| entry(l, muted)))
        .child(note(if kp.confused.is_empty() {
            "Nothing yet: pairs come from ⚠ marks where you named the other concept."
        } else {
            "From ⚠ marks where you named the other concept."
        }));

    let ratings = v_flex()
        .gap_1()
        .child(heading("Your rating against the marks"))
        .child(row("Reviews counted", total.to_string(), muted))
        .child(row(
            "Same as suggested",
            format!("{} ({})", o.agreed, share(o.agreed as usize, total)),
            muted,
        ))
        .child(row(
            "Easier than suggested",
            format!("{} ({})", o.easier, share(o.easier as usize, total)),
            muted,
        ))
        .child(row(
            "Harder than suggested",
            format!("{} ({})", o.harder, share(o.harder as usize, total)),
            muted,
        ))
        .child(note(
            "The suggestion is Again for any ✗ or ⚠, else Hard for any ~, else Good; \
             Easy is never suggested. Give-ups and imported reviews are left out.",
        ));

    v_flex().gap_4().child(weak).child(confused).child(ratings)
}

/// The graph lists, as text ready to show.
struct GraphLines {
    /// The concepts most others rest on: a line and a muted line each.
    needed: Vec<(String, String)>,
    /// The prerequisites that hold the most concepts back.
    blocking: Vec<(String, String)>,
    /// The titles of the longest chain, the one to learn first at the front.
    chain: Vec<String>,
}

/// "1 concept" or "3 concepts".
fn concepts(count: u32) -> String {
    if count == 1 {
        "1 concept".to_string()
    } else {
        format!("{count} concepts")
    }
}

/// A concept others rest on: its title, then how many need it.
fn needed_line(found: &Dependents, title: &str) -> (String, String) {
    (
        title.to_string(),
        format!(
            "Needed by {} · {} directly",
            concepts(found.all),
            found.direct
        ),
    )
}

/// A prerequisite that holds others back: its title, then how many it locks
/// and puts at risk (a count of 0 is left out).
fn blocker_line(blocker: &Blocker, title: &str) -> (String, String) {
    let parts: Vec<String> = [(blocker.locked, "locked"), (blocker.at_risk, "at risk")]
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} {what}"))
        .collect();
    (
        title.to_string(),
        format!("Holds back: {}", parts.join(" · ")),
    )
}

/// The lists for the open map's links and standings.
fn graph_lines(graph: &MapGraph, standings: &HashMap<Uuid, Standing>) -> GraphLines {
    let needed = stats::dependents(graph)
        .iter()
        .take(LIST_LIMIT)
        .map(|d| needed_line(d, &title_of(graph, d.node_id)))
        .collect();
    let blocking = stats::blockers(graph, standings)
        .iter()
        .take(LIST_LIMIT)
        .map(|b| blocker_line(b, &title_of(graph, b.node_id)))
        .collect();
    let chain = stats::longest_chain(graph)
        .iter()
        .map(|&id| title_of(graph, id))
        .collect();
    GraphLines {
        needed,
        blocking,
        chain,
    }
}

/// The links part of the dialog.
fn graph_section(lines: &GraphLines, muted: Hsla) -> Div {
    let note = |text: SharedString| div().text_sm().text_color(muted).child(text);

    let needed = v_flex()
        .gap_2()
        .child(heading("Most needed concepts"))
        .children(lines.needed.iter().map(|l| entry(l, muted)))
        .child(note(
            if lines.needed.is_empty() {
                "Nothing yet: no concept needs another."
            } else {
                "Counts every concept further down the links, reviewed or not."
            }
            .into(),
        ));

    let blocking = v_flex()
        .gap_2()
        .child(heading("Holding back the most"))
        .children(lines.blocking.iter().map(|l| entry(l, muted)))
        .child(note(
            if lines.blocking.is_empty() {
                "Nothing: every prerequisite is passed, or none is needed yet."
            } else {
                "Direct prerequisites that are not passed. A concept further down is counted \
                 for the prerequisite next to it."
            }
            .into(),
        ));

    let chain = v_flex()
        .gap_2()
        .child(heading("Longest chain"))
        .children((!lines.chain.is_empty()).then(|| div().child(lines.chain.join(" → "))))
        .child(note(if lines.chain.is_empty() {
            "Nothing yet: no concept needs another.".into()
        } else {
            format!(
                "{}, each needing the one before. Learn them in this order.",
                concepts(lines.chain.len() as u32)
            )
            .into()
        }));

    v_flex().gap_4().child(needed).child(blocking).child(chain)
}

/// A gap between two reviews as "Under a day", "1 day", "2 to 3 days" or
/// "91 days or more".
fn gap_label(bucket: &RetentionBucket) -> String {
    match (bucket.from_days, bucket.to_days) {
        (0, Some(0)) => "Under a day".to_string(),
        (from, Some(to)) if from == to => days(from),
        (from, Some(to)) => format!("{from} to {to} days"),
        (from, None) => format!("{from} days or more"),
    }
}

/// The share passed and the counts behind it: "87% (13 of 15)".
fn retention_value(passed: u32, reviews: u32) -> String {
    format!(
        "{} ({passed} of {reviews})",
        share(passed as usize, reviews as usize)
    )
}

/// The true-retention part of the dialog: how often a concept was still
/// remembered, by the time since its previous review, next to the retention
/// the settings ask for.
fn retention_section(buckets: &[RetentionBucket], desired: f32, muted: Hsla) -> Div {
    let reviews: u32 = buckets.iter().map(|b| b.reviews).sum();
    let passed: u32 = buckets.iter().map(|b| b.passed).sum();
    let note = if buckets.is_empty() {
        "Nothing yet: no concept has been reviewed twice.".to_string()
    } else {
        format!(
            "Reviews not rated Again, by the days since the concept's previous review. \
             Settings ask for {:.0}%; that only fits a review made when it was due, not one \
             made early or late.",
            desired * 100.
        )
    };
    v_flex()
        .gap_1()
        .child(heading("True retention"))
        .children(
            buckets
                .iter()
                .map(|b| row(gap_label(b), retention_value(b.passed, b.reviews), muted)),
        )
        .children(
            (!buckets.is_empty()).then(|| row("All gaps", retention_value(passed, reviews), muted)),
        )
        .child(div().text_sm().text_color(muted).child(note))
}

/// Minutes east of UTC on this computer right now. Today's offset is used
/// for every day, so a review from before a daylight-saving change can land
/// up to an hour off (only visible near midnight).
fn utc_offset_minutes() -> i32 {
    jiff::ZonedDateTime::now().offset().seconds() / 60
}

/// A length of time as "under a minute", "12 min" or "3 h 5 min".
fn duration(millis: Millis) -> String {
    let minutes = millis / 60_000;
    match minutes {
        0 => "under a minute".to_string(),
        1..=59 => format!("{minutes} min"),
        _ => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

/// "1 day" or "5 days".
fn days(count: u32) -> String {
    if count == 1 {
        "1 day".to_string()
    } else {
        format!("{count} days")
    }
}

/// `part` of `whole` as a whole percent; "0%" if there is no whole.
fn share(part: usize, whole: usize) -> String {
    if whole == 0 {
        "0%".to_string()
    } else {
        format!("{:.0}%", part as f64 * 100. / whole as f64)
    }
}

fn heading(text: &'static str) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text)
}

/// A label on the left and its value on the right.
fn row(label: impl Into<SharedString>, value: impl Into<SharedString>, muted: Hsla) -> Div {
    h_flex()
        .justify_between()
        .gap_4()
        .child(div().text_color(muted).child(label.into()))
        .child(div().child(value.into()))
}

/// How dark a heatmap square is, from 0 (no reviews) to 4 (the busiest
/// days): the count as a share of the busiest day, in quarters, rounded up.
fn level(count: u32, most: u32) -> u8 {
    if count == 0 || most == 0 {
        0
    } else {
        (4 * count).div_ceil(most).clamp(1, 4) as u8
    }
}

/// "2026-12-11" for a day number.
fn date_text(day: i64) -> String {
    let (year, month, date) = stats::civil_date(day);
    format!("{year:04}-{month:02}-{date:02}")
}

/// What a heatmap square says when the pointer rests on it: the date and how
/// many reviews were made that day.
fn day_tip(day: i64, count: u32) -> String {
    let reviews = match count {
        0 => "no reviews".to_string(),
        1 => "1 review".to_string(),
        _ => format!("{count} reviews"),
    };
    format!("{}: {reviews}", date_text(day))
}

/// The month name to put over each week's column, where a month begins. The
/// first column is only named if the next one is in the same month, so two
/// names never sit side by side.
fn month_labels(calendar: &Calendar) -> Vec<Option<&'static str>> {
    let months: Vec<u32> = (0..calendar.weeks.len())
        .map(|week| stats::civil_date(calendar.day_at(week, 0)).1)
        .collect();
    (0..months.len())
        .map(|week| {
            let begins = if week == 0 {
                months.get(1).is_none_or(|&next| next == months[0])
            } else {
                months[week] != months[week - 1]
            };
            begins.then(|| MONTHS[months[week] as usize - 1])
        })
        .collect()
}

/// A square of the heatmap at `level` (0 to 4).
fn swatch(level: u8, muted: Hsla, accent: Hsla) -> Div {
    let color = if level == 0 {
        muted.opacity(0.15)
    } else {
        accent.opacity(0.2 + 0.8 * f32::from(level - 1) / 3.)
    };
    div().w(px(CELL)).h(px(CELL)).rounded_sm().bg(color)
}

/// Reviews per day as squares, a column per week (Monday on top), with
/// month names above and a few weekday names on the left.
fn heatmap(calendar: &Calendar, muted: Hsla, accent: Hsla) -> Div {
    let most = calendar.busiest().map_or(0, |(_, count)| count);
    let columns = calendar.weeks.iter().enumerate().map(|(week, cells)| {
        v_flex()
            .gap_0p5()
            .children(cells.iter().enumerate().map(|(row, cell)| match cell {
                Some(count) => {
                    let tip: SharedString = day_tip(calendar.day_at(week, row), *count).into();
                    swatch(level(*count, most), muted, accent)
                        .id(("day", week * 7 + row))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .into_any_element()
                }
                // A day after today: nothing to say.
                None => div().w(px(CELL)).h(px(CELL)).into_any_element(),
            }))
    });
    let months = month_labels(calendar).into_iter().map(|label| {
        div()
            .w(px(CELL))
            .h(px(14.))
            .text_size(px(10.))
            .text_color(muted)
            .whitespace_nowrap()
            .children(label)
    });
    let weekdays = ["Mon", "", "Wed", "", "Fri", "", ""].map(|name| {
        div()
            .w(px(26.))
            .h(px(CELL))
            .text_size(px(9.))
            .text_color(muted)
            .whitespace_nowrap()
            .child(name)
    });
    let legend = h_flex()
        .gap_1()
        .items_center()
        .child(div().text_xs().text_color(muted).child("Less"))
        .children((0..=4).map(|level| swatch(level, muted, accent)))
        .child(div().text_xs().text_color(muted).child("More"));
    let caption = match calendar.busiest() {
        Some((day, count)) => format!("Busiest day shown: {} ({count} reviews)", date_text(day)),
        None => "No reviews in these weeks.".to_string(),
    };

    v_flex()
        .gap_2()
        .child(heading("Reviews per day"))
        .child(
            h_flex()
                .gap_1()
                .items_start()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(div().h(px(14.)))
                        .children(weekdays),
                )
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(h_flex().gap_0p5().children(months))
                        .child(h_flex().gap_0p5().children(columns)),
                ),
        )
        .child(legend)
        .child(div().text_sm().text_color(muted).child(caption))
}

/// One column of bars: how many concepts come due on each of the next days.
fn forecast_bars(forecast: &Forecast, muted: Hsla, bar: Hsla) -> Div {
    let most = forecast.per_day.iter().copied().max().unwrap_or(0).max(1);
    let columns = forecast.per_day.iter().enumerate().map(|(i, &count)| {
        let height = if count == 0 {
            1.
        } else {
            4. + 52. * count as f32 / most as f32
        };
        let label = if i == 0 {
            "today".to_string()
        } else {
            format!("+{i}")
        };
        v_flex()
            .w(px(30.))
            .h(px(96.))
            .items_center()
            .justify_end()
            .gap_1()
            .child(div().text_xs().text_color(muted).child(count.to_string()))
            .child(div().w(px(16.)).h(px(height)).rounded_sm().bg(bar))
            .child(div().text_xs().text_color(muted).child(label))
    });
    h_flex().gap_1().children(columns)
}

/// Everything in the dialog, top to bottom.
fn body(
    overview: &Overview,
    forecast: &Forecast,
    calendar: &Calendar,
    kp: &KeyPoints,
    now: Millis,
    muted: Hsla,
    bar: Hsla,
) -> Div {
    let o = overview;
    let concepts = v_flex()
        .gap_1()
        .child(heading("Concepts"))
        .child(row("Can be reviewed", o.concepts.to_string(), muted))
        .child(row("New (never reviewed)", o.new.to_string(), muted))
        .child(row("Due now", o.due.to_string(), muted))
        .child(row("Waiting", o.waiting.to_string(), muted))
        .child(row("Locked", o.locked.to_string(), muted))
        .child(row("At risk", o.at_risk.to_string(), muted));

    let [again, hard, good, easy] = o.ratings;
    let ratings = format!("Again {again} · Hard {hard} · Good {good} · Easy {easy}");
    let reviews = v_flex()
        .gap_1()
        .child(heading("Reviews"))
        .child(row("Total", o.reviews.to_string(), muted))
        .child(row(
            "Imported, or nothing typed",
            format!("{} ({})", o.replayed, share(o.replayed, o.reviews)),
            muted,
        ))
        .child(row("Gave up", o.gave_up.to_string(), muted))
        .child(row("Ratings", ratings, muted))
        .child(row("Time spent", duration(o.time_spent), muted))
        .children(
            o.first_review
                .map(|t| row("First review", format!("{} ago", span(now - t)), muted)),
        )
        .children(
            o.last_review
                .map(|t| row("Latest review", format!("{} ago", span(now - t)), muted)),
        );

    let habit = v_flex()
        .gap_1()
        .child(heading("Habit"))
        .child(row("Days with a review", o.active_days.to_string(), muted))
        .child(row("Streak", days(o.streak), muted))
        .child(row("Longest streak", days(o.longest_streak), muted));

    let ahead =
        v_flex()
            .gap_2()
            .child(heading("Coming due"))
            .child(row("Already due", forecast.due_now.to_string(), muted))
            .child(forecast_bars(forecast, muted, bar))
            .child(div().text_sm().text_color(muted).child(
                "Concepts due each day, from today. Never-reviewed concepts are not counted.",
            ));

    v_flex()
        .gap_4()
        .child(concepts)
        .child(reviews)
        .child(habit)
        .child(heatmap(calendar, muted, bar))
        .child(ahead)
        .child(key_points_section(kp, muted))
}

impl Editor {
    /// The map header's "Stats" button.
    pub(super) fn stats_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("stats")
            .ghost()
            .label("Stats")
            .tooltip("Counts, streaks and a forecast for this map")
            .on_click(cx.listener(|this, _, window, cx| this.stats_dialog(window, cx)))
    }

    /// Opens the dialog. Everything is worked out when it opens, from the
    /// reviews in the database; the numbers do not change while it is open.
    fn stats_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let reviews = match self.store.reviews_for_map(open.graph.map().id) {
            Ok(reviews) => reviews,
            Err(e) => {
                report(window, cx, format!("Couldn't load the reviews: {e}"));
                return;
            }
        };
        let schedules = match self.scheduler.for_map(&open.graph, &reviews) {
            Ok(schedules) => schedules,
            Err(e) => {
                report(
                    window,
                    cx,
                    format!("Couldn't work out the review schedule: {e}"),
                );
                return;
            }
        };
        let standings = skill_tree::standings(&open.graph, &reviews);
        let now = now_millis();
        let offset = utc_offset_minutes();
        let overview = stats::overview(&schedules, &standings, &reviews, now, offset);
        let forecast = stats::forecast(&schedules, now, FORECAST_DAYS, offset);
        let calendar = stats::calendar(
            &stats::daily_counts(&reviews, offset),
            stats::day_of(now, offset),
            HEATMAP_WEEKS,
        );
        let kp = key_points(&open.graph, &reviews, now);
        let retention = stats::true_retention(&reviews);
        let desired = self.settings.desired_retention();
        let links = graph_lines(&open.graph, &standings);
        let name = open.graph.map().name.clone();

        window.open_dialog(cx, move |dialog, _, cx| {
            let theme = cx.theme();
            let (muted, bar) = (theme.muted_foreground, theme.primary);
            dialog
                .title(SharedString::from(format!("Stats: {name}")))
                .w(px(560.))
                .child(
                    div()
                        .id("stats-body")
                        .max_h(px(520.))
                        .overflow_y_scroll()
                        .child(
                            v_flex()
                                .gap_4()
                                .child(body(&overview, &forecast, &calendar, &kp, now, muted, bar))
                                .child(retention_section(&retention, desired, muted))
                                .child(graph_section(&links, muted)),
                        ),
                )
                .footer(
                    DialogFooter::new().child(
                        Button::new("close-stats")
                            .label("Close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
        });
    }
}

#[cfg(test)]
mod tests {
    use nella_core::Uuid;
    use nella_core::stats::{
        Blocker, Calendar, Confusion, Dependents, RetentionBucket, WeakPoint, calendar,
    };

    use super::{
        blocker_line, concepts, confusion_line, date_text, day_tip, days, duration, gap_label,
        level, month_labels, needed_line, retention_value, share, weak_line,
    };

    #[test]
    fn a_square_is_darker_the_closer_the_day_is_to_the_busiest() {
        assert_eq!(level(0, 100), 0);
        // Nothing to compare with: no day has a review.
        assert_eq!(level(3, 0), 0);
        assert_eq!(level(1, 100), 1);
        assert_eq!(level(25, 100), 1);
        assert_eq!(level(26, 100), 2);
        assert_eq!(level(50, 100), 2);
        assert_eq!(level(51, 100), 3);
        assert_eq!(level(100, 100), 4);
    }

    #[test]
    fn a_day_number_reads_as_a_date() {
        assert_eq!(date_text(0), "1970-01-01");
        assert_eq!(date_text(20_798), "2026-12-11");
    }

    #[test]
    fn a_square_says_the_date_and_how_many_reviews() {
        assert_eq!(day_tip(20_798, 0), "2026-12-11: no reviews");
        assert_eq!(day_tip(20_798, 1), "2026-12-11: 1 review");
        assert_eq!(day_tip(20_798, 12), "2026-12-11: 12 reviews");
    }

    #[test]
    fn a_month_is_named_over_the_week_it_begins_in() {
        // Weeks starting on Mondays 2 Nov to 7 Dec 2026.
        let six = calendar(&[], 20_798, 6);
        assert_eq!(
            month_labels(&six),
            [Some("Nov"), None, None, None, None, Some("Dec")]
        );

        // October's last Monday, then 2 Nov: the first column is not named,
        // so "Oct" and "Nov" do not sit side by side.
        let two = Calendar {
            first_day: 20_752,
            weeks: vec![[None; 7]; 2],
        };
        assert_eq!(month_labels(&two), [None, Some("Nov")]);
    }

    #[test]
    fn a_weak_point_line_names_the_concept_and_the_marks() {
        let point = WeakPoint {
            node_id: Uuid::nil(),
            key_point_id: Uuid::nil(),
            text: "Direction".to_string(),
            attempts: 4,
            covered: 1,
            partial: 1,
            missed: 1,
            wrong: 1,
            last: 0,
        };
        assert_eq!(
            weak_line(&point, "Vectors"),
            (
                "Direction".to_string(),
                "Vectors · marked 4 times: ✓ 1, ~ 1, ✗ 1, ⚠ 1".to_string()
            )
        );
    }

    #[test]
    fn a_confusion_line_says_how_often_and_how_long_ago() {
        let pair = |count| Confusion {
            node_id: Uuid::nil(),
            other_id: Uuid::nil(),
            count,
            last: 0,
        };
        let now = 3 * 60 * 60_000;
        assert_eq!(
            confusion_line(&pair(1), "Mean", "Median", now),
            (
                "Mean mixed up with Median".to_string(),
                "1 time · last 3 h ago".to_string()
            )
        );
        assert_eq!(
            confusion_line(&pair(2), "A", "B", now).1,
            "2 times · last 3 h ago"
        );
    }

    #[test]
    fn a_needed_line_says_how_many_rest_on_the_concept() {
        let found = |direct, all| Dependents {
            node_id: Uuid::nil(),
            direct,
            all,
        };
        assert_eq!(
            needed_line(&found(2, 5), "Vectors"),
            (
                "Vectors".to_string(),
                "Needed by 5 concepts · 2 directly".to_string()
            )
        );
        assert_eq!(
            needed_line(&found(1, 1), "A").1,
            "Needed by 1 concept · 1 directly"
        );
    }

    #[test]
    fn a_blocker_line_leaves_out_a_count_of_zero() {
        let blocker = |locked, at_risk| Blocker {
            node_id: Uuid::nil(),
            locked,
            at_risk,
        };
        assert_eq!(
            blocker_line(&blocker(2, 1), "Vectors"),
            (
                "Vectors".to_string(),
                "Holds back: 2 locked · 1 at risk".to_string()
            )
        );
        assert_eq!(blocker_line(&blocker(3, 0), "A").1, "Holds back: 3 locked");
        assert_eq!(blocker_line(&blocker(0, 4), "A").1, "Holds back: 4 at risk");
    }

    #[test]
    fn concepts_are_pluralised() {
        assert_eq!(concepts(0), "0 concepts");
        assert_eq!(concepts(1), "1 concept");
        assert_eq!(concepts(7), "7 concepts");
    }

    #[test]
    fn a_duration_reads_as_minutes_then_hours() {
        assert_eq!(duration(0), "under a minute");
        assert_eq!(duration(59_999), "under a minute");
        assert_eq!(duration(60_000), "1 min");
        assert_eq!(duration(59 * 60_000), "59 min");
        assert_eq!(duration(60 * 60_000), "1 h 0 min");
        assert_eq!(duration((3 * 60 + 5) * 60_000), "3 h 5 min");
    }

    #[test]
    fn days_are_pluralised() {
        assert_eq!(days(0), "0 days");
        assert_eq!(days(1), "1 day");
        assert_eq!(days(12), "12 days");
    }

    #[test]
    fn a_share_is_a_whole_percent() {
        assert_eq!(share(0, 0), "0%");
        assert_eq!(share(1, 3), "33%");
        assert_eq!(share(5, 5), "100%");
    }

    #[test]
    fn a_gap_reads_as_a_range_of_days() {
        let gap = |from_days, to_days| RetentionBucket {
            from_days,
            to_days,
            reviews: 1,
            passed: 1,
        };
        assert_eq!(gap_label(&gap(0, Some(0))), "Under a day");
        assert_eq!(gap_label(&gap(1, Some(1))), "1 day");
        assert_eq!(gap_label(&gap(2, Some(3))), "2 to 3 days");
        assert_eq!(gap_label(&gap(91, None)), "91 days or more");
    }

    #[test]
    fn a_retention_value_gives_the_percent_and_the_counts() {
        assert_eq!(retention_value(13, 15), "87% (13 of 15)");
        assert_eq!(retention_value(0, 0), "0% (0 of 0)");
    }
}
