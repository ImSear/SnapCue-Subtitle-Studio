use searsub_contracts::{t, tf, Cancellation, MediaService, MockMedia, Time};
use searsub_editor::{EditorSession, GridSelection};
use std::path::PathBuf;
#[derive(Debug, Default)]
pub struct AppState {
    pub editor: Option<EditorSession>,
    pub selection: GridSelection,
    pub media_path: Option<PathBuf>,
    pub frame_number: usize,
    pub frame_pts: Option<Time>,
    pub last_frame_bytes: usize,
    pub audio_available: bool,
    pub status: String,
}
impl AppState {
    pub fn open_mock_video(&mut self, path: &str) -> bool {
        let cancel = Cancellation::default();
        let mut media = MockMedia::default();
        let cache = std::path::Path::new("cache");
        match media.open(std::path::Path::new(path), cache, &cancel) {
            Ok(info) => {
                self.media_path = Some(PathBuf::from(path));
                self.frame_number = 0;
                self.audio_available = !info.audio_tracks.is_empty();
                match media.frame(0) {
                    Ok(frame) => {
                        self.frame_pts = Some(frame.pts);
                        self.last_frame_bytes = frame.rgba.len();
                        self.status = format!(
                            "Video {}x{} {} frames",
                            frame.width, frame.height, info.frames
                        );
                        true
                    }
                    Err(e) => {
                        self.status = format!("Frame error: {e}");
                        false
                    }
                }
            }
            Err(e) => {
                self.status = format!("Open error: {e}");
                false
            }
        }
    }
    pub fn status_line(&self) -> String {
        let lines = self
            .editor
            .as_ref()
            .map(|e| e.document().lines.len())
            .unwrap_or(0);
        tf!(
            "{status} | líneas {lines} | frame {frame} | audio {audio}",
            status = self.status,
            lines = lines,
            frame = self.frame_number,
            audio = if self.audio_available { t!("sí") } else { t!("mock sin audio") }
        )
    }
}
