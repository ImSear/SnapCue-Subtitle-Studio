//! One running SnapCue receives files opened later, instead of a second window.
//!
//! On Windows the first process holds a named mutex and listens on `127.0.0.1`
//! with an ephemeral port written to a per-user file. A later process sends the
//! paths and exits. The protocol itself (length-prefixed UTF-8 paths) is
//! covered without a window. Other systems start a normal window.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Mutex;
use std::time::Duration;

/// Named mutex for the installed application. Tests pass their own name.
pub const MUTEX_NAME: &str = "Local\\SnapCueSingleInstance";

const MAX_PATH_BYTES: usize = 64 * 1024;
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// What the first process keeps alive for the whole run.
pub struct Primary {
    /// Batches of paths from later launches. An empty batch means "come to the front".
    pub inbox: Receiver<Vec<PathBuf>>,
    listener: Option<Listener>,
    #[cfg(windows)]
    _mutex: Option<MutexHandle>,
}

enum RoleInner {
    Primary(Primary),
    Secondary,
}

/// Result of trying to become the running instance.
pub enum Role {
    Primary(Primary),
    Secondary,
}

/// Names and files for one claim. Tests use a private mutex and a temporary port file.
pub struct ClaimConfig {
    pub mutex_name: String,
    pub port_file: PathBuf,
    pub paths: Vec<PathBuf>,
}

/// `%APPDATA%/SnapCue/instance.port`, or a file under the temp directory when AppData is missing.
pub fn default_port_file() -> PathBuf {
    snapcue_platform::paths::config_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("SnapCue"))
        .join("instance.port")
}

static INSTALLED: Mutex<Option<Primary>> = Mutex::new(None);

/// Keeps `primary` alive and exposes its inbox to the window (once).
pub fn install(primary: Primary) {
    if let Ok(mut slot) = INSTALLED.lock() {
        *slot = Some(primary);
    }
}

/// Inbox installed by [`install`], if nobody has taken it yet.
pub fn take_inbox() -> Option<Receiver<Vec<PathBuf>>> {
    let primary = INSTALLED.lock().ok().and_then(|mut slot| slot.take())?;
    // The listener and the mutex must outlive the window. Leak them on purpose:
    // dropping here would close the port while the process is still the primary.
    let Primary {
        inbox,
        listener,
        #[cfg(windows)]
        _mutex,
    } = primary;
    std::mem::forget(listener);
    #[cfg(windows)]
    std::mem::forget(_mutex);
    Some(inbox)
}

/// Becomes the primary, or forwards `config.paths` to the one already running.
pub fn claim(config: ClaimConfig) -> Role {
    match claim_inner(config) {
        RoleInner::Primary(primary) => Role::Primary(primary),
        RoleInner::Secondary => Role::Secondary,
    }
}

