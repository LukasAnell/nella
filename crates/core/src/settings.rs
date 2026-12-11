//! The user's settings: the AI provider's API key and model name, review
//! options, the colors and how links are drawn. Kept in a
//! small JSON file of their own (not in the database, so a copy or a future
//! sync of the database never carries the key). The file is created readable
//! by its owner only. No GPUI here: the app decides where the file lives.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::schedule::DESIRED_RETENTION;
use crate::study::DEFAULT_NEW_PER_SESSION;

/// How the app is colored. The colors themselves are the app's business;
/// the settings only remember which one was chosen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    /// Plain light or dark, whichever the system is set to.
    System,
    /// Plain light.
    Light,
    /// Plain dark.
    Dark,
    /// The Night Market palette (dark).
    #[default]
    NightMarket,
    /// The Tsukimi palette (dark).
    Tsukimi,
}

/// How a requires-link is drawn between two concepts. Every style joins the
/// two nearest sides; the app does the drawing, the settings only remember
/// which one was chosen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkStyle {
    /// A straight line.
    #[default]
    Straight,
    /// A smooth curve that leaves and enters each side at a right angle.
    Curved,
    /// Horizontal and vertical pieces only, with right-angle bends.
    Boxy,
}

/// Which sides of a concept a requires-link may start and end on. Of the
/// sides allowed, a link uses the two that lie closest together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkEnds {
    /// Any of the four sides.
    #[default]
    Anywhere,
    /// The top and the bottom only.
    TopBottom,
    /// The left and the right only.
    Sides,
    /// Always out of the prerequisite's bottom and into the dependent's top.
    BottomToTop,
}

/// Settings as stored. A field missing from the file reads as "not set", and
/// a field this version doesn't know is dropped on the next save.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    gemini_api_key: Option<String>,
    gemini_model: Option<String>,
    /// Pasting into a review's answer box is blocked unless this is set.
    allow_paste: bool,
    /// Length of the review timer in minutes; 0 means no timer.
    review_timer_minutes: u32,
    /// The chance of remembering a concept (in percent) that reviews are
    /// scheduled for; 0 means the default, `DESIRED_RETENTION`.
    retention_percent: u32,
    /// How many concepts never reviewed a study session takes; unset means
    /// `DEFAULT_NEW_PER_SESSION`, and 0 means none.
    new_per_session: Option<u32>,
    /// The colors; Night Market until changed.
    theme: ThemeChoice,
    /// How requires-links are drawn; straight until changed.
    link_style: LinkStyle,
    /// Which sides requires-links may use; any until changed.
    link_ends: LinkEnds,
    /// Shows the performance overlay on the graph; off until changed.
    performance_overlay: bool,
}

/// The longest review timer the settings accept, in minutes.
pub const MAX_TIMER_MINUTES: u32 = 240;

/// The lowest and highest retention the settings accept, in percent. Below
/// 70 reviews get too far apart to be useful; above 97 the intervals shrink
/// to days for little gain.
pub const MIN_RETENTION_PERCENT: u32 = 70;
pub const MAX_RETENTION_PERCENT: u32 = 97;

/// The most new concepts per study session the settings accept.
pub const MAX_NEW_PER_SESSION: u32 = 200;

/// Why the settings file couldn't be read or written.
#[derive(Debug)]
pub enum SettingsError {
    Io(io::Error),
    /// Not JSON, or a field has the wrong type.
    Syntax(serde_json::Error),
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "file error: {e}"),
            Self::Syntax(e) => write!(f, "the settings file isn't readable ({e})"),
        }
    }
}

impl std::error::Error for SettingsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Syntax(e) => Some(e),
        }
    }
}

impl From<io::Error> for SettingsError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for SettingsError {
    fn from(e: serde_json::Error) -> Self {
        Self::Syntax(e)
    }
}

