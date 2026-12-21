//! Google Lens OCR engine in Rust.
//!
//! Functional parity with the reference `docs/reference/google_lens_engine.py`
//! (which uses `chrome-lens-py`): uploads the image to Google Lens's
//! **unofficial protobuf endpoint** (`v1/crupload`, the same one the
//! Chromium overlay uses) and returns text lines with their normalized geometry.
//!
//! Design:
//! - The protocol (request encoding and protobuf response decoding) lives
//!   isolated in [`proto`], with no third-party dependencies: a minimal
//!   *wire format* encoder/decoder that only knows the fields we use and
//!   **ignores unknown ones**, so it does not break if Google adds fields.
//! - [`LensClient`] uses real `reqwest`; the `endpoint` is configurable and the
//!   tests (and `snapcue --lens-selftest`) point at [`crate::mock_http`], a
//!   local server, so the full client is exercised —headers, protobuf,
//!   retries and errors— without calling Google or spending quota.
//! - No own key is required: by default it uses the same public Chromium
//!   client key used by free clients; it can be replaced with
//!   `LENS_API_KEY`. The endpoint is unofficial and may change without notice.
//!
//! The credential is not a user secret and is never logged.

use crate::cloud::RetryPolicy;
use snapcue_contracts::{t, tf, Cancellation, OcrItem, OcrResult};
use std::time::Duration;

/// Lens protobuf endpoint (the one the Chromium overlay uses).
pub const LENS_DEFAULT_ENDPOINT: &str = "https://lensfrontend-pa.googleapis.com/v1/crupload";
/// Public client key used by free Lens clients (it is not a
/// user secret; it can be replaced with `LENS_API_KEY`).
pub const LENS_DEFAULT_API_KEY: &str = "AIzaSyDr2UxVnv_U85AbhhY8XSHSIavUW0DC-sY";
/// User agent that imitates Chromium (the Lens server expects it).
pub const LENS_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// Lens engine error, with the category that decides retries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LensError {
    /// Missing or rejected key (400/401/403).
    Auth(String),
    /// Request limit (429).
    RateLimited(String),
    /// Other HTTP error.
    Http { status: u16, message: String },
    /// Network or timeout after exhausting retries.
    Network(String),
    /// Unreadable protobuf response.
    Decode(String),
    /// Cancelled by the requester.
    Cancelled,
}

impl std::fmt::Display for LensError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LensError::Auth(message) => write!(f, "{}", tf!("clave de Lens rechazada: {message}", message = message)),
            LensError::RateLimited(message) => {
                write!(f, "{}", tf!("Lens está limitando las peticiones: {message}", message = message))
            }
            LensError::Http { status, message } => write!(f, "Lens HTTP {status}: {message}"),
            LensError::Network(message) => write!(f, "{}", tf!("Lens, red: {message}", message = message)),
            LensError::Decode(message) => {
                write!(f, "{}", tf!("respuesta de Lens ilegible: {message}", message = message))
            }
            LensError::Cancelled => write!(f, "{}", t!("cancelado")),
        }
    }
}

impl std::error::Error for LensError {}

fn retryable(error: &LensError) -> bool {
    match error {
        LensError::RateLimited(_) | LensError::Network(_) => true,
        LensError::Http { status, .. } => *status >= 500,
        _ => false,
    }
}

