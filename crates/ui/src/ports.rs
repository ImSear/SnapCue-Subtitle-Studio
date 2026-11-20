use searsub_contracts::{Result, Time, VideoFrame, error};
#[derive(Debug, Clone)]
pub struct GuiFrameRequest {
    pub position: Time,
}
#[derive(Debug, Clone, Default)]
pub struct WaveformView {
    pub buckets: usize,
    pub min: Vec<f32>,
    pub max: Vec<f32>,
    pub rms: Vec<f32>,
}
// The ports are used synchronously on the UI thread and the
// real adapters wrap the playback engine (cpal stream,
// deliberately `!Send`), so `Send` is not required.
pub trait FramePort {
    fn request_frame(&mut self, request: GuiFrameRequest);
    fn take_frame(&mut self) -> Option<VideoFrame>;
    fn take_error(&mut self) -> Option<String>;
    fn set_subtitles(&mut self, ass: String);
}
pub trait PlaybackPort {
    fn play(&mut self);
    fn pause(&mut self);
    fn seek(&mut self, position: Time);
    fn position(&self) -> Time;
    fn frame_time(&self, number: usize) -> Time;
}
pub trait WaveformPort {
    fn waveform(&mut self, buckets: usize) -> Result<WaveformView>;
    fn spectrum(&mut self, center_frame: usize, fft_size: usize) -> Result<Vec<f32>>;
}
pub struct MockPorts {
    pub frame: Option<VideoFrame>,
    pub position: Time,
    pub subtitles: String,
    pub peaks: WaveformView,
}
impl Default for MockPorts {
    fn default() -> Self {
        Self {
            frame: None,
            position: Time::default(),
            subtitles: String::new(),
            peaks: WaveformView::default(),
        }
    }
}
impl FramePort for MockPorts {
    fn request_frame(&mut self, request: GuiFrameRequest) {
        self.position = request.position;
    }
    fn take_frame(&mut self) -> Option<VideoFrame> {
        self.frame.take()
    }
    fn take_error(&mut self) -> Option<String> {
        None
    }
    fn set_subtitles(&mut self, ass: String) {
        self.subtitles = ass;
    }
}
impl PlaybackPort for MockPorts {
    fn play(&mut self) {}
    fn pause(&mut self) {}
    fn seek(&mut self, position: Time) {
        self.position = position;
    }
    fn position(&self) -> Time {
        self.position
    }
    fn frame_time(&self, number: usize) -> Time {
        Time((number as i64).saturating_mul(1_000_000).saturating_div(24))
    }
}
impl WaveformPort for MockPorts {
    fn waveform(&mut self, buckets: usize) -> Result<WaveformView> {
        if buckets == 0 {
            return Err(error("0 bloques"));
        }
        Ok(WaveformView {
            buckets,
            min: vec![-0.5; buckets],
            max: vec![0.5; buckets],
            rms: vec![0.3; buckets],
        })
    }
    fn spectrum(&mut self, _center: usize, fft: usize) -> Result<Vec<f32>> {
        if fft < 2 || !fft.is_power_of_two() {
            return Err(error("fft invalida"));
        }
        Ok(vec![0.0; fft / 2 + 1])
    }
}
