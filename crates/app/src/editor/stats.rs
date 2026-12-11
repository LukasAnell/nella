//! The "Stats" button in the map header and the dialog it opens: counts,
//! streaks and a forecast of what comes due, for the open map. The numbers
//! come from `nella_core::stats`; this module reads the reviews when the
//! dialog opens (like History does) and lays them out. Nothing is stored or
//! changed.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use nella_core::model::{Millis, now_millis};
use nella_core::skill_tree;
use nella_core::stats::{self, Forecast, Overview};

use super::due::span;
use super::{Editor, report};

/// How many days the forecast bars cover, today included.
const FORECAST_DAYS: usize = 14;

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
fn row(label: &'static str, value: impl Into<SharedString>, muted: Hsla) -> Div {
    h_flex()
        .justify_between()
        .gap_4()
        .child(div().text_color(muted).child(label))
        .child(div().child(value.into()))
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
fn body(overview: &Overview, forecast: &Forecast, now: Millis, muted: Hsla, bar: Hsla) -> Div {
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
        .child(ahead)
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
                        .child(body(&overview, &forecast, now, muted, bar)),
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
    use super::{days, duration, share};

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
}
