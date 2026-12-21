//! Measure paused stepping with the editor's real video state and timestamps.
//! Usage: frame_steps VIDEO DELTA COUNT PERIOD_MS [gpu|ram|cpu] [START_FRAME]
//! Use a disposable profile. With SNAPCUE_STEP_SYNC set, wait for a line on
//! stdin before measuring and again before exiting for external GPU counters.
use eframe::wgpu;
use snapcue::{core::AppCore, gpu_share};
use std::io::Write;
use std::time::{Duration, Instant};

fn sync() {
    if std::env::var_os("SNAPCUE_STEP_SYNC").is_some() {
        std::io::stdout().flush().unwrap();
        std::io::stdin().read_line(&mut String::new()).unwrap();
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let file = args.next().expect("path to video");
    let delta: i64 = args.next().expect("frame increment").parse().unwrap();
    let count: usize = args.next().expect("number of steps").parse().unwrap();
    let period = Duration::from_millis(args.next().expect("period in ms").parse().unwrap());
    let mode = args.next().unwrap_or_else(|| "gpu".into());
    assert!(count > 0 && delta != 0 && matches!(mode.as_str(), "gpu" | "ram" | "cpu"));
    if mode == "gpu" {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&gpu_share::device_descriptor(&adapter)))
                .unwrap();
        gpu_share::install(&adapter, &device, &queue);
    }
    let mut core = AppCore::new();
    core.direct_video = false;
    core.set_preview_width(0);
    core.open_video(file.as_ref()).unwrap();
    let video = core.video.as_mut().unwrap();
    let first: usize = args
        .next()
        .map(|s| s.parse().unwrap())
        .unwrap_or(video.info().frames / 2);
    let last = first as i64 + count as i64 * delta;
    assert!(last >= 0 && (last as usize) < video.info().frames);
    assert!(video.enable_direct(mode != "cpu", 0));
    video.set_large_step(if delta.abs() == 1 {
        10
    } else {
        delta.unsigned_abs() as usize
    });
    video.seek(video.frame_time(first).unwrap()).unwrap();
    let mut previous = None;
    let mut times = Vec::with_capacity(count);
    let mut started = Instant::now();
    for n in 0..=count {
        if n == 1 {
            std::thread::sleep(Duration::from_millis(1400));
            println!(
                "READY {:?} shared={} step={delta}",
                video.direct_label(),
                video.direct_zero_copy()
            );
            sync();
            started = Instant::now();
        }
        let now = Instant::now();
        if n > 0 {
            video.step(delta);
        }
        let expected = video
            .frame_time((first as i64 + delta * n as i64) as usize)
            .unwrap()
            .0;
        video.request_current_frame().unwrap();
        loop {
            if let Some((pts, picture)) = video.take_yuv(previous) {
                assert!(
                    (pts - expected).abs() <= 1000,
                    "step {n}: {pts} instead of {expected}"
                );
                assert_eq!(
                    (picture.width, picture.height),
                    (video.info().width, video.info().height)
                );
                previous = Some(pts);
                break;
            }
            assert_eq!(video.poll_direct(), None);
            assert!(
                now.elapsed() < Duration::from_secs(10),
                "timeout at {expected}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        if n > 0 {
            times.push(now.elapsed().as_secs_f64() * 1000.);
            std::thread::sleep(period.saturating_sub(now.elapsed()));
        }
    }
    times.sort_by(f64::total_cmp);
    println!(
        "RESULT frames={count} ms={:.1} median={:.2} p95={:.2} worst={:.2} shared={}",
        started.elapsed().as_secs_f64() * 1000.,
        times[count / 2],
        times[(count * 95).div_ceil(100) - 1],
        times[count - 1],
        video.direct_zero_copy()
    );
    sync();
}