/// Network message with the full cause chain (reqwest does not include it).
fn describe(error: &reqwest::Error) -> String {
    let mut message = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

/// Lens client configuration.
#[derive(Debug, Clone)]
pub struct LensConfig {
    /// Endpoint URL (defaults to [`LENS_DEFAULT_ENDPOINT`]).
    pub endpoint: String,
    /// Client key (defaults to [`LENS_DEFAULT_API_KEY`]).
    pub api_key: String,
    /// Language for OCR (BCP-47; empty = auto-detect).
    pub language: String,
    /// Client region (CLDR).
    pub region: String,
    /// Client time zone (CLDR).
    pub time_zone: String,
    /// Maximum time per request.
    pub timeout: Duration,
    /// Retry policy (429, 5xx and network).
    pub retry: RetryPolicy,
}

impl Default for LensConfig {
    fn default() -> Self {
        Self {
            endpoint: LENS_DEFAULT_ENDPOINT.to_owned(),
            api_key: LENS_DEFAULT_API_KEY.to_owned(),
            language: "en".to_owned(),
            region: "US".to_owned(),
            time_zone: "America/New_York".to_owned(),
            timeout: Duration::from_secs(60),
            retry: RetryPolicy::default(),
        }
    }
}

impl LensConfig {
    /// Configuration from the development environment variables
    /// (`LENS_ENDPOINT`, `LENS_API_KEY`, `LENS_LANGUAGE`) and defaults for the rest.
    pub fn from_environment() -> Self {
        let mut config = Self::default();
        if let Some(value) = env_non_empty("LENS_ENDPOINT") {
            config.endpoint = value;
        }
        if let Some(value) = env_non_empty("LENS_API_KEY") {
            config.api_key = value;
        }
        if let Some(value) = env_non_empty("LENS_LANGUAGE") {
            config.language = value;
        }
        config
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Google Lens OCR client.
pub struct LensClient {
    http: reqwest::blocking::Client,
    config: LensConfig,
}

impl LensClient {
    /// Builds the client with the given configuration.
    pub fn new(config: LensConfig) -> Self {
        let http = reqwest::blocking::Client::builder()
            .timeout(config.timeout)
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self { http, config }
    }

    /// Client with the environment configuration.
    pub fn from_environment() -> Self {
        Self::new(LensConfig::from_environment())
    }

    pub fn config(&self) -> &LensConfig {
        &self.config
    }

    /// Recognizes the text of an image (PNG/JPEG) and returns one line per
    /// text block with its geometry in pixels. If Lens finds no text,
    /// it returns an empty result (not an error).
    pub fn recognize(
        &self,
        image: &[u8],
        width: u32,
        height: u32,
        cancel: &Cancellation,
    ) -> Result<OcrResult, LensError> {
        if image.is_empty() {
            return Err(LensError::Decode(t!("imagen vacía")));
        }
        let payload = proto::encode_request(
            image,
            width,
            height,
            &self.config.language,
            &self.config.region,
            &self.config.time_zone,
            random_uuid(),
            now_usec(),
        );
        let body = self.post(&payload, cancel)?;
        proto::decode_result(&body, width, height)
    }

    fn post(&self, payload: &[u8], cancel: &Cancellation) -> Result<Vec<u8>, LensError> {
        let mut attempt: u32 = 0;
        loop {
            if cancel.check().is_err() {
                return Err(LensError::Cancelled);
            }
            let sent = self
                .http
                .post(&self.config.endpoint)
                .header("content-type", "application/x-protobuf")
                .header("x-goog-api-key", self.config.api_key.as_str())
                .header("user-agent", LENS_USER_AGENT)
                .body(payload.to_vec())
                .send();
            match sent {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let bytes = response
                        .bytes()
                        .map_err(|e| LensError::Network(describe(&e)))?;
                    if cancel.check().is_err() {
                        return Err(LensError::Cancelled);
                    }
                    if (200..300).contains(&status) {
                        return Ok(bytes.to_vec());
                    }
                    let message: String = String::from_utf8_lossy(&bytes)
                        .chars()
                        .take(300)
                        .collect();
                    let error = classify_error(status, message);
                    if retryable(&error) && attempt + 1 < self.config.retry.attempts {
                        attempt += 1;
                        std::thread::sleep(self.config.retry.delay * attempt);
                        continue;
                    }
                    return Err(error);
                }
                Err(e) => {
                    if attempt + 1 < self.config.retry.attempts {
                        attempt += 1;
                        std::thread::sleep(self.config.retry.delay * attempt);
                        continue;
                    }
                    return Err(LensError::Network(describe(&e)));
                }
            }
        }
    }
}

fn classify_error(status: u16, message: String) -> LensError {
    match status {
        400 | 401 | 403 => LensError::Auth(message),
        429 => LensError::RateLimited(message),
        _ => LensError::Http { status, message },
    }
}

fn now_usec() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_micros() as u64)
        .unwrap_or(0)
}

fn random_uuid() -> u64 {
    // No randomness dependency: the clock's nanoseconds are different
    // enough between requests and the server only requires session uniqueness.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(1);
    nanos | 1
}

/// Lens protobuf protocol: the fields we use, isolated from the rest.
///
/// The field numbers come from Chromium's public schema
/// (`third_party/lens_server_proto/*.proto`), which is what the endpoint speaks.
mod proto {
    use super::{LensError, OcrItem, OcrResult};
    use snapcue_contracts::t;

    // ── Writing (wire format) ───────────────────────────────────────────────

