//! Voice model downloads without PowerShell: the application itself does them, with progress, speed,
//! resume (`.part` file + `Range` header), SHA-256 verification and cancellation. Errors are returned
//! with a text that the interface shows as is (they are not lost in a hidden console).

use crate::{t, tf};
use bzip2::read::BzDecoder;
use sha2::{Digest, Sha256};
use std::{
    io::{BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use tar::Archive;

/// File that must be left after extracting a `.tar.bz2` package.
#[derive(Debug, Clone)]
pub struct FileCheck {
    /// Relative path inside the model folder (it may have subfolders).
    pub name: String,
    pub size: u64,
    /// SHA-256 in hexadecimal (64 characters).
    pub sha256: String,
}

/// Extraction of a package with several files (sherpa-onnx models).
#[derive(Debug, Clone)]
pub struct ArchiveSpec {
    /// Final folder under the models directory.
    pub folder: String,
    /// Path components that are removed (the packages bring a root folder).
    pub strip_components: usize,
    /// Files that are checked after extracting.
    pub files: Vec<FileCheck>,
}

/// What to download and how to check it.
#[derive(Debug, Clone)]
pub struct DownloadSpec {
    /// Short identifier (`base`, `small`, `vad`…).
    pub id: String,
    pub url: String,
    /// Name of the downloaded file inside the destination folder.
    pub file_name: String,
    /// SHA-256 in hexadecimal; `None` = downloaded without verification (the interface warns about it).
    pub sha256: Option<String>,
    /// Alternative addresses tried in order if the main one answers 401, 403 or 404.
    pub fallback_urls: Vec<String>,
    /// If given, the downloaded file is a `.tar.bz2` that gets extracted.
    pub archive: Option<ArchiveSpec>,
}

/// Progress of a download.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Progress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub bytes_per_second: f64,
}

impl Progress {
    pub fn fraction(&self) -> Option<f32> {
        self.total.filter(|t| *t > 0).map(|t| (self.downloaded as f64 / t as f64).clamp(0.0, 1.0) as f32)
    }

    /// Seconds left at the current pace.
    pub fn eta_seconds(&self) -> Option<u64> {
        let total = self.total?;
        (self.bytes_per_second > 1.0 && total >= self.downloaded)
            .then(|| ((total - self.downloaded) as f64 / self.bytes_per_second) as u64)
    }
}

#[derive(Debug)]
pub enum DownloadEvent {
    Progress(Progress),
    Done(PathBuf),
    /// Text ready to show to the user.
    Failed(String),
}

/// Download in progress: it is polled with [`Download::poll`] once per frame.
pub struct Download {
    pub id: String,
    rx: mpsc::Receiver<DownloadEvent>,
    cancel: Arc<AtomicBool>,
}

impl Download {
    /// Pending events (the last `Progress` and, if it ended, `Done` or `Failed`).
    pub fn poll(&self) -> Vec<DownloadEvent> {
        self.rx.try_iter().collect()
    }

    /// Asks to cancel; the partial file is kept so the download can resume.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Starts the download on its own thread (does not block the interface).
pub fn start(spec: DownloadSpec, dir: PathBuf) -> Download {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let thread_cancel = cancel.clone();
    let id = spec.id.clone();
    let tx_thread = tx.clone();
    let spawned = std::thread::Builder::new().name("snapcue-download".to_owned()).spawn(move || {
        let outcome = run(&spec, &dir, &thread_cancel, &tx_thread);
        let _ = tx_thread.send(match outcome {
            Ok(path) => DownloadEvent::Done(path),
            Err(message) => DownloadEvent::Failed(message),
        });
    });
    if spawned.is_err() {
        let _ = tx.send(DownloadEvent::Failed(t!("No se pudo iniciar la descarga (sin hilos disponibles)").to_owned()));
    }
    Download { id, rx, cancel }
}

fn run(spec: &DownloadSpec, dir: &Path, cancel: &AtomicBool, tx: &mpsc::Sender<DownloadEvent>) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| tf!("No se pudo crear la carpeta {dir}: {e}", dir = dir.display(), e = e))?;
    if let Some(archive) = &spec.archive {
        return run_archive(spec, archive, dir, cancel, tx);
    }
    download_file(spec, dir, cancel, tx)
}

