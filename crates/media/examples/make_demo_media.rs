//! Generates the synthetic media for the GUI's manual walkthrough.
//!
//! Usage (from the worktree):
//!   cargo run -p snapcue-media --example make_demo_media -- target/demo
//!
//! Writes `demo.avi`: 320x180, 25 fps, 10 s of video (gray per frame)
//! with a stereo PCM audio track (440 Hz tone), enough for the
//! walkthrough "open a video, edit a line, watch it and hear the audio".

use std::path::PathBuf;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/demo"));
    std::fs::create_dir_all(&dir).expect("crear directorio de demo");
    let video = dir.join("demo.avi");
    snapcue_media::fixtures::write_avi(
        &video,
        320,
        180,
        25,
        250,
        2,
        44_100,
        44_100 * 10,
    )
    .expect("escribir demo.avi");
    println!("demo: {}", video.display());
}