    fn varint(mut value: u64, out: &mut Vec<u8>) {
        while value >= 0x80 {
            out.push((value as u8) | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }

    fn tag(field: u32, wire: u32, out: &mut Vec<u8>) {
        varint(((field as u64) << 3) | wire as u64, out);
    }

    fn length_delimited(field: u32, data: &[u8], out: &mut Vec<u8>) {
        tag(field, 2, out);
        varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }

    fn string_field(field: u32, value: &str, out: &mut Vec<u8>) {
        length_delimited(field, value.as_bytes(), out);
    }

    fn uint_field(field: u32, value: u64, out: &mut Vec<u8>) {
        tag(field, 0, out);
        varint(value, out);
    }

    fn int_field(field: u32, value: i64, out: &mut Vec<u8>) {
        // int32/int64 encoded as varint (two's complement); we only use non-negative values.
        tag(field, 0, out);
        varint(value as u64, out);
    }

    fn float_field(field: u32, value: f32, out: &mut Vec<u8>) {
        tag(field, 5, out);
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn message_field(field: u32, message: &[u8], out: &mut Vec<u8>) {
        length_delimited(field, message, out);
    }

    /// Normalized rectangular box (0..1) as returned by Lens.
    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    pub(super) struct Rect {
        pub center_x: f32,
        pub center_y: f32,
        pub width: f32,
        pub height: f32,
    }

    /// Decoded word from the response (text, separator and box).
    #[derive(Debug, Clone, PartialEq)]
    pub(super) struct Word {
        pub text: String,
        pub separator: String,
        pub rect: Option<Rect>,
    }

    /// Decoded line (box and words).
    #[derive(Debug, Clone, PartialEq)]
    pub(super) struct Line {
        pub rect: Option<Rect>,
        pub words: Vec<Word>,
    }

    /// Builds the `LensOverlayServerRequest{objects_request}` request.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode_request(
        image: &[u8],
        width: u32,
        height: u32,
        language: &str,
        region: &str,
        time_zone: &str,
        uuid: u64,
        time_usec: u64,
    ) -> Vec<u8> {
        // LocaleContext { language = 1, region = 2, time_zone = 3 }
        let mut locale = Vec::new();
        if !language.is_empty() {
            string_field(1, language, &mut locale);
        }
        string_field(2, region, &mut locale);
        string_field(3, time_zone, &mut locale);

        // AppliedFilter { filter_type = 1 } with AUTO_FILTER = 7
        let mut filter = Vec::new();
        int_field(1, 7, &mut filter);
        let mut filters = Vec::new(); // AppliedFilters { filter = 1 (repeated) }
        message_field(1, &filter, &mut filters);

        // RenderingContext { rendering_environment = 2 } LENS_OVERLAY = 14
        let mut rendering = Vec::new();
        int_field(2, 14, &mut rendering);

        // LensOverlayClientContext { platform = 1 (WEB=3), surface = 2
        // (CHROMIUM=4), locale_context = 4, client_filters = 17,
        // rendering_context = 20 }
        let mut client = Vec::new();
        int_field(1, 3, &mut client);
        int_field(2, 4, &mut client);
        message_field(4, &locale, &mut client);
        message_field(17, &filters, &mut client);
        message_field(20, &rendering, &mut client);

        // LensOverlayRequestId { uuid = 1, sequence_id = 2, image_sequence_id
        // = 3, time_usec = 7 }
        let mut request_id = Vec::new();
        uint_field(1, uuid, &mut request_id);
        int_field(2, 1, &mut request_id);
        int_field(3, 1, &mut request_id);
        uint_field(7, time_usec, &mut request_id);

        // LensOverlayRequestContext { request_id = 3, client_context = 4 }
        let mut context = Vec::new();
        message_field(3, &request_id, &mut context);
        message_field(4, &client, &mut context);

        // ImagePayload { image_bytes = 1 }
        let mut payload = Vec::new();
        length_delimited(1, image, &mut payload);

        // ImageMetadata { width = 1, height = 2 }
        let mut metadata = Vec::new();
        int_field(1, width as i64, &mut metadata);
        int_field(2, height as i64, &mut metadata);

        // ImageData { payload = 1, image_metadata = 3 }
        let mut image_data = Vec::new();
        message_field(1, &payload, &mut image_data);
        message_field(3, &metadata, &mut image_data);

        // LensOverlayObjectsRequest { request_context = 1, image_data = 3 }
        let mut objects = Vec::new();
        message_field(1, &context, &mut objects);
        message_field(3, &image_data, &mut objects);

        // LensOverlayServerRequest { objects_request = 1 }
        let mut request = Vec::new();
        message_field(1, &objects, &mut request);
        request
    }

    // ── Reading (wire format) ───────────────────────────────────────────────

    #[allow(dead_code)]
    enum Value<'a> {
        Varint(u64),
        Fixed64(u64),
        Fixed32(u32),
        Bytes(&'a [u8]),
    }

    struct Reader<'a> {
        data: &'a [u8],
        pos: usize,
    }

    impl<'a> Reader<'a> {
        fn new(data: &'a [u8]) -> Self {
            Self { data, pos: 0 }
        }

        fn read_varint(&mut self) -> Result<u64, String> {
            let mut result: u64 = 0;
            let mut shift = 0;
            loop {
                let Some(byte) = self.data.get(self.pos).copied() else {
                    return Err("varint truncado".to_owned());
                };
                self.pos += 1;
                result |= ((byte & 0x7F) as u64) << shift;
                if byte & 0x80 == 0 {
                    return Ok(result);
                }
                shift += 7;
                if shift >= 64 {
                    return Err("varint demasiado largo".to_owned());
                }
            }
        }

        /// Next field `(number, value)` or `None` when the buffer is exhausted.
        fn next(&mut self) -> Result<Option<(u32, Value<'a>)>, String> {
            if self.pos >= self.data.len() {
                return Ok(None);
            }
            let key = self.read_varint()?;
            let field = (key >> 3) as u32;
            let wire = (key & 0x7) as u32;
            let value = match wire {
                0 => Value::Varint(self.read_varint()?),
                1 => {
                    let end = self.pos + 8;
                    if end > self.data.len() {
                        return Err("fixed64 truncado".to_owned());
                    }
                    let mut raw = [0u8; 8];
                    raw.copy_from_slice(&self.data[self.pos..end]);
                    self.pos = end;
                    Value::Fixed64(u64::from_le_bytes(raw))
                }
                2 => {
                    let length = self.read_varint()? as usize;
                    let end = self.pos + length;
                    if end > self.data.len() {
                        return Err("bytes truncados".to_owned());
                    }
                    let bytes = &self.data[self.pos..end];
                    self.pos = end;
                    Value::Bytes(bytes)
                }
                5 => {
                    let end = self.pos + 4;
                    if end > self.data.len() {
                        return Err("fixed32 truncado".to_owned());
                    }
                    let mut raw = [0u8; 4];
                    raw.copy_from_slice(&self.data[self.pos..end]);
                    self.pos = end;
                    Value::Fixed32(u32::from_le_bytes(raw))
                }
                other => return Err(format!("wire type no soportado: {other}")),
            };
            Ok(Some((field, value)))
        }
    }

    fn decode_center_box(data: &[u8]) -> Result<Rect, String> {
        let mut rect = Rect::default();
        let mut reader = Reader::new(data);
        while let Some((field, value)) = reader.next()? {
            if let Value::Fixed32(raw) = value {
                let number = f32::from_le_bytes(raw.to_le_bytes());
                match field {
                    1 => rect.center_x = number,
                    2 => rect.center_y = number,
                    3 => rect.width = number,
                    4 => rect.height = number,
                    _ => {}
                }
            }
        }
        Ok(rect)
    }

    fn decode_geometry(data: &[u8]) -> Result<Option<Rect>, String> {
        let mut reader = Reader::new(data);
        while let Some((field, value)) = reader.next()? {
            if field == 1 {
                if let Value::Bytes(box_bytes) = value {
                    return Ok(Some(decode_center_box(box_bytes)?));
                }
            }
        }
        Ok(None)
    }

    fn decode_word(data: &[u8]) -> Result<Word, String> {
        let mut word = Word {
            text: String::new(),
            separator: String::new(),
            rect: None,
        };
        let mut reader = Reader::new(data);
        while let Some((field, value)) = reader.next()? {
            match (field, value) {
                (2, Value::Bytes(bytes)) => word.text = String::from_utf8_lossy(bytes).into_owned(),
                (3, Value::Bytes(bytes)) => {
                    word.separator = String::from_utf8_lossy(bytes).into_owned()
                }
                (4, Value::Bytes(bytes)) => word.rect = decode_geometry(bytes)?,
                _ => {}
            }
        }
        Ok(word)
    }

    fn decode_line(data: &[u8]) -> Result<Line, String> {
        let mut line = Line {
            rect: None,
            words: Vec::new(),
        };
        let mut reader = Reader::new(data);
        while let Some((field, value)) = reader.next()? {
            match (field, value) {
                (1, Value::Bytes(bytes)) => line.words.push(decode_word(bytes)?),
                (2, Value::Bytes(bytes)) => line.rect = decode_geometry(bytes)?,
                _ => {}
            }
        }
        Ok(line)
    }

    fn decode_paragraph(data: &[u8]) -> Result<Vec<Line>, String> {
        let mut lines = Vec::new();
        let mut reader = Reader::new(data);
        while let Some((field, value)) = reader.next()? {
            if let (2, Value::Bytes(bytes)) = (field, value) {
                lines.push(decode_line(bytes)?);
            }
        }
        Ok(lines)
    }

    fn decode_text_layout(data: &[u8]) -> Result<Vec<Line>, String> {
        let mut lines = Vec::new();
        let mut reader = Reader::new(data);
        while let Some((field, value)) = reader.next()? {
            if let (1, Value::Bytes(bytes)) = (field, value) {
                lines.extend(decode_paragraph(bytes)?);
            }
        }
        Ok(lines)
    }

    /// Extracts the lines from `LensOverlayServerResponse{objects_response{text}}`.
    fn decode_lines(body: &[u8]) -> Result<Vec<Line>, LensError> {
        if body.is_empty() {
            return Err(LensError::Decode(t!("respuesta vacía")));
        }
        let mut reader = Reader::new(body);
        while let Some((field, value)) = reader
            .next()
            .map_err(|e| LensError::Decode(e))?
        {
            // objects_response = 2 → text = 3 → text_layout = 1 → paragraphs = 1
            if let (2, Value::Bytes(objects)) = (field, value) {
                let mut objects_reader = Reader::new(objects);
                while let Some((field, value)) = objects_reader
                    .next()
                    .map_err(|e| LensError::Decode(e))?
                {
                    if let (3, Value::Bytes(text)) = (field, value) {
                        let mut text_reader = Reader::new(text);
                        while let Some((field, value)) = text_reader
                            .next()
                            .map_err(|e| LensError::Decode(e))?
                        {
                            if let (1, Value::Bytes(layout)) = (field, value) {
                                return decode_text_layout(layout).map_err(LensError::Decode);
                            }
                        }
                    }
                }
            }
        }
        Ok(Vec::new())
    }

    /// Converts the decoded lines to `OcrResult`, replicating the
    /// reference: uses the line geometry (or a synthetic one if missing) and,
    /// when no line has a box, groups the words by vertical proximity
    /// (equivalent to `chrome-lens-py`'s `word_data`).
    pub(super) fn decode_result(
        body: &[u8],
        width: u32,
        height: u32,
    ) -> Result<OcrResult, LensError> {
        let lines = decode_lines(body)?;
        let has_line_geometry = lines.iter().any(|line| line.rect.is_some());
        let items = if has_line_geometry {
            lines_to_items(&lines, width, height)
        } else {
            let words: Vec<Word> = lines
                .iter()
                .flat_map(|line| line.words.iter().cloned())
                .collect();
            lines_from_words(&words, width, height)
        };
        Ok(OcrResult {
            items,
            width,
            height,
        })
    }

    fn item_from_rect(text: String, rect: Rect, width: u32, height: u32) -> OcrItem {
        let w = width as f32;
        let h = height as f32;
        let x1 = (rect.center_x - rect.width / 2.0) * w;
        let y1 = (rect.center_y - rect.height / 2.0) * h;
        let x2 = (rect.center_x + rect.width / 2.0) * w;
        let y2 = (rect.center_y + rect.height / 2.0) * h;
        OcrItem {
            text,
            confidence: 1.0,
            polygon: vec![[x1, y1], [x2, y1], [x2, y2], [x1, y2]],
            translation: None,
        }
    }

    fn join_words(words: &[Word]) -> String {
        let mut text = String::new();
        for word in words {
            text.push_str(&word.text);
            text.push_str(&word.separator);
        }
        text.trim().to_owned()
    }

    fn lines_to_items(lines: &[Line], width: u32, height: u32) -> Vec<OcrItem> {
        let count = lines.len();
        let mut items = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            let text = join_words(&line.words);
            if text.is_empty() {
                continue;
            }
            let rect = line.rect.unwrap_or(Rect {
                center_x: 0.5,
                center_y: (index as f32 + 0.5) / count as f32,
                width: 0.9,
                height: 0.8 / count as f32,
            });
            items.push(item_from_rect(text, rect, width, height));
        }
        items
    }

