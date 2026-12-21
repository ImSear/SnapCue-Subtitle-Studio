use crate::ports::{FramePort, GuiFrameRequest, PlaybackPort, WaveformPort};
use snapcue_editor::{EditorSession, GridSelection, write_ass};
use snapcue_contracts::{Document, Time};
#[derive(Debug, Default)]
pub struct GuiView {
    pub editor: EditorSession,
    pub selection: GridSelection,
    pub position: Time,
    pub frame_bytes: usize,
    pub frame_size: (u32, u32),
    pub playing: bool,
    pub status: String,
    pub waveform_buckets: usize,
}
impl GuiView {
    pub fn new(doc: Document) -> Self {
        Self {
            editor: EditorSession::new(doc),
            selection: GridSelection::default(),
            position: Time::default(),
            frame_bytes: 0,
            frame_size: (0, 0),
            playing: false,
            status: String::new(),
            waveform_buckets: 0,
        }
    }
    pub fn visible_rows(&self, time: Time) -> Vec<u64> {
        GridSelection::visible_on_frame(
            self.editor
                .document()
                .lines
                .iter()
                .map(|l| (l.id, l.start.0, l.end.0)),
            time.0,
        )
    }
    pub fn edit_active_text(&mut self, text: String) -> bool {
        if let Some(id) = self.selection.active {
            self.editor.update_text(id, text).is_ok()
        } else {
            false
        }
    }
    pub fn tick(
        &mut self,
        frames: &mut dyn FramePort,
        playback: &mut dyn PlaybackPort,
        audio: &mut dyn WaveformPort,
    ) {
        self.position = playback.position();
        frames.request_frame(GuiFrameRequest {
            position: self.position,
        });
        frames.set_subtitles(write_ass(self.editor.document(), false));
        if let Some(frame) = frames.take_frame() {
            self.frame_bytes = frame.rgba.len();
            self.frame_size = (frame.width, frame.height);
        }
        if let Some(err) = frames.take_error() {
            self.status = err;
        }
        if self.waveform_buckets > 0 {
            match audio.waveform(self.waveform_buckets) {
                Ok(view) => self.waveform_buckets = view.buckets,
                Err(e) => self.status = format!("onda: {e}"),
            }
        }
    }
}
