//! The user's settings: the AI provider's API key and model name. Kept in a
//! small JSON file of their own (not in the database, so a copy or a future
//! sync of the database never carries the key). The file is created readable
//! by its owner only. No GPUI here: the app decides where the file lives.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Settings as stored. A field missing from the file reads as "not set", and
/// a field this version doesn't know is dropped on the next save.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    gemini_api_key: Option<String>,
    gemini_model: Option<String>,
}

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
    fn debug_output_never_shows_the_key() {
        let shown = format!("{:?}", filled());
        assert!(!shown.contains("secret-key"));
        assert!(shown.contains("<set>"));
        assert!(shown.contains("some-model"));
    }
}