    /// Reference fallback (`_lines_from_words`): groups words by
    /// vertical proximity and merges their box.
    pub(super) fn lines_from_words(words: &[Word], width: u32, height: u32) -> Vec<OcrItem> {
        let mut placed: Vec<&Word> = words.iter().filter(|w| w.rect.is_some()).collect();
        if placed.is_empty() {
            return Vec::new();
        }
        placed.sort_by(|a, b| {
            let (ra, rb) = (a.rect.unwrap(), b.rect.unwrap());
            ra.center_y
                .partial_cmp(&rb.center_y)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    ra.center_x
                        .partial_cmp(&rb.center_x)
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
        });

        let mut groups: Vec<Vec<&Word>> = Vec::new();
        for word in placed {
            let cy = word.rect.unwrap().center_y;
            let mut assigned = false;
            for group in groups.iter_mut() {
                let avg = group
                    .iter()
                    .map(|w| w.rect.unwrap().center_y)
                    .sum::<f32>()
                    / group.len() as f32;
                if (cy - avg).abs() < 0.05 {
                    group.push(word);
                    assigned = true;
                    break;
                }
            }
            if !assigned {
                groups.push(vec![word]);
            }
        }

        let mut items = Vec::new();
        for group in groups {
            let text = group
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_owned();
            if text.is_empty() {
                continue;
            }
            let mut min_x = f32::MAX;
            let mut min_y = f32::MAX;
            let mut max_x = f32::MIN;
            let mut max_y = f32::MIN;
            for word in &group {
                let rect = word.rect.unwrap();
                min_x = min_x.min(rect.center_x - rect.width / 2.0);
                max_x = max_x.max(rect.center_x + rect.width / 2.0);
                min_y = min_y.min(rect.center_y - rect.height / 2.0);
                max_y = max_y.max(rect.center_y + rect.height / 2.0);
            }
            items.push(item_from_rect(
                text,
                Rect {
                    center_x: (min_x + max_x) / 2.0,
                    center_y: (min_y + max_y) / 2.0,
                    width: max_x - min_x,
                    height: max_y - min_y,
                },
                width,
                height,
            ));
        }
        items
    }

