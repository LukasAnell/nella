//! The performance overlay: the numbers and the text it shows. The drawing is
//! `graph_view::Scene::paint`; the setting is `Settings::performance_overlay`.
//! Nothing here runs while the overlay is off.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use nella_core::store::Store;

/// How long the averages run before they are shown and start over.
const WINDOW: Duration = Duration::from_secs(1);

/// A gap between two paints longer than this is not a frame: nothing was
/// redrawing, the window was just waiting.
const IDLE: Duration = Duration::from_millis(500);

/// Averages over the last full window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    /// How long `Scene::paint` took, in milliseconds. Not the whole frame:
    /// GPUI's own drawing and presenting come on top.
    pub paint_ms: f64,
    /// The time from one paint to the next, in milliseconds: the whole frame.
    /// `None` if nothing redrew steadily in the window (no two paints within
    /// [`IDLE`] of each other).
    pub frame_ms: Option<f64>,
}

/// What has been seen since the window began.
struct Window {
    started: Instant,
    paints: u32,
    paint_total: Duration,
    gaps: u32,
    gap_total: Duration,
}

/// Collects the paints and turns them into a [`Reading`] once a second.
#[derive(Default)]
pub struct Meter {
    window: Option<Window>,
    previous: Option<Instant>,
    shown: Option<Reading>,
}

impl Meter {
    /// Notes a paint that began at `started` and took `paint`.
    pub fn record(&mut self, started: Instant, paint: Duration) {
        let gap = self
            .previous
            .replace(started)
            .map(|previous| started.saturating_duration_since(previous))
            .filter(|gap| *gap < IDLE);
        let window = self.window.get_or_insert(Window {
            started,
            paints: 0,
            paint_total: Duration::ZERO,
            gaps: 0,
            gap_total: Duration::ZERO,
        });
        window.paints += 1;
        window.paint_total += paint;
        if let Some(gap) = gap {
            window.gaps += 1;
            window.gap_total += gap;
        }
        if started.saturating_duration_since(window.started) >= WINDOW {
            self.shown = Some(Reading {
                paint_ms: window.paint_total.as_secs_f64() * 1000. / f64::from(window.paints),
                frame_ms: (window.gaps > 0)
                    .then(|| window.gap_total.as_secs_f64() * 1000. / f64::from(window.gaps)),
            });
            self.window = None;
        }
    }

    /// The averages of the last full window; `None` until one has passed.
    pub fn reading(&self) -> Option<Reading> {
        self.shown
    }
}

/// How much of the map one paint drew.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub nodes: usize,
    pub links: usize,
}

/// What the overlay needs besides the timings.
pub struct Overlay {
    pub meter: Rc<RefCell<Meter>>,
    /// The database file and its schema step, worked out once per frame.
    database: String,
}

impl Overlay {
    pub fn new(meter: Rc<RefCell<Meter>>, store: &Store) -> Self {
        let file = store
            .path()
            .map_or_else(|| "in memory".to_string(), |p| p.display().to_string());
        Self {
            meter,
            database: format!("{file} (schema step {})", store.schema_step()),
        }
    }

    /// The overlay's lines, top to bottom. `total` is the whole map, `zoom`
    /// the view's scale (1 is 100 %).
    pub fn lines(&self, drawn: Counts, total: Counts, zoom: f32) -> Vec<String> {
        let reading = self.meter.borrow().reading();
        lines(reading, drawn, total, zoom, &self.database)
    }
}

fn lines(
    reading: Option<Reading>,
    drawn: Counts,
    total: Counts,
    zoom: f32,
    database: &str,
) -> Vec<String> {
    let mut lines = Vec::new();
    match reading {
        None => lines.push("measuring…".to_string()),
        Some(reading) => {
            lines.push(match reading.frame_ms {
                Some(ms) => format!("frame {ms:.1} ms ({:.0} fps)", 1000. / ms),
                None => "frame: not redrawing".to_string(),
            });
            lines.push(format!("paint {:.2} ms", reading.paint_ms));
        }
    }
    lines.push(format!(
        "concepts {} of {} · links {} of {}",
        drawn.nodes, total.nodes, drawn.links, total.links
    ));
    lines.push(format!("zoom {:.0} %", zoom * 100.));
    lines.push(database.to_string());
    lines
}