/// Downloads a single file (and verifies it). Returns the final path.
fn download_file(spec: &DownloadSpec, dir: &Path, cancel: &AtomicBool, tx: &mpsc::Sender<DownloadEvent>) -> Result<PathBuf, String> {
    let final_path = dir.join(&spec.file_name);
    if final_path.is_file() && verify(&final_path, spec.sha256.as_deref())?.is_ok() {
        return Ok(final_path);
    }
    let part = dir.join(format!("{}.part", spec.file_name));
    let mut have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(None::<Duration>)
        .user_agent(concat!("SnapCue/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| tf!("No se pudo preparar la conexión: {e}", e = e))?;
    let candidates: Vec<&String> = std::iter::once(&spec.url).chain(spec.fallback_urls.iter()).collect();
    let mut response = None;
    let mut last_error = String::new();
    for (index, url) in candidates.iter().enumerate() {
        let mut request = client.get(url.as_str());
        if have > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let answer = request.send().map_err(|e| describe_network_error(&e))?;
        let code = answer.status();
        let next_exists = index + 1 < candidates.len();
        if next_exists && matches!(code.as_u16(), 401 | 403 | 404) {
            last_error = tf!("El servidor respondió {code} para {url}", code = code, url = url);
            continue;
        }
        response = Some(answer);
        break;
    }
    let Some(mut response) = response else {
        return Err(last_error);
    };
    let status = response.status();
    if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && have > 0 {
        // The partial file was already the whole file.
        return finish(spec, &part, &final_path);
    }
    if !status.is_success() {
        return Err(tf!("El servidor respondió {code} para {url}", code = status, url = response.url()));
    }
    let resumed = status == reqwest::StatusCode::PARTIAL_CONTENT;
    if !resumed {
        have = 0; // the server does not accept ranges: start from zero
    }
    let total = response.content_length().map(|len| len + have);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(&part)
        .map_err(|e| tf!("No se pudo escribir {path}: {e}", path = part.display(), e = e))?;

    let started = Instant::now();
    let mut last_report = Instant::now();
    let mut downloaded = have;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(t!("Descarga cancelada (se puede reanudar más tarde)").to_owned());
        }
        let read = response.read(&mut buffer).map_err(|e| tf!("Se cortó la descarga: {e}", e = e))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).map_err(|e| tf!("No se pudo escribir en el disco: {e}", e = e))?;
        downloaded += read as u64;
        if last_report.elapsed() >= Duration::from_millis(150) {
            last_report = Instant::now();
            let seconds = started.elapsed().as_secs_f64().max(0.001);
            let _ = tx.send(DownloadEvent::Progress(Progress {
                downloaded,
                total,
                bytes_per_second: (downloaded - have) as f64 / seconds,
            }));
        }
    }
    file.flush().map_err(|e| tf!("No se pudo terminar de escribir: {e}", e = e))?;
    drop(file);
    if let Some(total) = total {
        if downloaded < total {
            return Err(tf!("La descarga quedó incompleta ({downloaded} de {total} bytes); vuelve a pulsar para reanudar", downloaded = downloaded, total = total));
        }
    }
    finish(spec, &part, &final_path)
}

fn finish(spec: &DownloadSpec, part: &Path, final_path: &Path) -> Result<PathBuf, String> {
    if let Err(message) = verify(part, spec.sha256.as_deref())?.map(|_| ()) {
        let _ = std::fs::remove_file(part);
        return Err(message);
    }
    std::fs::rename(part, final_path).map_err(|e| tf!("No se pudo guardar {path}: {e}", path = final_path.display(), e = e))?;
    Ok(final_path.to_path_buf())
}

