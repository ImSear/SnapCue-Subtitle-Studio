//! Minimal local HTTP server for tests and manual verification.
//!
//! It is not part of the application path: the cloud clients
//! ([`crate::cloud`]) point their `base_url` here in tests and thus the
//! full real client is exercised (headers, JSON, retries and errors)
//! without calling Google or DeepL. It is also used by
//! `snapcue --cloud-selftest` as a repeatable offline verification.

use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::Duration,
};

/// Request received by the server (method, path, headers and body).
#[derive(Debug, Clone)]
pub struct MockRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    /// Body as text (lossy if not UTF-8; see `body_bytes`).
    pub body: String,
    /// Lossless body (for binary payloads such as `application/x-protobuf`).
    pub body_bytes: Vec<u8>,
}

impl MockRequest {
    /// Header value (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Response the server will return (in order) to the requests.
#[derive(Debug, Clone)]
pub struct MockResponse {
    pub status: u16,
    /// Body as-is (may be binary, e.g. protobuf).
    pub body: Vec<u8>,
    pub content_type: String,
    /// Delay before responding (to test cancellation/retries).
    pub delay: Duration,
}

impl MockResponse {
    /// JSON response with status 200.
    pub fn json(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into().into_bytes(),
            content_type: "application/json".to_owned(),
            delay: Duration::ZERO,
        }
    }

    /// Response with explicit status and JSON body.
    pub fn status(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into().into_bytes(),
            content_type: "application/json".to_owned(),
            delay: Duration::ZERO,
        }
    }

    /// Binary response (`application/x-protobuf` by default) with status 200.
    pub fn bytes(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            body: body.into(),
            content_type: "application/x-protobuf".to_owned(),
            delay: Duration::ZERO,
        }
    }

    /// Binary response with explicit status.
    pub fn bytes_status(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            body: body.into(),
            content_type: "application/x-protobuf".to_owned(),
            delay: Duration::ZERO,
        }
    }

    /// Same as the previous one, with a delay before responding.
    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

/// Local server on an ephemeral port; returns the scripted responses in
/// order and records all requests.
pub struct MockServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<MockRequest>>>,
    script: Arc<Mutex<VecDeque<MockResponse>>>,
    shutdown: Arc<AtomicBool>,
    events: Arc<Mutex<Vec<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl MockServer {
    /// Starts the server with an initial script of responses.
    pub fn start(script: Vec<MockResponse>) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("mock http: no se pudo escuchar: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("mock http: sin dirección: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("mock http: nonblocking: {e}"))?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(Mutex::new(VecDeque::from(script)));
        let shutdown = Arc::new(AtomicBool::new(false));
        let events = Arc::new(Mutex::new(Vec::new()));
        let thread = {
            let requests = Arc::clone(&requests);
            let script = Arc::clone(&script);
            let shutdown = Arc::clone(&shutdown);
            let events = Arc::clone(&events);
            std::thread::Builder::new()
                .name("snapcue-mock-http".to_owned())
                .spawn(move || {
                    while !shutdown.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                if shutdown.load(Ordering::Relaxed) {
                                    break;
                                }
                                // A connection may carry several requests
                                // (keep-alive); it is served in its own thread.
                                let connection_requests = Arc::clone(&requests);
                                let connection_script = Arc::clone(&script);
                                let connection_shutdown = Arc::clone(&shutdown);
                                let connection_events = Arc::clone(&events);
                                let _ = std::thread::Builder::new()
                                    .name("snapcue-mock-conn".to_owned())
                                    .spawn(move || {
                                        serve_connection(
                                            stream,
                                            connection_requests,
                                            connection_script,
                                            connection_shutdown,
                                            connection_events,
                                        );
                                    });
                            }
                            Err(e) => {
                                // On Windows `accept` can fail
                                // transiently (e.g. WSAECONNRESET if the
                                // client aborted before being accepted, or
                                // WSAENOBUFS under load); it must never kill
                                // the server: it is retried.
                                events
                                    .lock()
                                    .unwrap()
                                    .push(format!("accept err: {e}"));
                                std::thread::sleep(Duration::from_millis(2));
                            }
                        }
                    }
                    events.lock().unwrap().push("listener exit".to_owned());
                })
                .map_err(|e| format!("mock http: sin hilo: {e}"))?
        };
        Ok(Self {
            addr,
            requests,
            script,
            shutdown,
            events,
            thread: Some(thread),
        })
    }

    /// Base URL to configure the client (`http://127.0.0.1:port`).
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Adds a response to the end of the script.
    pub fn push(&self, response: MockResponse) {
        self.script.lock().unwrap().push_back(response);
    }

    /// Requests received so far.
    pub fn requests(&self) -> Vec<MockRequest> {
        self.requests.lock().unwrap().clone()
    }

    /// How many requests have been received.
    pub fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    /// Internal events (accept, read, write) for diagnostics.
    pub fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        // Wakes the non-blocking `accept` with a test connection.
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve_connection(
    mut stream: TcpStream,
    requests: Arc<Mutex<Vec<MockRequest>>>,
    script: Arc<Mutex<VecDeque<MockResponse>>>,
    shutdown: Arc<AtomicBool>,
    events: Arc<Mutex<Vec<String>>>,
) {
    // Keep-alive: the same connection can carry several requests (reqwest
    // reuses the pool). A premature close caused intermittent network
    // failures in the client.
    //
    // The accepted socket inherits the listener's non-blocking mode on
    // Windows: it must be switched back to blocking (with a timeout) or the
    // reads would fail with WSAEWOULDBLOCK before the request arrives.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    while !shutdown.load(Ordering::Relaxed) {
        let request = match read_request(&mut stream) {
            Ok(request) => request,
            Err(reason) => {
                note(&events, format!("fin de conexión: {reason}"));
                break;
            }
        };
        note(&events, format!("{} {}", request.method, request.path));
        requests.lock().unwrap().push(request);
        let response = script
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| MockResponse::status(500, "mock sin respuestas"));
        if !response.delay.is_zero() {
            std::thread::sleep(response.delay);
        }
        if let Err(e) = write_response(&mut stream, &response) {
            note(&events, format!("error al escribir: {e}"));
            break;
        }
    }
    note(&events, "conexión cerrada".to_owned());
}

