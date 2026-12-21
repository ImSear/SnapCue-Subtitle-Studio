//! Small, process-local cache of immutable source metadata. Decoders, frame
//! surfaces, subtitles, user timecode overrides and audio never enter it.
use super::*;
use std::{collections::VecDeque, sync::Mutex};

const MAX_BYTES: usize = 8 << 20;
const MAX_FILES: usize = 8;
static TIMELINES: Mutex<VecDeque<Timeline>> = Mutex::new(VecDeque::new());

#[derive(Clone)]
struct Timeline {
    index_path: PathBuf,
    source: PathBuf,
    track: i32,
    width: usize,
    height: usize,
    flip: i32,
    rotation: i32,
    duration: Time,
    color: ColorInfo,
    input_format: Option<(c_int, c_int, c_int)>,
    pts: Arc<[Time]>,
    keys: Arc<[usize]>,
}

impl Timeline {
    fn bytes(&self) -> usize {
        std::mem::size_of_val(&*self.pts) + std::mem::size_of_val(&*self.keys)
    }
}

pub(super) fn clear() {
    if let Ok(mut cache) = TIMELINES.lock() {
        cache.clear();
    }
}

pub(super) fn invalidate(path: &Path) {
    if let Ok(mut cache) = TIMELINES.lock() {
        cache.retain(|t| t.index_path != path);
    }
}

pub(super) fn remember(s: &FfmsMediaService, index_path: PathBuf, keys: &[usize], duration: Time) {
    if !s.reuse_timeline
        || s.video_track < 0
        || s.rgb64_output
        || s.timecodes.is_empty()
        || std::mem::size_of_val(&*s.timecodes) + std::mem::size_of_val(keys) > MAX_BYTES
    {
        return;
    }
    let entry = Timeline {
        index_path,
        source: s.path.clone(),
        track: s.video_track,
        width: s.native_w,
        height: s.native_h,
        flip: s.flip,
        rotation: s.rotation,
        duration,
        color: s.color,
        input_format: s.input_format,
        pts: Arc::clone(&s.timecodes),
        keys: keys.into(),
    };
    let Ok(mut cache) = TIMELINES.lock() else {
        return;
    };
    cache.retain(|t| t.source != entry.source);
    cache.push_front(entry);
    while cache.len() > MAX_FILES || cache.iter().map(Timeline::bytes).sum::<usize>() > MAX_BYTES {
        cache.pop_back();
    }
}

/// Invoked only after FFMS_IndexBelongsToFile succeeded for this index.
/// A later CPU request takes exactly the existing ensure_video_source path.
pub(super) fn restore(
    s: &mut FfmsMediaService,
    path: &Path,
    index_path: &Path,
    track: i32,
    tracks: &[TrackInfo],
) -> Option<MediaInfo> {
    let entry = {
        let mut cache = TIMELINES.lock().ok()?;
        let n = cache
            .iter()
            .position(|t| t.source == s.path && t.index_path == index_path && t.track == track)?;
        let entry = cache.remove(n)?;
        cache.push_front(entry.clone());
        entry
    };
    s.native_w = entry.width;
    s.native_h = entry.height;
    s.rotation = entry.rotation;
    s.flip = entry.flip;
    s.input_format = entry.input_format;
    s.color = entry.color;
    s.frames = entry.pts.len();
    s.timecodes = entry.pts;
    s.video_track = track;
    let (width, height) = output_dimensions(s.native_w as i32, s.native_h as i32, s.rotation);
    Some(MediaInfo {
        path: path.to_path_buf(),
        width,
        height,
        frames: s.frames,
        timecodes: s.timecodes.to_vec(),
        keyframes: entry.keys.to_vec(),
        audio_tracks: tracks.to_vec(),
        duration: entry.duration,
        color: s.color,
    })
}