/// `Ok(Ok(hash))` if it matches or there is no hash to compare; `Ok(Err(text))` if it does not match.
/// Downloads (if needed) a `.tar.bz2`, extracts it into `dir/<folder>` and
/// verifies the size and SHA-256 of each declared file.
fn run_archive(
    spec: &DownloadSpec,
    archive: &ArchiveSpec,
    dir: &Path,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<DownloadEvent>,
) -> Result<PathBuf, String> {
    let target = dir.join(&archive.folder);
    let archive_path = dir.join(&spec.file_name);
    if archive_complete(&target, &archive.files) {
        if archive_path.is_file() {
            let _ = std::fs::remove_file(&archive_path);
        }
        return Ok(target);
    }
    let archive_ok = archive_path.is_file()
        && verify(&archive_path, spec.sha256.as_deref()).map(|result| result.is_ok()).unwrap_or(false);
    if !archive_ok {
        if archive_path.is_file() {
            let _ = std::fs::remove_file(&archive_path);
        }
        download_file(spec, dir, cancel, tx)?;
    }
    extract_archive(&archive_path, &target, archive, cancel, tx)?;
    let _ = std::fs::remove_file(&archive_path);
    Ok(target)
}

fn archive_complete(target: &Path, files: &[FileCheck]) -> bool {
    !files.is_empty()
        && files.iter().all(|file| {
            std::fs::metadata(target.join(&file.name))
                .map(|meta| meta.is_file() && meta.len() == file.size)
                .unwrap_or(false)
        })
}

fn extract_archive(
    archive_path: &Path,
    target: &Path,
    archive: &ArchiveSpec,
    cancel: &AtomicBool,
    tx: &mpsc::Sender<DownloadEvent>,
) -> Result<(), String> {
    // First pass: uncompressed size for a meaningful progress bar.
    let total = archive_total_size(archive_path, cancel)?;
    let staging = target.with_file_name(format!(".{}.extracting", archive.folder));
    if staging.exists() {
        std::fs::remove_dir_all(&staging)
            .map_err(|e| tf!("No se pudo limpiar {path}: {e}", path = staging.display(), e = e))?;
    }
    std::fs::create_dir_all(&staging)
        .map_err(|e| tf!("No se pudo crear {path}: {e}", path = staging.display(), e = e))?;

    let result = (|| {
        let file = std::fs::File::open(archive_path)
            .map_err(|e| tf!("No se pudo abrir {path}: {e}", path = archive_path.display(), e = e))?;
        let mut tar = Archive::new(BzDecoder::new(BufReader::new(file)));
        let entries = tar.entries().map_err(|e| tf!("El paquete no es un tar válido: {e}", e = e))?;
        let started = Instant::now();
        let mut extracted = 0u64;
        let mut last_report = Instant::now();
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                return Err(t!("Extracción cancelada (el paquete queda para reintentar)").to_owned());
            }
            let mut entry = entry.map_err(|e| tf!("Entrada del tar dañada: {e}", e = e))?;
            let entry_type = entry.header().entry_type();
            if entry_type.is_symlink() || entry_type.is_hard_link() {
                return Err(t!("El paquete contiene enlaces simbólicos; se descarta por seguridad").to_owned());
            }
            let path = entry.path().map_err(|e| tf!("Ruta inválida en el tar: {e}", e = e))?.into_owned();
            let stripped: PathBuf = path.components().skip(archive.strip_components).collect();
            if stripped.as_os_str().is_empty() {
                continue;
            }
            if stripped.is_absolute()
                || stripped
                    .components()
                    .any(|part| matches!(part, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
            {
                return Err(tf!("Ruta insegura en el tar: {path}", path = stripped.display()));
            }
            let out = staging.join(&stripped);
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| tf!("No se pudo crear {path}: {e}", path = parent.display(), e = e))?;
            }
            entry
                .unpack(&out)
                .map_err(|e| tf!("No se pudo extraer {path}: {e}", path = stripped.display(), e = e))?;
            extracted = extracted.saturating_add(entry.size());
            if last_report.elapsed() >= Duration::from_millis(150) {
                last_report = Instant::now();
                let seconds = started.elapsed().as_secs_f64().max(0.001);
                let _ = tx.send(DownloadEvent::Progress(Progress {
                    downloaded: extracted,
                    total: Some(total.max(1)),
                    bytes_per_second: extracted as f64 / seconds,
                }));
            }
        }
        for check in &archive.files {
            let path = staging.join(&check.name);
            let size = std::fs::metadata(&path)
                .map_err(|e| tf!("Falta {name} en el paquete: {e}", name = check.name, e = e))?
                .len();
            if size != check.size {
                return Err(tf!(
                    "{name} tiene {size} bytes; se esperaban {expected}",
                    name = check.name,
                    size = size,
                    expected = check.size
                ));
            }
            match verify(&path, Some(&check.sha256))? {
                Ok(_) => {}
                Err(message) => return Err(message),
            }
        }
        Ok(())
    })();

    if let Err(message) = result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(message);
    }
    if target.exists() {
        if target.is_dir() {
            std::fs::remove_dir_all(target)
                .map_err(|e| tf!("No se pudo reemplazar {path}: {e}", path = target.display(), e = e))?;
        } else {
            std::fs::remove_file(target)
                .map_err(|e| tf!("No se pudo reemplazar {path}: {e}", path = target.display(), e = e))?;
        }
    }
    std::fs::rename(&staging, target)
        .map_err(|e| tf!("No se pudo mover la extracción a {path}: {e}", path = target.display(), e = e))?;
    let _ = tx.send(DownloadEvent::Progress(Progress {
        downloaded: total,
        total: Some(total),
        bytes_per_second: 0.0,
    }));
    Ok(())
}

