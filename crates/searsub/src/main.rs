//! SearSub AI binary: `searsub [video] [subtitles]`.
//!
//! `searsub --import-ocr-snap [path] [--with-key]` migrates the SearOCR data
//! by copy (without opening a window) and shows the report.
//! `searsub --cloud-selftest`, `searsub --lens-selftest` and
//! `searsub --voice-selftest [wav]` check the simulated cloud, the OCR of
//! Google Lens (simulated server) and the local transcription (DLL + model) without
//! opening the window.

// Windows subsystem: opening the .exe does not show a console (CMD) behind the window.
#![cfg_attr(windows, windows_subsystem = "windows")]

/// With the Windows subsystem the process starts without a console. If it was launched from a terminal
/// (`searsub --voice-selftest`, `--import-ocr-snap`…), it attaches to the parent console so that
/// the text output stays visible; without a parent console (double click) it does nothing.
#[cfg(windows)]
fn attach_parent_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // SAFETY: simple call to the Windows API without pointers; if it fails, nothing happens.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    attach_parent_console();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--cloud-selftest") {
        match searsub_ai::cloud::self_test() {
            Ok(lines) => {
                for line in lines {
                    println!("{line}");
                }
                std::process::exit(0);
            }
            Err(message) => {
                eprintln!("cloud-selftest: {message}");
                std::process::exit(1);
            }
        }
    }
    if args.iter().any(|arg| arg == "--lens-selftest") {
        match searsub_ai::lens::self_test() {
            Ok(lines) => {
                for line in lines {
                    println!("{line}");
                }
                std::process::exit(0);
            }
            Err(message) => {
                eprintln!("lens-selftest: {message}");
                std::process::exit(1);
            }
        }
    }
    if args.iter().any(|arg| arg == "--voice-selftest") {
        let wav = args
            .iter()
            .skip_while(|arg| *arg != "--voice-selftest")
            .nth(1)
            .filter(|arg| !arg.starts_with("--"))
            .map(std::path::PathBuf::from);
        match searsub::voice_selftest(wav.as_deref()) {
            Ok(lines) => {
                for line in lines {
                    println!("{line}");
                }
                std::process::exit(0);
            }
            Err(message) => {
                eprintln!("voice-selftest: {message}");
                std::process::exit(1);
            }
        }
    }
    if args.iter().any(|arg| arg == "--import-ocr-snap") {
        match searsub::migrate::import_cli(&args) {
            Ok(report) => {
                println!("{report}");
                std::process::exit(0);
            }
            Err(message) => {
                eprintln!("importar: {message}");
                std::process::exit(1);
            }
        }
    }
    searsub::gui::run(args)
}
