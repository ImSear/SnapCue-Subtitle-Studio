//! Timed CPU playback with three real video documents and their embedded subtitle tracks.
//! Use three different paths, with at least five seconds of video and a text track in each.
use snapcue::core::AppCore;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

fn settle(core: &mut AppCore) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while core.is_opening() || core.is_loading_audio() || core.is_extracting_embedded() {
        core.poll_open_video();
        assert!(Instant::now() < deadline, "open timeout");
        sleep(Duration::from_millis(3));
    }
    assert!(core.error.is_none(), "{:?}", core.error);
}

fn memory() {
    #[cfg(windows)]
    {
        let query = format!(
            "(Get-Process -Id {}).PrivateMemorySize64",
            std::process::id()
        );
        let output = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &query])
            .output()
            .unwrap();
        let bytes = String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap();
        print!(" private={:.1}MiB", bytes as f64 / 1048576.0);
    }
    println!();
}

fn play(core: &mut AppCore, file: &Path, hashes: &mut [Option<u64>; 3]) {
    settle(core);
    let tab = core.active_tab();
    assert!(core.video_has_current_subtitles());
    assert!(!core.document().unwrap().lines.is_empty());
    let parked = core.parked_video_count();
    let video = core.video.as_mut().unwrap();
    assert_eq!(video.info().path, file);
    assert!(!video.direct_active());
    let start = video.frame_time(19).unwrap();
    video.seek(start).unwrap();
    video.request_current_frame().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let picture = loop {
        if let Some(f) = video.take_frame().filter(|f| f.number == 19) {
            break f;
        }
        assert!(Instant::now() < deadline, "no picture after tab switch");
        sleep(Duration::from_millis(1));
    };
    assert_eq!(
        (picture.width, picture.height),
        (video.info().width, video.info().height)
    );
    let mut hasher = DefaultHasher::new();
    picture.rgba.hash(&mut hasher);
    let digest = hasher.finish();
    assert_eq!(*hashes[tab].get_or_insert(digest), digest);
    print!(
        "tab={} parked={} {}x{} hash={digest:016x}",
        tab + 1,
        parked,
        picture.width,
        picture.height
    );
    drop(picture);
    video.play_from(start).unwrap();
    let began = Instant::now();
    let mut last = 19;
    let mut received = 0;
    let mut skipped = 0;
    while began.elapsed() < Duration::from_secs(4) {
        if let Some(f) = video.take_frame() {
            assert!(f.number >= last);
            if f.number > last {
                skipped += f.number - last - 1;
                received += 1;
                last = f.number;
            }
        }
        if let Some(error) = video.take_error() {
            panic!("{error}");
        }
        video.request_playback_frame().unwrap();
        sleep(Duration::from_millis(1));
    }
    video.pause();
    let elapsed = began.elapsed().as_secs_f64();
    assert!(received > 0);
    print!(
        " received={received} skipped={skipped} fps={:.2}",
        received as f64 / elapsed
    );
    memory();
}

fn main() {
    let paths: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    assert_eq!(paths.len(), 3);
    let mut core = AppCore::new();
    core.direct_video = false;
    core.set_preview_width(0);
    core.set_max_parked_videos(2);
    let mut hashes = [None; 3];
    for (index, file) in paths.iter().enumerate() {
        core.new_tab();
        core.begin_open_video(file);
        settle(&mut core);
        let number = core.embedded_subs()[0].number;
        core.begin_extract_embedded(number);
        settle(&mut core);
        assert_eq!(core.parked_video_count(), index);
        play(&mut core, file, &mut hashes);
    }
    for tab in [1, 0, 2] {
        assert!(core.switch_tab(tab));
        assert_eq!(core.parked_video_count(), 2);
        play(&mut core, &paths[tab], &mut hashes);
    }
    core.new_tab();
    sleep(Duration::from_millis(500));
    print!(
        "idle documents={} parked={}",
        core.tab_count(),
        core.parked_video_count()
    );
    memory();
    assert!(core.switch_tab(1));
    play(&mut core, &paths[1], &mut hashes);
}