fn archive_total_size(archive_path: &Path, cancel: &AtomicBool) -> Result<u64, String> {
    let file = std::fs::File::open(archive_path)
        .map_err(|e| tf!("No se pudo abrir {path}: {e}", path = archive_path.display(), e = e))?;
    let mut tar = Archive::new(BzDecoder::new(BufReader::new(file)));
    let entries = tar.entries().map_err(|e| tf!("El paquete no es un tar válido: {e}", e = e))?;
    let mut total = 0u64;
    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(t!("Extracción cancelada (el paquete queda para reintentar)").to_owned());
        }
        let entry = entry.map_err(|e| tf!("Entrada del tar dañada: {e}", e = e))?;
        total = total.saturating_add(entry.size());
    }
    Ok(total)
}

/// Read-only integrity check for models already in use. A failed check must
/// never remove, overwrite or rename a user's existing model.
pub(crate) fn validate_installed(files: &[(PathBuf, String)]) -> Result<(), String> {
    if files.is_empty() { return Err(t!("Sin huella para este modelo.").to_owned()); }
    for (path, expected) in files {
        let actual = verify(path, None)?.map_err(|e| e.to_string())?;
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(tf!("El archivo no coincide con su SHA-256 de referencia. Revisa {path}", path=path.display()));
        }
    }
    Ok(())
}

fn verify(path: &Path, expected: Option<&str>) -> Result<Result<String, String>, String> {
    let mut file = std::fs::File::open(path).map_err(|e| tf!("No se pudo abrir {path}: {e}", path = path.display(), e = e))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| tf!("No se pudo leer {path}: {e}", path = path.display(), e = e))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let actual: String = hasher.finalize().iter().map(|b| format!("{b:02X}")).collect();
    Ok(match expected {
        Some(want) if !want.eq_ignore_ascii_case(&actual) => Err(tf!(
            "La huella SHA-256 no coincide (esperada {want}, obtenida {actual}); el archivo se descartó",
            want = want,
            actual = actual
        )),
        _ => Ok(actual),
    })
}

fn describe_network_error(error: &reqwest::Error) -> String {
    if error.is_timeout() || error.is_connect() {
        tf!("No se pudo conectar con el servidor de modelos: {error}. Revisa la conexión a internet o el cortafuegos.", error = error)
    } else {
        tf!("Error de red al descargar: {error}", error = error)
    }
}