    // ── Response builders for tests and `self_test` ─────────────────────────

    /// Word of a test response.
    #[derive(Debug, Clone)]
    pub(super) struct WordSpec {
        pub text: String,
        pub separator: String,
        pub rect: Option<Rect>,
    }

    /// Line of a test response (box and words).
    #[derive(Debug, Clone)]
    pub(super) struct LineSpec {
        pub rect: Option<Rect>,
        pub words: Vec<WordSpec>,
    }

    fn encode_center_box(rect: Rect, out: &mut Vec<u8>) {
        float_field(1, rect.center_x, out);
        float_field(2, rect.center_y, out);
        float_field(3, rect.width, out);
        float_field(4, rect.height, out);
    }

    fn encode_geometry(rect: Rect, out: &mut Vec<u8>) {
        let mut box_bytes = Vec::new();
        encode_center_box(rect, &mut box_bytes);
        message_field(1, &box_bytes, out);
    }

    fn encode_word(word: &WordSpec, out: &mut Vec<u8>) {
        string_field(2, &word.text, out);
        if !word.separator.is_empty() {
            string_field(3, &word.separator, out);
        }
        if let Some(rect) = word.rect {
            let mut geometry = Vec::new();
            encode_geometry(rect, &mut geometry);
            message_field(4, &geometry, out);
        }
    }