fn claim_inner(config: ClaimConfig) -> RoleInner {
    #[cfg(not(windows))]
    {
        let _ = config;
        return RoleInner::Primary(Primary {
            inbox: disconnected_inbox(),
            listener: None,
        });
    }
    #[cfg(windows)]
    {
        match claim_mutex(&config.mutex_name) {
            MutexClaim::Owned(handle) => match listen(&config.port_file) {
                Ok((listener, inbox)) => RoleInner::Primary(Primary {
                    inbox,
                    listener: Some(listener),
                    _mutex: Some(handle),
                }),
                Err(error) => {
                    eprintln!("snapcue: single-instance port was not opened ({error})");
                    RoleInner::Primary(Primary {
                        inbox: disconnected_inbox(),
                        listener: None,
                        _mutex: Some(handle),
                    })
                }
            },
            MutexClaim::Busy => {
                if !forward_with_retry(&config.port_file, &config.paths) {
                    eprintln!(
                        "snapcue: SnapCue is already running and did not accept {}",
                        config
                            .paths
                            .iter()
                            .map(|path| path.display().to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                RoleInner::Secondary
            }
        }
    }
}

fn disconnected_inbox() -> Receiver<Vec<PathBuf>> {
    let (tx, rx) = mpsc::channel();
    drop(tx);
    rx
}

fn forward_with_retry(port_file: &Path, paths: &[PathBuf]) -> bool {
    for attempt in 0..40 {
        if forward(port_file, paths) {
            return true;
        }
        if attempt + 1 < 40 {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    false
}

fn forward(port_file: &Path, paths: &[PathBuf]) -> bool {
    let Ok(text) = std::fs::read_to_string(port_file) else {
        return false;
    };
    let Ok(port) = text.trim().parse::<u16>() else {
        return false;
    };
    send_paths(port, paths).is_ok()
}

struct Listener {
    shutdown: std::sync::Arc<AtomicBool>,
    port: u16,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Ok(stream) = TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], self.port)),
            Duration::from_millis(200),
        ) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

/// Binds `127.0.0.1` on an ephemeral port and writes that port to `port_file`.
fn listen(port_file: &Path) -> std::io::Result<(Listener, Receiver<Vec<PathBuf>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    if let Some(parent) = port_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(port_file, port.to_string())?;
    let (tx, rx) = mpsc::channel();
    let shutdown = std::sync::Arc::new(AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&shutdown);
    let join = std::thread::Builder::new()
        .name("snapcue-instance".to_owned())
        .spawn(move || serve(listener, tx, flag))
        .ok();
    Ok((
        Listener {
            shutdown,
            port,
            join,
        },
        rx,
    ))
}

fn serve(listener: TcpListener, tx: mpsc::Sender<Vec<PathBuf>>, shutdown: std::sync::Arc<AtomicBool>) {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                loop {
                    if buf.len() > MAX_MESSAGE_BYTES {
                        break;
                    }
                    match stream.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        Err(_) => break,
                    }
                    if message_complete(&buf) {
                        break;
                    }
                }
                if tx.send(decode_paths(&buf)).is_err() {
                    break;
                }
                // The window may be idle (nothing to draw): it has to notice the forwarded files now.
                snapcue_contracts::wake::wake();
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

/// Sends `paths` to a listener on `127.0.0.1:port`. An empty list still notifies it.
pub fn send_paths(port: u16, paths: &[PathBuf]) -> std::io::Result<()> {
    let mut stream = TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(500),
    )?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(&encode_paths(paths))?;
    stream.shutdown(std::net::Shutdown::Write)?;
    Ok(())
}

/// Length-prefixed UTF-8 paths, finished by a zero length.
pub fn encode_paths(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    for path in paths {
        let text = path.to_string_lossy();
        let bytes = text.as_bytes();
        if bytes.len() > MAX_PATH_BYTES {
            continue;
        }
        let len = u32::try_from(bytes.len()).unwrap_or(0);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&bytes[..len as usize]);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

/// Paths from [`encode_paths`]. A truncated buffer yields whatever was complete.
pub fn decode_paths(mut bytes: &[u8]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    while bytes.len() >= 4 {
        let len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        bytes = &bytes[4..];
        if len == 0 {
            break;
        }
        if len > MAX_PATH_BYTES || bytes.len() < len {
            break;
        }
        let (chunk, rest) = bytes.split_at(len);
        bytes = rest;
        if let Ok(text) = std::str::from_utf8(chunk) {
            paths.push(PathBuf::from(text));
        }
    }
    paths
}

fn message_complete(buf: &[u8]) -> bool {
    let mut rest = buf;
    while rest.len() >= 4 {
        let len = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        rest = &rest[4..];
        if len == 0 {
            return true;
        }
        if len > MAX_PATH_BYTES || rest.len() < len {
            return false;
        }
        rest = &rest[len..];
    }
    false
}

#[cfg(windows)]
struct MutexHandle(*mut core::ffi::c_void);

#[cfg(windows)]
unsafe impl Send for MutexHandle {}

#[cfg(windows)]
impl Drop for MutexHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
enum MutexClaim {
    Owned(MutexHandle),
    Busy,
}

#[cfg(windows)]
fn claim_mutex(name: &str) -> MutexClaim {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = std::ffi::OsStr::new(name).encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: CreateMutexW takes a null security descriptor and a wide name we own.
    let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, wide.as_ptr()) };
    if handle.is_null() {
        return MutexClaim::Owned(MutexHandle(std::ptr::null_mut()));
    }
    let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already {
        unsafe { CloseHandle(handle) };
        MutexClaim::Busy
    } else {
        MutexClaim::Owned(MutexHandle(handle))
    }
}

#[cfg(windows)]
const ERROR_ALREADY_EXISTS: u32 = 183;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateMutexW(attrs: *mut core::ffi::c_void, initial_owner: i32, name: *const u16) -> *mut core::ffi::c_void;
    fn GetLastError() -> u32;
    fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_port_protocol_roundtrips_paths_including_an_empty_notice() {
        let dir = tempfile::tempdir().unwrap();
        let port_file = dir.path().join("instance.port");
        let (listener, inbox) = listen(&port_file).unwrap();
        let port: u16 = std::fs::read_to_string(&port_file).unwrap().trim().parse().unwrap();
        let paths = vec![
            PathBuf::from("episode.ass"),
            dir.path().join("clip.mkv"),
        ];
        send_paths(port, &paths).unwrap();
        let got = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got, paths);
        send_paths(port, &[]).unwrap();
        let got = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(got.is_empty());
        drop(listener);
    }

    #[test]
    fn a_truncated_message_does_not_invent_a_path() {
        let bytes = encode_paths(&[PathBuf::from("ok.ass"), PathBuf::from("cut.srt")]);
        // Drop the terminator and the tail of the second path, so only the first one is complete.
        let got = decode_paths(&bytes[..bytes.len() - 6]);
        assert_eq!(got, vec![PathBuf::from("ok.ass")]);
    }

    #[cfg(windows)]
    #[test]
    fn a_second_claim_hands_the_paths_to_the_first_and_stays_out() {
        let dir = tempfile::tempdir().unwrap();
        let port_file = dir.path().join("instance.port");
        let mutex_name = format!(
            "Local\\SnapCueSingleInstanceTest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let primary = claim(ClaimConfig {
            mutex_name: mutex_name.clone(),
            port_file: port_file.clone(),
            paths: Vec::new(),
        });
        let Role::Primary(primary) = primary else {
            panic!("the first claim must own the instance");
        };
        let file = dir.path().join("later.ass");
        let second = claim(ClaimConfig {
            mutex_name,
            port_file,
            paths: vec![file.clone()],
        });
        assert!(matches!(second, Role::Secondary));
        let got = primary.inbox.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(got, vec![file]);
    }
}