/// Whisper and VAD models the application can download today (fingerprints from `scripts/fetch-whisper-model.ps1`).
pub fn whisper_spec(key: &str) -> Option<DownloadSpec> {
    let (url, file, sha) = match key {
        "tiny" => ("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin", "ggml-tiny.bin", Some("BE07E048E1E599AD46341C8D2A135645097A538221678B7ACDD1B1919C6E1B21")),
        "base" => ("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin", "ggml-base.bin", Some("60ED5BC3DD14EEA856493D334349B405782DDCAF0028D4B5DF4088345FBA2EFE")),
        "small" => ("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin", "ggml-small.bin", Some("1BE3A9B2063867B937E64E2EC7483364A79917E157FA98C5D94B5C1FFFEA987B")),
        "vad" => ("https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v5.1.2.bin", "ggml-silero-v5.1.2.bin", Some("29940D98D42B91FBD05CE489F3ECF7C72F0A42F027E4875919A28FB4C04EA2CF")),
        _ => return None,
    };
    // `ggml-org/whisper.cpp` stopped answering without credentials (401); the original repository is still public.
    // The other one is tried as a fallback in case they change again.
    let fallback = url.replace("ggerganov/whisper.cpp", "ggml-org/whisper.cpp");
    Some(DownloadSpec {
        id: key.to_owned(),
        url: url.to_owned(),
        file_name: file.to_owned(),
        sha256: sha.map(str::to_owned),
        fallback_urls: if fallback != url { vec![fallback] } else { Vec::new() },
        archive: None,
    })
}

/// Package of a sherpa-onnx model from the catalog (multi-file `.tar.bz2`).
///
/// `None` if the identifier does not exist, is not sherpa-onnx or declares no URL.
pub fn sherpa_spec(id: &str) -> Option<DownloadSpec> {
    let model = snapcue_ai::models::voice_modes::by_id(id)?;
    let url = model.download_url?;
    let archive = if model.files.is_empty() {
        None
    } else {
        Some(ArchiveSpec {
            folder: model.folder.to_owned(),
            strip_components: 1,
            files: model
                .files
                .iter()
                .map(|file| FileCheck {
                    name: file.name.to_owned(),
                    size: file.size_bytes,
                    sha256: file.sha256.to_owned(),
                })
                .collect(),
        })
    };
    Some(DownloadSpec {
        id: id.to_owned(),
        url: url.to_owned(),
        file_name: format!("{}.tar.bz2", model.folder),
        sha256: model.sha256.map(str::to_owned),
        fallback_urls: Vec::new(),
        archive,
    })
}

/// Root folder of the application's models (`%LOCALAPPDATA%\SnapCue\models`).
pub fn models_dir() -> Option<PathBuf> {
    snapcue_platform::paths::models_dir().ok()
}

/// Folder where voice looks for models (`%LOCALAPPDATA%\SnapCue\models\whisper`).
pub fn whisper_dir() -> Option<PathBuf> {
    models_dir().map(|dir| dir.join("whisper"))
}