/// `None` for a missing or blank value, otherwise the trimmed text.
fn clean(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

impl Settings {
    /// The Gemini API key, if one is set.
    pub fn gemini_api_key(&self) -> Option<&str> {
        clean(&self.gemini_api_key)
    }

    /// The Gemini model name, if one is set. There is no default: names
    /// change often.
    pub fn gemini_model(&self) -> Option<&str> {
        clean(&self.gemini_model)
    }

    /// Sets the Gemini key and model. A blank value means "not set".
    pub fn set_gemini(&mut self, api_key: &str, model: &str) {
        let keep = |v: &str| Some(v.trim().to_string()).filter(|v| !v.is_empty());
        self.gemini_api_key = keep(api_key);
        self.gemini_model = keep(model);
    }

    /// Whether pasting into a review's answer is allowed. Off by default: a
    /// review is meant to come from memory.
    pub fn allow_paste(&self) -> bool {
        self.allow_paste
    }

    pub fn set_allow_paste(&mut self, allow: bool) {
        self.allow_paste = allow;
    }

    /// The review timer in minutes, or `None` for no timer (the default).
    /// A hand-edited value above [`MAX_TIMER_MINUTES`] reads as the maximum.
    pub fn review_timer_minutes(&self) -> Option<u32> {
        Some(self.review_timer_minutes.min(MAX_TIMER_MINUTES)).filter(|&m| m > 0)
    }

    /// Sets the review timer; `None` or 0 turns it off, more than
    /// [`MAX_TIMER_MINUTES`] is cut to that.
    pub fn set_review_timer_minutes(&mut self, minutes: Option<u32>) {
        self.review_timer_minutes = minutes.unwrap_or(0).min(MAX_TIMER_MINUTES);
    }

    /// The retention in percent, or `None` for the default (90). A
    /// hand-edited value outside the accepted range reads as the nearest
    /// end of it.
    pub fn retention_percent(&self) -> Option<u32> {
        (self.retention_percent != 0).then(|| {
            self.retention_percent
                .clamp(MIN_RETENTION_PERCENT, MAX_RETENTION_PERCENT)
        })
    }

    /// Sets the retention; `None` or 0 means the default, anything else is
    /// cut to the accepted range.
    pub fn set_retention_percent(&mut self, percent: Option<u32>) {
        self.retention_percent = percent
            .filter(|&p| p != 0)
            .map_or(0, |p| p.clamp(MIN_RETENTION_PERCENT, MAX_RETENTION_PERCENT));
    }

    /// The retention to schedule for, as a fraction (0.9 for 90%).
    pub fn desired_retention(&self) -> f32 {
        self.retention_percent()
            .map_or(DESIRED_RETENTION, |p| p as f32 / 100.)
    }

    /// How many concepts never reviewed a study session takes, or `None`
    /// for the default. 0 is a real choice: no new concepts. A hand-edited
    /// value above [`MAX_NEW_PER_SESSION`] reads as the maximum.
    pub fn new_per_session(&self) -> Option<u32> {
        self.new_per_session.map(|n| n.min(MAX_NEW_PER_SESSION))
    }

    /// Sets the cap on new concepts per study session; `None` means the
    /// default, anything above [`MAX_NEW_PER_SESSION`] is cut to it.
    pub fn set_new_per_session(&mut self, count: Option<u32>) {
        self.new_per_session = count.map(|n| n.min(MAX_NEW_PER_SESSION));
    }

    /// The cap a study session is started with: the setting, or
    /// [`DEFAULT_NEW_PER_SESSION`].
    pub fn new_cap(&self) -> usize {
        self.new_per_session()
            .map_or(DEFAULT_NEW_PER_SESSION, |n| n as usize)
    }

    pub fn theme(&self) -> ThemeChoice {
        self.theme
    }

    pub fn set_theme(&mut self, theme: ThemeChoice) {
        self.theme = theme;
    }

    pub fn link_style(&self) -> LinkStyle {
        self.link_style
    }

    pub fn set_link_style(&mut self, link_style: LinkStyle) {
        self.link_style = link_style;
    }

    pub fn link_ends(&self) -> LinkEnds {
        self.link_ends
    }

    pub fn set_link_ends(&mut self, link_ends: LinkEnds) {
        self.link_ends = link_ends;
    }

    /// Whether the performance overlay is shown. Off by default.
    pub fn performance_overlay(&self) -> bool {
        self.performance_overlay
    }

    pub fn set_performance_overlay(&mut self, on: bool) {
        self.performance_overlay = on;
    }

    /// Reads the settings file. A file that doesn't exist yet gives the
    /// defaults (nothing set).
    pub fn load(path: impl AsRef<Path>) -> Result<Self, SettingsError> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(serde_json::from_str(&text)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes the settings file, creating its folder if needed. The text goes
    /// into a new file that only its owner can read (on Unix), which then
    /// replaces the old one, so the key is never in a file others can read
    /// and a crash can't leave half a file.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), SettingsError> {
        let path = path.as_ref();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        let mut temp = path.as_os_str().to_owned();
        temp.push(".tmp");
        let temp = Path::new(&temp);
        // A leftover from a crash could have other permissions.
        match fs::remove_file(temp) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let text = serde_json::to_string_pretty(self)?;
        let written = write_private(temp, text.as_bytes()).and_then(|()| fs::rename(temp, path));
        if written.is_err() {
            fs::remove_file(temp).ok();
        }
        Ok(written?)
    }
}

/// Creates `path` (which must not exist) readable and writable by its owner
/// only, and writes `bytes` into it.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use io::Write as _;

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Never prints the key.
impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("gemini_api_key", &self.gemini_api_key().map(|_| "<set>"))
            .field("gemini_model", &self.gemini_model())
            .field("allow_paste", &self.allow_paste())
            .field("review_timer_minutes", &self.review_timer_minutes())
            .field("retention_percent", &self.retention_percent())
            .field("new_per_session", &self.new_per_session())
            .field("theme", &self.theme())
            .field("link_style", &self.link_style())
            .field("link_ends", &self.link_ends())
            .field("performance_overlay", &self.performance_overlay())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    /// A new, empty folder in the system's temporary folder, removed on drop.
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("nella-settings-{}", Uuid::now_v7()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self) -> std::path::PathBuf {
            self.0.join("settings.json")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn filled() -> Settings {
        let mut s = Settings::default();
        s.set_gemini("secret-key", "some-model");
        s
    }

    #[test]
    fn a_missing_file_gives_the_defaults() {
        let dir = TempDir::new();
        let s = Settings::load(dir.file()).unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(s.gemini_api_key(), None);
        assert_eq!(s.gemini_model(), None);
    }

    #[test]
    fn saved_settings_load_back() {
        let dir = TempDir::new();
        filled().save(dir.file()).unwrap();
        let s = Settings::load(dir.file()).unwrap();
        assert_eq!(s.gemini_api_key(), Some("secret-key"));
        assert_eq!(s.gemini_model(), Some("some-model"));
    }

    #[test]
    fn saving_creates_the_folder_and_replaces_the_old_file() {
        let dir = TempDir::new();
        let path = dir.0.join("nested").join("settings.json");
        filled().save(&path).unwrap();
        let mut changed = filled();
        changed.set_gemini("", "other-model");
        changed.save(&path).unwrap();
        let s = Settings::load(&path).unwrap();
        assert_eq!(s.gemini_api_key(), None);
        assert_eq!(s.gemini_model(), Some("other-model"));
        // No leftover temporary file.
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn blank_values_mean_not_set_and_text_is_trimmed() {
        let mut s = Settings::default();
        s.set_gemini("  key \n", "   ");
        assert_eq!(s.gemini_api_key(), Some("key"));
        assert_eq!(s.gemini_model(), None);
    }

    #[test]
    fn a_hand_edited_blank_value_reads_as_not_set() {
        let dir = TempDir::new();
        fs::write(
            dir.file(),
            r#"{"gemini_api_key": "  ", "gemini_model": ""}"#,
        )
        .unwrap();
        let s = Settings::load(dir.file()).unwrap();
        assert_eq!(s.gemini_api_key(), None);
        assert_eq!(s.gemini_model(), None);
    }

    #[test]
    fn missing_and_unknown_fields_are_fine() {
        let dir = TempDir::new();
        fs::write(dir.file(), r#"{"gemini_model": "m", "from_the_future": 1}"#).unwrap();
        let s = Settings::load(dir.file()).unwrap();
        assert_eq!(s.gemini_model(), Some("m"));
        assert_eq!(s.gemini_api_key(), None);
    }

    #[test]
    fn a_broken_file_is_an_error_not_empty_settings() {
        let dir = TempDir::new();
        fs::write(dir.file(), "not json").unwrap();
        assert!(matches!(
            Settings::load(dir.file()),
            Err(SettingsError::Syntax(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = TempDir::new();
        filled().save(dir.file()).unwrap();
        let mode = fs::metadata(dir.file()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // Saving again keeps it that way.
        filled().save(dir.file()).unwrap();
        let mode = fs::metadata(dir.file()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn pasting_is_blocked_and_the_timer_is_off_by_default() {
        let s = Settings::default();
        assert!(!s.allow_paste());
        assert_eq!(s.review_timer_minutes(), None);
        // A file from before these settings existed reads the same.
        let old: Settings = serde_json::from_str(r#"{"gemini_model": "m"}"#).unwrap();
        assert!(!old.allow_paste());
        assert_eq!(old.review_timer_minutes(), None);
    }

    #[test]
    fn paste_and_timer_settings_are_saved_and_loaded() {
        let dir = TempDir::new();
        let mut s = filled();
        s.set_allow_paste(true);
        s.set_review_timer_minutes(Some(15));
        s.save(dir.file()).unwrap();

        let loaded = Settings::load(dir.file()).unwrap();
        assert!(loaded.allow_paste());
        assert_eq!(loaded.review_timer_minutes(), Some(15));
        assert_eq!(loaded, s);
    }

    #[test]
    fn the_timer_is_off_at_zero_and_capped_at_the_maximum() {
        let mut s = Settings::default();
        s.set_review_timer_minutes(Some(0));
        assert_eq!(s.review_timer_minutes(), None);
        s.set_review_timer_minutes(Some(MAX_TIMER_MINUTES + 1));
        assert_eq!(s.review_timer_minutes(), Some(MAX_TIMER_MINUTES));
        s.set_review_timer_minutes(None);
        assert_eq!(s.review_timer_minutes(), None);
        // A hand-edited file can't go past the cap either.
        let edited: Settings = serde_json::from_str(r#"{"review_timer_minutes": 99999}"#).unwrap();
        assert_eq!(edited.review_timer_minutes(), Some(MAX_TIMER_MINUTES));
    }

    #[test]
    fn retention_is_the_default_until_set_and_stays_in_range() {
        let mut s = Settings::default();
        assert_eq!(s.retention_percent(), None);
        assert_eq!(s.desired_retention(), DESIRED_RETENTION);
        s.set_retention_percent(Some(85));
        assert_eq!(s.retention_percent(), Some(85));
        assert!((s.desired_retention() - 0.85).abs() < 1e-6);
        s.set_retention_percent(Some(99));
        assert_eq!(s.retention_percent(), Some(MAX_RETENTION_PERCENT));
        s.set_retention_percent(Some(10));
        assert_eq!(s.retention_percent(), Some(MIN_RETENTION_PERCENT));
        s.set_retention_percent(Some(0));
        assert_eq!(s.retention_percent(), None);
        s.set_retention_percent(Some(85));
        s.set_retention_percent(None);
        assert_eq!(s.retention_percent(), None);
        // A hand-edited file can't go out of range either, and a file from
        // before this setting reads as the default.
        let edited: Settings = serde_json::from_str(r#"{"retention_percent": 100}"#).unwrap();
        assert_eq!(edited.retention_percent(), Some(MAX_RETENTION_PERCENT));
        let old: Settings = serde_json::from_str(r#"{"gemini_model": "m"}"#).unwrap();
        assert_eq!(old.retention_percent(), None);
    }

    #[test]
    fn the_retention_is_saved_and_loaded() {
        let dir = TempDir::new();
        let mut s = filled();
        s.set_retention_percent(Some(80));
        s.save(dir.file()).unwrap();
        let loaded = Settings::load(dir.file()).unwrap();
        assert_eq!(loaded.retention_percent(), Some(80));
        assert_eq!(loaded, s);
    }

    #[test]
    fn new_concepts_per_session_default_until_set_and_zero_is_a_choice() {
        let mut s = Settings::default();
        assert_eq!(s.new_per_session(), None);
        assert_eq!(s.new_cap(), DEFAULT_NEW_PER_SESSION);
        s.set_new_per_session(Some(25));
        assert_eq!(s.new_per_session(), Some(25));
        assert_eq!(s.new_cap(), 25);
        // 0 means no new concepts, not "the default".
        s.set_new_per_session(Some(0));
        assert_eq!(s.new_per_session(), Some(0));
        assert_eq!(s.new_cap(), 0);
        s.set_new_per_session(Some(MAX_NEW_PER_SESSION + 1));
        assert_eq!(s.new_per_session(), Some(MAX_NEW_PER_SESSION));
        s.set_new_per_session(None);
        assert_eq!(s.new_per_session(), None);

        // A file from before the setting existed reads as the default; a
        // hand-edited value above the maximum reads as the maximum.
        let old: Settings = serde_json::from_str(r#"{"gemini_model": "m"}"#).unwrap();
        assert_eq!(old.new_per_session(), None);
        let edited: Settings = serde_json::from_str(r#"{"new_per_session": 99999}"#).unwrap();
        assert_eq!(edited.new_per_session(), Some(MAX_NEW_PER_SESSION));
    }

    #[test]
    fn new_concepts_per_session_are_saved_and_loaded() {
        let dir = TempDir::new();
        let mut s = filled();
        s.set_new_per_session(Some(0));
        s.save(dir.file()).unwrap();
        let loaded = Settings::load(dir.file()).unwrap();
        assert_eq!(loaded.new_per_session(), Some(0));
        assert_eq!(loaded, s);
    }

    #[test]
    fn the_theme_is_night_market_until_set() {
        assert_eq!(Settings::default().theme(), ThemeChoice::NightMarket);
        // A file from before the setting existed reads the same, and so does
        // one from the short time when it was two fields.
        let old: Settings = serde_json::from_str(r#"{"gemini_model": "m"}"#).unwrap();
        assert_eq!(old.theme(), ThemeChoice::NightMarket);
        let older: Settings =
            serde_json::from_str(r#"{"palette": "tsukimi", "appearance": "dark"}"#).unwrap();
        assert_eq!(older.theme(), ThemeChoice::NightMarket);
    }

    #[test]
    fn the_theme_is_saved_and_loaded_by_name() {
        let dir = TempDir::new();
        for (theme, name) in [
            (ThemeChoice::System, "system"),
            (ThemeChoice::Light, "light"),
            (ThemeChoice::Dark, "dark"),
            (ThemeChoice::NightMarket, "night_market"),
            (ThemeChoice::Tsukimi, "tsukimi"),
        ] {
            let mut s = filled();
            s.set_theme(theme);
            s.save(dir.file()).unwrap();
            let text = fs::read_to_string(dir.file()).unwrap();
            assert!(text.contains(&format!(r#""theme": "{name}""#)), "{name}");
            assert_eq!(Settings::load(dir.file()).unwrap(), s);
        }
    }

    #[test]
    fn links_are_straight_until_set() {
        assert_eq!(Settings::default().link_style(), LinkStyle::Straight);
        let old: Settings = serde_json::from_str(r#"{"theme": "tsukimi"}"#).unwrap();
        assert_eq!(old.link_style(), LinkStyle::Straight);
    }

    #[test]
    fn the_link_style_is_saved_and_loaded_by_name() {
        let dir = TempDir::new();
        for (style, name) in [
            (LinkStyle::Straight, "straight"),
            (LinkStyle::Curved, "curved"),
            (LinkStyle::Boxy, "boxy"),
        ] {
            let mut s = filled();
            s.set_link_style(style);
            s.save(dir.file()).unwrap();
            let text = fs::read_to_string(dir.file()).unwrap();
            assert!(
                text.contains(&format!(r#""link_style": "{name}""#)),
                "{name}"
            );
            assert_eq!(Settings::load(dir.file()).unwrap(), s);
        }
    }

    #[test]
    fn links_may_use_any_side_until_set() {
        assert_eq!(Settings::default().link_ends(), LinkEnds::Anywhere);
        let old: Settings = serde_json::from_str(r#"{"link_style": "boxy"}"#).unwrap();
        assert_eq!(old.link_ends(), LinkEnds::Anywhere);
    }

    #[test]
    fn the_link_ends_are_saved_and_loaded_by_name() {
        let dir = TempDir::new();
        for (ends, name) in [
            (LinkEnds::Anywhere, "anywhere"),
            (LinkEnds::TopBottom, "top_bottom"),
            (LinkEnds::Sides, "sides"),
            (LinkEnds::BottomToTop, "bottom_to_top"),
        ] {
            let mut s = filled();
            s.set_link_ends(ends);
            s.save(dir.file()).unwrap();
            let text = fs::read_to_string(dir.file()).unwrap();
            assert!(
                text.contains(&format!(r#""link_ends": "{name}""#)),
                "{name}"
            );
            assert_eq!(Settings::load(dir.file()).unwrap(), s);
        }
    }

    #[test]
    fn the_performance_overlay_is_off_until_set() {
        assert!(!Settings::default().performance_overlay());
        // A file from before this setting existed reads the same.
        let old: Settings = serde_json::from_str(r#"{"link_ends": "sides"}"#).unwrap();
        assert!(!old.performance_overlay());
    }

    #[test]
    fn the_performance_overlay_is_saved_and_loaded() {
        let dir = TempDir::new();
        let mut s = filled();
        s.set_performance_overlay(true);
        s.save(dir.file()).unwrap();
        let text = fs::read_to_string(dir.file()).unwrap();
        assert!(text.contains(r#""performance_overlay": true"#));

        let loaded = Settings::load(dir.file()).unwrap();
        assert!(loaded.performance_overlay());
        assert_eq!(loaded, s);
    }

    #[test]
    fn an_unknown_theme_is_an_error_not_a_silent_default() {
        let dir = TempDir::new();
        fs::write(dir.file(), r#"{"theme": "neon"}"#).unwrap();
        assert!(matches!(
            Settings::load(dir.file()),
            Err(SettingsError::Syntax(_))
        ));
    }

    #[test]
    fn debug_output_never_shows_the_key() {
        let shown = format!("{:?}", filled());
        assert!(!shown.contains("secret-key"));
        assert!(shown.contains("<set>"));
        assert!(shown.contains("some-model"));
    }
}