fn note(events: &Mutex<Vec<String>>, message: String) {
    events.lock().unwrap().push(message);
}

fn read_request(stream: &mut TcpStream) -> Result<MockRequest, String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream
            .read(&mut chunk)
            .map_err(|e| format!("error de lectura: {e}"))?;
        if read == 0 {
            return Err("el cliente cerró".to_owned());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = find_headers_end(&buffer) {
            let headers_text = String::from_utf8_lossy(&buffer[..end]).to_string();
            let length = content_length(&headers_text).unwrap_or(0);
            let body_start = end + 4;
            while buffer.len() < body_start + length {
                let read = stream
                    .read(&mut chunk)
                    .map_err(|e| format!("error de lectura del cuerpo: {e}"))?;
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            let body_end = (body_start + length).min(buffer.len());
            let body_bytes = buffer[body_start..body_end].to_vec();
            let body = String::from_utf8_lossy(&body_bytes).to_string();
            let mut lines = headers_text.lines();
            let request_line = lines.next().unwrap_or_default();
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let path = parts.next().unwrap_or_default().to_owned();
            let headers = lines
                .filter_map(|line| {
                    line.split_once(':')
                        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
                })
                .collect();
            return Ok(MockRequest {
                method,
                path,
                headers,
                body,
                body_bytes,
            });
        }
        if buffer.len() > 1 << 20 {
            return Err("petición demasiado grande".to_owned());
        }
    }
}

fn find_headers_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

fn content_length(headers: &str) -> Option<usize> {
    headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        if key.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse().ok()
        } else {
            None
        }
    })
}

fn write_response(stream: &mut TcpStream, response: &MockResponse) -> std::io::Result<()> {
    let reason = match response.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\r\n",
        response.status,
        reason,
        response.content_type,
        response.body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&response.body)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Full cause chain (reqwest only shows the first one).
    fn chain(error: &reqwest::Error) -> String {
        let mut message = error.to_string();
        let mut source = std::error::Error::source(error);
        while let Some(cause) = source {
            message.push_str(": ");
            message.push_str(&cause.to_string());
            source = cause.source();
        }
        message
    }

    #[test]
    fn serves_scripted_responses_and_records_requests() {
        let server = MockServer::start(vec![MockResponse::json(r#"{"ok":true}"#)]).expect("mock");
        let response = reqwest::blocking::Client::new()
            .post(format!("{}/ruta?x=1", server.base_url()))
            .header("x-prueba", "valor")
            .body("hola")
            .send()
            .unwrap_or_else(|error| {
                panic!(
                    "petición: {}\neventos: {:?}",
                    chain(&error),
                    server.events()
                )
            });
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(response.text().expect("cuerpo"), r#"{"ok":true}"#);
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/ruta?x=1");
        assert_eq!(requests[0].header("x-prueba"), Some("valor"));
        assert_eq!(requests[0].body, "hola");
    }
}