/// Human-readable text of a size in bytes.
pub fn human_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= 1024.0 * MIB {
        format!("{:.2} GiB", bytes as f64 / (1024.0 * MIB))
    } else if bytes as f64 >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bzip2::{write::BzEncoder, Compression};
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    /// Minimal HTTP server with `Range` support that serves `body` (only for the tests, on localhost).
    fn serve(body: Vec<u8>, accept_ranges: bool, slow: bool) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let body = body.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut start = 0usize;
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line.trim().is_empty() {
                            break;
                        }
                        if let Some(rest) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                            start = rest.trim().trim_end_matches('-').parse().unwrap_or(0);
                        }
                        line.clear();
                    }
                    let mut out = stream;
                    let partial = accept_ranges && start > 0;
                    let slice = if partial { &body[start.min(body.len())..] } else { &body[..] };
                    let head = if partial {
                        format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nConnection: close\r\n\r\n", slice.len(), body.len() - 1, body.len())
                    } else {
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", slice.len())
                    };
                    let _ = out.write_all(head.as_bytes());
                    for chunk in slice.chunks(16 * 1024) {
                        if out.write_all(chunk).is_err() {
                            break;
                        }
                        if slow {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                    }
                });
            }
        });
        format!("http://{address}/modelo.bin")
    }

    fn sha_of(data: &[u8]) -> String {
        Sha256::digest(data).iter().map(|b| format!("{b:02X}")).collect()
    }

    /// Builds a `.tar.bz2` with a single top-level `pkg/` directory.
    fn tar_bz2(files: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = BzEncoder::new(Vec::new(), Compression::best());
        let mut builder = tar::Builder::new(encoder);
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, name, *data).unwrap();
        }
        let encoder = builder.into_inner().unwrap();
        encoder.finish().unwrap()
    }

    fn wait(download: &Download) -> DownloadEvent {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            for event in download.poll() {
                if !matches!(event, DownloadEvent::Progress(_)) {
                    return event;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("la descarga no terminó a tiempo");
    }

    #[test]
    fn rechecking_model_detects_tampering_and_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.bin");
        let files = vec![(path.clone(),sha_of(b"model"))];
        std::fs::write(&path,b"model").unwrap();
        validate_installed(&files).unwrap();
        std::fs::write(&path,b"m0del").unwrap();
        assert!(validate_installed(&files).is_err());
        assert_eq!(std::fs::read(&path).unwrap(),b"m0del");
    }

    #[test]
    fn downloads_verifies_and_stores_the_file() {
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let url = serve(data.clone(), true, false);
        let dir = tempfile::tempdir().unwrap();
        let spec = DownloadSpec { id: "t".into(), url, file_name: "modelo.bin".into(), sha256: Some(sha_of(&data)), fallback_urls: Vec::new(), archive: None };
        let download = start(spec, dir.path().to_path_buf());
        let DownloadEvent::Done(path) = wait(&download) else { panic!("debía terminar bien") };
        assert_eq!(std::fs::read(path).unwrap(), data);
        assert!(!dir.path().join("modelo.bin.part").exists(), "el parcial se renombra");
    }

    #[test]
    fn a_wrong_hash_is_reported_and_the_file_is_discarded() {
        let data = vec![7u8; 50_000];
        let url = serve(data, true, false);
        let dir = tempfile::tempdir().unwrap();
        let spec = DownloadSpec { id: "t".into(), url, file_name: "modelo.bin".into(), sha256: Some("00".repeat(32)), fallback_urls: Vec::new(), archive: None };
        let download = start(spec, dir.path().to_path_buf());
        let DownloadEvent::Failed(message) = wait(&download) else { panic!("debía fallar") };
        assert!(message.contains("SHA-256"), "{message}");
        assert!(!dir.path().join("modelo.bin").exists() && !dir.path().join("modelo.bin.part").exists());
    }

    #[test]
    fn a_partial_file_is_resumed_with_a_range_request() {
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 199) as u8).collect();
        let url = serve(data.clone(), true, false);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("modelo.bin.part"), &data[..80_000]).unwrap();
        let spec = DownloadSpec { id: "t".into(), url, file_name: "modelo.bin".into(), sha256: Some(sha_of(&data)), fallback_urls: Vec::new(), archive: None };
        let download = start(spec, dir.path().to_path_buf());
        let DownloadEvent::Done(path) = wait(&download) else { panic!("debía reanudar") };
        assert_eq!(std::fs::read(path).unwrap(), data, "el archivo queda completo y correcto");
    }

    #[test]
    fn a_server_without_ranges_restarts_from_zero() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 97) as u8).collect();
        let url = serve(data.clone(), false, false);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("modelo.bin.part"), b"basura previa").unwrap();
        let spec = DownloadSpec { id: "t".into(), url, file_name: "modelo.bin".into(), sha256: Some(sha_of(&data)), fallback_urls: Vec::new(), archive: None };
        let download = start(spec, dir.path().to_path_buf());
        let DownloadEvent::Done(path) = wait(&download) else { panic!("debía empezar de cero") };
        assert_eq!(std::fs::read(path).unwrap(), data);
    }

    #[test]
    fn cancelling_keeps_the_partial_file_and_says_so() {
        let data = vec![1u8; 400_000];
        let url = serve(data, true, true);
        let dir = tempfile::tempdir().unwrap();
        let spec = DownloadSpec { id: "t".into(), url, file_name: "modelo.bin".into(), sha256: None, fallback_urls: Vec::new(), archive: None };
        let download = start(spec, dir.path().to_path_buf());
        std::thread::sleep(Duration::from_millis(200));
        download.cancel();
        let DownloadEvent::Failed(message) = wait(&download) else { panic!("debía cancelarse") };
        assert!(message.contains("cancelada"), "{message}");
        assert!(dir.path().join("modelo.bin.part").exists());
    }

    #[test]
    fn an_unreachable_server_gives_a_readable_error() {
        let dir = tempfile::tempdir().unwrap();
        let spec = DownloadSpec { id: "t".into(), url: "http://127.0.0.1:1/modelo.bin".into(), file_name: "m.bin".into(), sha256: None, fallback_urls: Vec::new(), archive: None };
        let download = start(spec, dir.path().to_path_buf());
        let DownloadEvent::Failed(message) = wait(&download) else { panic!("debía fallar") };
        assert!(message.to_lowercase().contains("conectar") || message.to_lowercase().contains("red"), "{message}");
    }

    /// Real download (885 KiB) from Hugging Face: `cargo test -p snapcue --lib -- --ignored real_download`.
    #[test]
    #[ignore = "usa la red real"]
    fn real_download_of_the_vad_model_verifies_its_hash() {
        let dir = tempfile::tempdir().unwrap();
        let download = start(whisper_spec("vad").unwrap(), dir.path().to_path_buf());
        match wait(&download) {
            DownloadEvent::Done(path) => assert!(path.is_file() && std::fs::metadata(&path).unwrap().len() > 800_000),
            DownloadEvent::Failed(message) => panic!("{message}"),
            DownloadEvent::Progress(_) => unreachable!(),
        }
    }

    #[test]
    fn a_401_on_the_main_address_falls_back_to_the_next_one() {
        let data = vec![9u8; 40_000];
        let good = serve(data.clone(), true, false);
        // Server that always answers 401.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let bad = format!("http://{}/modelo.bin", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && !line.trim().is_empty() {
                    line.clear();
                }
                let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let spec = DownloadSpec { id: "t".into(), url: bad, file_name: "modelo.bin".into(), sha256: Some(sha_of(&data)), fallback_urls: vec![good], archive: None };
        let download = start(spec, dir.path().to_path_buf());
        let DownloadEvent::Done(path) = wait(&download) else { panic!("debía usar la dirección de respaldo") };
        assert_eq!(std::fs::read(path).unwrap(), data);
    }

    /// Real download of the `tiny` model (74 MiB) to check its fingerprint against the current repository.
    #[test]
    #[ignore = "usa la red real"]
    fn real_download_of_the_tiny_model_verifies_its_hash() {
        let dir = tempfile::tempdir().unwrap();
        let download = start(whisper_spec("tiny").unwrap(), dir.path().to_path_buf());
        let deadline = Instant::now() + Duration::from_secs(600);
        while Instant::now() < deadline {
            for event in download.poll() {
                match event {
                    DownloadEvent::Done(path) => return assert!(std::fs::metadata(path).unwrap().len() > 70_000_000),
                    DownloadEvent::Failed(message) => panic!("{message}"),
                    DownloadEvent::Progress(_) => {}
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("tiempo agotado");
    }

    #[test]
    fn known_models_have_a_url_a_hash_and_a_folder() {
        for key in ["tiny", "base", "small", "vad"] {
            let spec = whisper_spec(key).unwrap();
            assert!(spec.url.starts_with("https://huggingface.co/") && spec.sha256.as_deref().is_some_and(|h| h.len() == 64));
        }
        assert!(whisper_spec("desconocido").is_none());
        assert_eq!(human_bytes(1536 * 1024), "1.5 MiB");
    }

    #[test]
    fn sherpa_packages_are_multi_file_archives() {
        let spec = sherpa_spec("parakeet-tdt-0.6b-v3").expect("Parakeet en el catálogo");
        assert!(spec.url.starts_with("https://github.com/k2-fsa/sherpa-onnx/releases/"));
        assert_eq!(spec.sha256.as_deref().map(str::len), Some(64));
        let archive = spec.archive.expect("paquete tar.bz2");
        assert_eq!(archive.folder, "parakeet-tdt-0.6b-v3");
        assert_eq!(archive.strip_components, 1);
        assert!(archive.files.iter().any(|file| file.name == "tokens.txt"));
        assert!(sherpa_spec("whisper-base").is_none());
        assert!(sherpa_spec("no-existe").is_none());
    }

    #[test]
    fn an_archive_is_downloaded_extracted_and_verified() {
        let data: Vec<u8> = (0..120_000u32).map(|i| (i % 251) as u8).collect();
        let tokens = b"a\nb\n";
        let vocab = br#"{"a": 1}"#;
        let archive = tar_bz2(&[
            ("pkg/model.bin", &data),
            ("pkg/tokens.txt", tokens),
            ("pkg/tokenizer/vocab.json", vocab),
        ]);
        let url = serve(archive.clone(), true, false);
        let dir = tempfile::tempdir().unwrap();
        let spec = DownloadSpec {
            id: "archivo".into(),
            url,
            file_name: "modelo.tar.bz2".into(),
            sha256: Some(sha_of(&archive)),
            fallback_urls: Vec::new(),
            archive: Some(ArchiveSpec {
                folder: "modelo".into(),
                strip_components: 1,
                files: vec![
                    FileCheck { name: "model.bin".into(), size: data.len() as u64, sha256: sha_of(&data) },
                    FileCheck { name: "tokens.txt".into(), size: tokens.len() as u64, sha256: sha_of(tokens) },
                    FileCheck { name: "tokenizer/vocab.json".into(), size: vocab.len() as u64, sha256: sha_of(vocab) },
                ],
            }),
        };
        let download = start(spec, dir.path().to_path_buf());
        let DownloadEvent::Done(path) = wait(&download) else { panic!("debía extraer el paquete") };
        assert_eq!(path, dir.path().join("modelo"));
        assert_eq!(std::fs::read(path.join("model.bin")).unwrap(), data);
        assert_eq!(std::fs::read(path.join("tokens.txt")).unwrap(), tokens);
        assert_eq!(std::fs::read(path.join("tokenizer/vocab.json")).unwrap(), vocab);
        assert!(!dir.path().join("modelo.tar.bz2").exists(), "el paquete se borra tras extraer");
        assert!(!dir.path().join(".modelo.extracting").exists());
    }

    #[test]
    fn an_archive_with_a_wrong_file_hash_is_rejected_and_leaves_no_folder() {
        let data = vec![3u8; 4_000];
        let archive = tar_bz2(&[("pkg/model.bin", &data)]);
        let url = serve(archive.clone(), true, false);
        let dir = tempfile::tempdir().unwrap();
        let spec = DownloadSpec {
            id: "archivo".into(),
            url,
            file_name: "modelo.tar.bz2".into(),
            sha256: Some(sha_of(&archive)),
            fallback_urls: Vec::new(),
            archive: Some(ArchiveSpec {
                folder: "modelo".into(),
                strip_components: 1,
                files: vec![FileCheck { name: "model.bin".into(), size: data.len() as u64, sha256: "00".repeat(32) }],
            }),
        };
        let download = start(spec, dir.path().to_path_buf());
        let DownloadEvent::Failed(message) = wait(&download) else { panic!("debía fallar la verificación") };
        assert!(message.contains("SHA-256"), "{message}");
        assert!(!dir.path().join("modelo").exists());
        assert!(!dir.path().join(".modelo.extracting").exists());
    }
}
