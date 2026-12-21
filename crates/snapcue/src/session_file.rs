//! The open tabs of the running session, kept in `session.json` next to the settings, so that they can be opened
//! again at the next start: always, or only when the application did not close normally (a crash, lack of memory,
//! a power cut).

use crate::core::SessionTab;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionFile {
    /// `false` while the application runs; `true` once it closed normally.
    pub clean_exit: bool,
    pub tabs: Vec<SessionTab>,
}

impl SessionFile {
    /// `session.json` in the settings folder.
    pub fn path_in(folder: &Path) -> PathBuf {
        folder.join("session.json")
    }

    /// The last session written, if there is a readable one.
    pub fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
    }

    /// Atomic write (a power cut never leaves half a file).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_round_trips_and_a_missing_or_corrupt_one_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = SessionFile::path_in(dir.path());
        assert!(SessionFile::load(&path).is_none());
        let session = SessionFile {
            clean_exit: false,
            tabs: vec![
                SessionTab { path: Some(dir.path().join("a.ass")), draft: None, active: false },
                SessionTab { path: None, draft: Some(dir.path().join("untitled.ass.autosave")), active: true },
            ],
        };
        session.save(&path).unwrap();
        assert_eq!(SessionFile::load(&path), Some(session));
        std::fs::write(&path, "{ no es json").unwrap();
        assert!(SessionFile::load(&path).is_none());
    }
}