#[cfg(test)]
mod tests {
    // Not `use super::*`, see `tracking/known-issues.md` (gpui's `test` macro).
    use super::{Counts, IDLE, Meter, Reading, lines};
    use std::time::{Duration, Instant};

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn nothing_is_shown_before_a_window_has_passed() {
        let mut meter = Meter::default();
        let t0 = Instant::now();
        for i in 0..10 {
            meter.record(t0 + ms(i * 16), ms(4));
        }
        assert_eq!(meter.reading(), None);
    }

    #[test]
    fn steady_frames_give_the_paint_time_and_the_frame_time() {
        let mut meter = Meter::default();
        let t0 = Instant::now();
        // 80 paints, 16 ms apart, then one past the second.
        for i in 0..=80 {
            meter.record(t0 + ms(i * 16), ms(4));
        }
        let reading = meter.reading().expect("a window has passed");
        assert!((reading.paint_ms - 4.).abs() < 1e-9);
        assert!((reading.frame_ms.unwrap() - 16.).abs() < 1e-9);
    }

    #[test]
    fn a_long_wait_between_paints_is_not_a_frame() {
        let mut meter = Meter::default();
        let t0 = Instant::now();
        // Two paints far apart: only the gaps under IDLE count, so none.
        meter.record(t0, ms(3));
        meter.record(t0 + IDLE + ms(1), ms(5));
        meter.record(t0 + IDLE * 2 + ms(2), ms(4));
        meter.record(t0 + ms(1100), ms(4));
        let reading = meter.reading().expect("a window has passed");
        assert_eq!(reading.frame_ms, None);
        assert!((reading.paint_ms - 4.).abs() < 1e-9);
    }

    #[test]
    fn a_new_window_starts_after_each_reading() {
        let mut meter = Meter::default();
        let t0 = Instant::now();
        for i in 0..64 {
            meter.record(t0 + ms(i * 16), ms(4));
        }
        // The window above closed at paint 63; the next one starts at 64.
        let first = meter.reading();
        assert!((first.unwrap().paint_ms - 4.).abs() < 1e-9);
        // The next second is slower; the reading changes only when it is over
        // (paint 127 is the first one a second after paint 64).
        for i in 64..127 {
            meter.record(t0 + ms(i * 16), ms(10));
        }
        assert_eq!(meter.reading(), first);
        meter.record(t0 + ms(127 * 16), ms(10));
        let second = meter.reading().unwrap();
        assert!((second.paint_ms - 10.).abs() < 1e-9);
    }

    #[test]
    fn the_lines_show_the_timings_the_counts_the_zoom_and_the_database() {
        let reading = Reading {
            paint_ms: 4.25,
            frame_ms: Some(20.),
        };
        let drawn = Counts {
            nodes: 30,
            links: 12,
        };
        let total = Counts {
            nodes: 1052,
            links: 890,
        };
        let shown = lines(Some(reading), drawn, total, 1.5, "/db (schema step 8)");
        assert_eq!(
            shown,
            [
                "frame 20.0 ms (50 fps)",
                "paint 4.25 ms",
                "concepts 30 of 1052 · links 12 of 890",
                "zoom 150 %",
                "/db (schema step 8)",
            ]
        );
    }

    #[test]
    fn the_lines_say_so_when_nothing_has_been_measured_or_nothing_redraws() {
        let none = Counts::default();
        let first = lines(None, none, none, 1., "db");
        assert_eq!(first[0], "measuring…");
        let idle = Reading {
            paint_ms: 1.,
            frame_ms: None,
        };
        assert_eq!(
            lines(Some(idle), none, none, 1., "db")[0],
            "frame: not redrawing"
        );
    }
}