    fn encode_line(line: &LineSpec, out: &mut Vec<u8>) {
        for word in &line.words {
            let mut word_bytes = Vec::new();
            encode_word(word, &mut word_bytes);
            message_field(1, &word_bytes, out);
        }
        if let Some(rect) = line.rect {
            let mut geometry = Vec::new();
            encode_geometry(rect, &mut geometry);
            message_field(2, &geometry, out);
        }
    }

    /// Encodes a `LensOverlayServerResponse` with a single
    /// `TextLayout` whose first paragraph contains the given lines.
    pub(super) fn encode_response(lines: &[LineSpec]) -> Vec<u8> {
        // Paragraph { lines = 2 (repeated), geometry = 3 }
        let mut paragraph = Vec::new();
        for line in lines {
            let mut line_bytes = Vec::new();
            encode_line(line, &mut line_bytes);
            message_field(2, &line_bytes, &mut paragraph);
        }

        // TextLayout { paragraphs = 1 (repeated) }
        let mut layout = Vec::new();
        message_field(1, &paragraph, &mut layout);

        // Text { text_layout = 1 }
        let mut text = Vec::new();
        message_field(1, &layout, &mut text);

        // LensOverlayObjectsResponse { text = 3 }
        let mut objects = Vec::new();
        message_field(3, &text, &mut objects);

        // LensOverlayServerResponse { objects_response = 2 }
        let mut response = Vec::new();
        message_field(2, &objects, &mut response);
        response
    }
}

