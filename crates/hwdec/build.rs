//! Links FFmpeg and compiles the C layer `csrc/hwdec.c` when `SNAPCUE_FFMPEG_DIR`
//! points to a valid installation (with `include/`, `lib/` and `bin/`). Otherwise
//! the crate is built as a stub: `cfg(no_hwdec)` and `HwDecoder::open` returns
//! `HwError::Unavailable`. The DLLs in `bin/` are copied next to the test
//! executables so as not to depend on the PATH.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const FFMPEG_LIBS: [&str; 4] = ["avcodec", "avformat", "avutil", "swscale"];

fn main() {
    println!("cargo::rustc-check-cfg=cfg(no_hwdec)");
    println!("cargo::rustc-check-cfg=cfg(has_swr)");
    println!("cargo:rerun-if-changed=csrc/speech.c");
    println!("cargo:rerun-if-env-changed=SNAPCUE_FFMPEG_DIR");
    println!("cargo:rerun-if-changed=csrc/hwdec.h");
    println!("cargo:rerun-if-changed=csrc/hwdec.c");
    println!("cargo:rerun-if-changed=csrc/bitmap.c");

    let ffmpeg = match env::var_os("SNAPCUE_FFMPEG_DIR").map(PathBuf::from) {
        Some(dir) if is_ffmpeg_dir(&dir) => dir,
        _ => {
            println!("cargo:rustc-cfg=no_hwdec");
            return;
        }
    };

    let include = ffmpeg.join("include");
    let lib = ffmpeg.join("lib");
    let bin = ffmpeg.join("bin");

    if include.join("libswresample/swresample.h").is_file() && lib.join("swresample.lib").is_file()
        && fs::read_dir(&bin).into_iter().flatten().flatten().any(|f| {
            let n = f.file_name();
            let name = n.to_string_lossy();
            name.starts_with("swresample-") && name.ends_with(".dll")
        }) {
        cc::Build::new().file("csrc/speech.c").include(&include).compile("snapcue_speech_c");
        println!("cargo:rustc-cfg=has_swr");
        println!("cargo:rustc-link-lib=swresample");
    }
    cc::Build::new()
        .file("csrc/hwdec.c")
        .file("csrc/bitmap.c")
        .include(&include)
        .compile("snapcue_hwdec_c");

    println!("cargo:rustc-link-search=native={}", lib.display());
    for name in FFMPEG_LIBS {
        println!("cargo:rustc-link-lib={name}");
    }
    // Shared slots (zero copy): DXGI for the adapter lookup and the interface IDs.
    println!("cargo:rustc-link-lib=dxgi");
    println!("cargo:rustc-link-lib=dxguid");
    println!("cargo:rustc-env=SNAPCUE_HWDEC_FFMPEG_BIN={}", bin.display());

    copy_runtime_dlls(&bin);
}

/// A directory is a valid FFmpeg if it has headers, import libs and DLLs.
fn is_ffmpeg_dir(dir: &Path) -> bool {
    dir.join("include").join("libavcodec").join("avcodec.h").is_file()
        && FFMPEG_LIBS
            .iter()
            .all(|name| dir.join("lib").join(format!("{name}.lib")).is_file())
        && dir.join("bin").is_dir()
}

/// Copies the FFmpeg DLLs next to the test binary. OUT_DIR is
/// `<target>/<profile>/build/<package>-<hash>/out`, so the profile is
/// three levels up; the test executable lives in `<profile>/deps`.
fn copy_runtime_dlls(bin: &Path) {
    let Some(out) = env::var_os("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    let Some(profile) = out.ancestors().nth(3) else {
        return;
    };
    let Ok(entries) = fs::read_dir(bin) else {
        return;
    };
    let dlls: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
        })
        .collect();

    for dest in [profile.to_path_buf(), profile.join("deps")] {
        if fs::create_dir_all(&dest).is_err() {
            continue;
        }
        for dll in &dlls {
            let Some(name) = dll.file_name() else {
                continue;
            };
            let target = dest.join(name);
            let same = match (fs::metadata(dll), fs::metadata(&target)) {
                (Ok(a), Ok(b)) => a.len() == b.len(),
                _ => false,
            };
            if same {
                continue;
            }
            if let Err(err) = fs::copy(dll, &target) {
                println!(
                    "cargo:warning=no se pudo copiar {} a {}: {err}",
                    dll.display(),
                    target.display()
                );
            }
        }
    }
}
