//! Measure the CPU player's private memory with two independent video tabs.
//! Run with two different paths to clips containing at least 90 frames.
use snapcue::core::AppCore;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

fn sample(label: &str, core: &AppCore) {
    // Let pending reads and decoder shutdown finish before reading the process size.
    sleep(Duration::from_millis(600));
    print!("{label}, parked={}", core.parked_video_count());
    #[cfg(windows)]
    {
        let query = format!("(Get-Process -Id {}).PrivateMemorySize64", std::process::id());
        let result = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &query])
            .output()
            .expect("read private bytes");
        let bytes = String::from_utf8(result.stdout).unwrap().trim().parse::<u64>().unwrap();
        print!(", private={:.1} MiB", bytes as f64 / 1048576.0);
    }
    println!();
}

fn decode(core: &mut AppCore, frame_count: usize) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while core.is_opening() || core.is_loading_audio() {
        core.poll_open_video();
        assert!(Instant::now() < deadline, "video opening timed out");
        sleep(Duration::from_millis(5));
    }
    let video = core.video.as_mut().expect("no video in the selected tab");
    for number in 0..frame_count {
        let time = video.frame_time(number).expect("clip too short");
        video.request_frame_at(time).unwrap();
        loop {
            if let Some(error) = video.take_error() {
                panic!("{error}");
            }
            if video.take_frame().is_some_and(|f| f.number == number) {
                break;
            }
            assert!(Instant::now() < deadline, "timed out on frame {number}");
            sleep(Duration::from_millis(2));
        }
    }
}

fn main() {
    let clips: Vec<_> = std::env::args_os().skip(1).collect();
    assert!(clips.len() == 2 && clips[0] != clips[1], "supply two distinct video paths");
    let mut core = AppCore::new();
    core.direct_video = false;
    core.set_max_parked_videos(2);
    core.new_document();
    sample("empty", &core);
    for (index, clip) in clips.iter().enumerate() {
        core.begin_open_video(Path::new(clip));
        decode(&mut core, 90);
        assert_eq!(core.parked_video_count(), index);
        sample("active", &core);
        core.new_tab();
        assert!(core.video.is_none());
        assert_eq!(core.parked_video_count(), index + 1);
        sample("inactive", &core);
    }
    for tab in [0, 1, 0] {
        assert!(core.switch_tab(tab));
        decode(&mut core, 2);
        assert_eq!(core.video.as_ref().unwrap().info().path, Path::new(&clips[tab]));
    }
    sample("restored", &core);
}