/// Local verification without network: starts the mock server and exercises the
/// full Lens client (retry after 429 and response decoding).
/// Returns the report lines.
pub fn self_test() -> Result<Vec<String>, String> {
    use crate::mock_http::{MockResponse, MockServer};
    use proto::{LineSpec, Rect, WordSpec};

    let rect = |cx: f32, cy: f32, w: f32, h: f32| Rect {
        center_x: cx,
        center_y: cy,
        width: w,
        height: h,
    };
    let line = |text: &str, word_rect: Rect, line_rect: Rect| LineSpec {
        rect: Some(line_rect),
        words: vec![WordSpec {
            text: text.to_owned(),
            separator: String::new(),
            rect: Some(word_rect),
        }],
    };
    let response = proto::encode_response(&[
        line("你好", rect(0.5, 0.25, 0.4, 0.2), rect(0.5, 0.25, 0.4, 0.2)),
        line("世界", rect(0.5, 0.75, 0.4, 0.2), rect(0.5, 0.75, 0.4, 0.2)),
    ]);
    let server = MockServer::start(vec![
        MockResponse::bytes_status(429, Vec::new()),
        MockResponse::bytes(response),
    ])?;

    let config = LensConfig {
        endpoint: server.base_url(),
        api_key: "clave-selftest".to_owned(),
        retry: RetryPolicy {
            attempts: 2,
            delay: Duration::from_millis(10),
        },
        ..LensConfig::default()
    };
    let client = LensClient::new(config);
    let cancel = Cancellation::default();
    let result = client
        .recognize(b"png-de-prueba", 100, 50, &cancel)
        .map_err(|e| format!("lens: {e}"))?;
    if result.items.len() != 2 {
        return Err(format!(
            "lens: se esperaban 2 líneas y llegaron {}",
            result.items.len()
        ));
    }
    if result.items[0].text != "你好" || result.items[1].text != "世界" {
        return Err(format!("lens: textos inesperados: {:?}", result.items));
    }
    // The box 0.5,0.25 0.4x0.2 in 100x50 pixels → (30,7.5)-(70,17.5).
    let polygon = &result.items[0].polygon;
    let close = |a: f32, b: f32| (a - b).abs() < 1e-3;
    if !close(polygon[0][0], 30.0) || !close(polygon[0][1], 7.5) || !close(polygon[2][0], 70.0) || !close(polygon[2][1], 17.5) {
        return Err(format!("lens: geometría inesperada: {polygon:?}"));
    }
    let requests = server.request_count();
    if requests != 2 {
        return Err(format!(
            "lens: se esperaban 2 peticiones (429 y reintento) y hubo {requests}"
        ));
    }
    let first = server.requests();
    let last = first.last().cloned().ok_or("lens: sin peticiones")?;
    if last.header("x-goog-api-key") != Some("clave-selftest") {
        return Err("lens: falta la cabecera X-Goog-Api-Key".to_owned());
    }
    if last.header("content-type") != Some("application/x-protobuf") {
        return Err("lens: content-type inesperado".to_owned());
    }
    if last.body_bytes.is_empty() {
        return Err("lens: cuerpo protobuf vacío".to_owned());
    }
    let mut lines = Vec::new();
    lines.push(format!(
        "lens: {requests} peticiones (429 → reintento → 200); 2 líneas reconocidas con geometría"
    ));
    lines.push(format!(
        "lens: endpoint {} (servidor simulado local), cuerpo protobuf de {} bytes",
        server.base_url(),
        last.body_bytes.len()
    ));
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::proto::{encode_response, LineSpec, Rect, WordSpec};
    use super::*;
    use crate::mock_http::{MockResponse, MockServer};

    fn fast_retry() -> RetryPolicy {
        RetryPolicy {
            attempts: 3,
            delay: Duration::from_millis(10),
        }
    }

    fn rect(cx: f32, cy: f32, w: f32, h: f32) -> Rect {
        Rect {
            center_x: cx,
            center_y: cy,
            width: w,
            height: h,
        }
    }

    fn word(text: &str, separator: &str, geometry: Option<Rect>) -> WordSpec {
        WordSpec {
            text: text.to_owned(),
            separator: separator.to_owned(),
            rect: geometry,
        }
    }

    fn config_to(server: &MockServer) -> LensConfig {
        LensConfig {
            endpoint: server.base_url(),
            api_key: "clave".to_owned(),
            retry: fast_retry(),
            ..LensConfig::default()
        }
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-3,
            "se esperaba ~{expected} y llegó {actual}"
        );
    }

    #[test]
    fn encode_request_contains_image_and_client_context() {
        let body = proto::encode_request(
            b"PNG-BYTES",
            640,
            360,
            "ja",
            "ES",
            "Europe/Madrid",
            42,
            1_700_000_000_000_000,
        );
        // The image, language and time zone travel inside the nested
        // message (`LensOverlayServerRequest`).
        assert!(body.windows(9).any(|window| window == b"PNG-BYTES"));
        assert!(body.windows(6).any(|window| window == b"Europe"));
        assert!(body.windows(2).any(|window| window == b"ja"));
        // uuid = 42: field 1 of `LensOverlayRequestId` as varint (0x08, 0x2A).
        assert!(body.windows(2).any(|window| window == [0x08, 42]));
    }

    #[test]
    fn recognize_returns_lines_with_pixel_geometry() {
        let server = MockServer::start(vec![MockResponse::bytes(encode_response(&[
            LineSpec {
                rect: Some(rect(0.5, 0.25, 0.4, 0.2)),
                words: vec![word("hola", " ", Some(rect(0.5, 0.25, 0.4, 0.2)))],
            },
            LineSpec {
                rect: Some(rect(0.5, 0.75, 0.4, 0.2)),
                words: vec![word("mundo", "", Some(rect(0.5, 0.75, 0.4, 0.2)))],
            },
        ]))])
        .expect("mock");
        let client = LensClient::new(config_to(&server));
        let cancel = Cancellation::default();
        let result = client
            .recognize(b"png", 100, 50, &cancel)
            .expect("reconocer");
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0].text, "hola");
        assert_eq!(result.items[0].confidence, 1.0);
        assert_close(result.items[0].polygon[0][0], 30.0);
        assert_close(result.items[0].polygon[0][1], 7.5);
        assert_close(result.items[0].polygon[2][0], 70.0);
        assert_close(result.items[0].polygon[2][1], 17.5);
        assert_eq!(result.items[1].text, "mundo");
    }

    #[test]
    fn recognizes_multiple_words_joining_separators() {
        let server = MockServer::start(vec![MockResponse::bytes(encode_response(&[LineSpec {
            rect: Some(rect(0.5, 0.5, 0.9, 0.1)),
            words: vec![
                word("hello", " ", Some(rect(0.3, 0.5, 0.2, 0.1))),
                word("world", "", Some(rect(0.6, 0.5, 0.2, 0.1))),
            ],
        }]))])
        .expect("mock");
        let client = LensClient::new(config_to(&server));
        let result = client
            .recognize(b"png", 100, 100, &Cancellation::default())
            .expect("reconocer");
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].text, "hello world");
    }

    #[test]
    fn retries_rate_limit_then_succeeds() {
        let server = MockServer::start(vec![
            MockResponse::bytes_status(429, Vec::new()),
            MockResponse::bytes(encode_response(&[LineSpec {
                rect: Some(rect(0.5, 0.5, 0.4, 0.4)),
                words: vec![word("ok", "", Some(rect(0.5, 0.5, 0.4, 0.4)))],
            }])),
        ])
        .expect("mock");
        let client = LensClient::new(config_to(&server));
        let result = client
            .recognize(b"png", 10, 10, &Cancellation::default())
            .expect("tras reintento");
        assert_eq!(result.items[0].text, "ok");
        assert_eq!(server.request_count(), 2);
    }

    #[test]
    fn rejects_bad_key_without_retrying() {
        let server = MockServer::start(vec![MockResponse::bytes_status(403, Vec::new())]).expect("mock");
        let client = LensClient::new(config_to(&server));
        let error = client
            .recognize(b"png", 10, 10, &Cancellation::default())
            .expect_err("clave rechazada");
        assert!(matches!(error, LensError::Auth(_)), "{error}");
        assert_eq!(server.request_count(), 1, "sin reintentos para 403");
    }

    #[test]
    fn decodes_unknown_fields_without_failing() {
        // Response with an unknown field (number 9) before the known one: the
        // reader must ignore it and continue.
        let mut response = Vec::new();
        // field 9, wire 2, length 3, "abc"
        response.extend_from_slice(&[0x4A, 0x03, b'a', b'b', b'c']);
        response.extend_from_slice(&encode_response(&[LineSpec {
            rect: Some(rect(0.5, 0.5, 0.2, 0.2)),
            words: vec![word("x", "", Some(rect(0.5, 0.5, 0.2, 0.2)))],
        }]));
        let server = MockServer::start(vec![MockResponse::bytes(response)]).expect("mock");
        let client = LensClient::new(config_to(&server));
        let result = client
            .recognize(b"png", 10, 10, &Cancellation::default())
            .expect("con campos desconocidos");
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].text, "x");
    }

    #[test]
    fn empty_response_is_an_error_and_empty_layout_is_empty_result() {
        let server = MockServer::start(vec![
            MockResponse::bytes(Vec::new()),
            MockResponse::bytes(encode_response(&[])),
        ])
        .expect("mock");
        let client = LensClient::new(config_to(&server));
        let cancel = Cancellation::default();
        let error = client.recognize(b"png", 10, 10, &cancel).expect_err("vacío");
        assert!(matches!(error, LensError::Decode(_)), "{error}");
        let empty = client.recognize(b"png", 10, 10, &cancel).expect("layout vacío");
        assert!(empty.items.is_empty());
    }

    #[test]
    fn falls_back_to_grouping_words_when_line_geometry_is_missing() {
        // Two words whose lines have no box: reconstruction by
        // vertical proximity must group them into a single line.
        let server = MockServer::start(vec![MockResponse::bytes(encode_response(&[
            LineSpec {
                rect: None,
                words: vec![word("foo", "", Some(rect(0.2, 0.5, 0.1, 0.1)))],
            },
            LineSpec {
                rect: None,
                words: vec![word("bar", "", Some(rect(0.5, 0.52, 0.1, 0.1)))],
            },
        ]))])
        .expect("mock");
        let client = LensClient::new(config_to(&server));
        let result = client
            .recognize(b"png", 100, 100, &Cancellation::default())
            .expect("reconocer agrupando");
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].text, "foo bar");
        // Merged box: from 0.15 to 0.55 in x → 15 to 55 pixels.
        assert_close(result.items[0].polygon[0][0], 15.0);
        assert_close(result.items[0].polygon[2][0], 55.0);
    }

    #[test]
    fn self_test_exercises_the_client_against_the_local_server() {
        let lines = self_test().expect("verificación local");
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("lens"));
    }
}
