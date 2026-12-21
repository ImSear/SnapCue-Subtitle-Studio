//! Real cloud clients: Gemini (posters: Chinese + translation) and DeepL
//! (translation), with a job queue, cancellation, retries and progress.
//!
//! - The transport is real `reqwest`; the `base_url` is configurable and the
//!   tests (and `snapcue --cloud-selftest`) point at [`crate::mock_http`],
//!   a local server: the full client is exercised —headers, JSON,
//!   retries, model fallback and errors— without calling Google or DeepL.
//! - The keys live in the Windows credential store
//!   (`snapcue_platform::secrets`) or, for development, in `GEMINI_API_KEY` /
//!   `DEEPL_API_KEY`. They are never written to logs or the repository.

use crate::gemini::{parse_fixed_terms, FixedTerms};
use base64::Engine;
use snapcue_contracts::{t, tf, Cancellation};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};

/// Gemini base URL (production).
pub const GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";
/// DeepL URL (free plan).
pub const DEEPL_FREE_URL: &str = "https://api-free.deepl.com/v2/translate";
/// Default Gemini model.
pub const GEMINI_DEFAULT_MODEL: &str = "gemini-2.5-flash";
/// Fallback models if the primary one no longer exists.
pub const GEMINI_FALLBACK_MODELS: &[&str] = &["gemini-2.0-flash", "gemini-1.5-flash"];
/// Gemini key credential in the Windows store.
pub const GEMINI_SECRET: &str = "snapcue/gemini-api-key";
/// DeepL key credential in the Windows store.
pub const DEEPL_SECRET: &str = "snapcue/deepl-api-key";

/// Default prompt (SearOCR's): asks for Chinese text + Spanish translation
/// in the format understood by [`parse_fixed_terms`].
pub const DEFAULT_GEMINI_PROMPT: &str = "Task: Siguiendo este formato revisa detalladamente los caracteres que salen en la imagen\nNúmero de imagen:\nVersión Solo China con formato:\nTexto en chino de la imagen \\N{\\fs40} Texto adicional en chino (si lo hay, si no lo hay solo deja el texto anterior a \\N)\nTraducción:\nTraducción al español del texto chino \\N{\\fs40} Traducción al español del texto adicional (si lo hay, si no lo hay solo deja el texto anterior a \\N)";

/// Cloud error with the category that decides retries and fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudError {
    /// Missing or rejected key (401/403).
    Auth(String),
    /// Quota exhausted (429).
    Quota(String),
    /// The model does not exist or is retired (404/400 with «model»).
    ModelUnavailable(String),
    /// Unreadable or empty response.
    Parse(String),
    /// Network or timeout after exhausting retries.
    Network(String),
    /// Cancelled by the requester.
    Cancelled,
    /// Other HTTP error.
    Http { status: u16, message: String },
}

impl std::fmt::Display for CloudError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CloudError::Auth(message) => write!(f, "{}", tf!("clave rechazada: {message}", message = message)),
            CloudError::Quota(message) => write!(f, "{}", tf!("cuota agotada: {message}", message = message)),
            CloudError::ModelUnavailable(message) => {
                write!(f, "{}", tf!("modelo no disponible: {message}", message = message))
            }
            CloudError::Parse(message) => write!(f, "{}", tf!("respuesta ilegible: {message}", message = message)),
            CloudError::Network(message) => write!(f, "{}", tf!("red: {message}", message = message)),
            CloudError::Cancelled => write!(f, "{}", t!("cancelado")),
            CloudError::Http { status, message } => write!(f, "HTTP {status}: {message}"),
        }
    }
}

impl std::error::Error for CloudError {}

fn retryable(error: &CloudError) -> bool {
    match error {
        CloudError::Quota(_) | CloudError::Network(_) => true,
        CloudError::Http { status, .. } => *status >= 500,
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

/// Retry policy (quota, 5xx and network failures).
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub attempts: u32,
    pub delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: 3,
            delay: Duration::from_millis(800),
        }
    }
}

/// Reads a key from the Windows credential store or the environment.
fn secret_or_env(secret: &str, env: &str) -> Option<String> {
    if let Ok(Some(value)) = snapcue_platform::secrets::read_secret(secret) {
        let value = value.trim().to_owned();
        if !value.is_empty() {
            return Some(value);
        }
    }
    std::env::var(env)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Configured Gemini key (Windows store or `GEMINI_API_KEY`).
pub fn gemini_key() -> Option<String> {
    secret_or_env(GEMINI_SECRET, "GEMINI_API_KEY")
}

/// Configured DeepL key (Windows store or `DEEPL_API_KEY`).
pub fn deepl_key() -> Option<String> {
    secret_or_env(DEEPL_SECRET, "DEEPL_API_KEY")
}

/// Gemini client for posters (image → Chinese text + translation).
pub struct GeminiClient {
    client: reqwest::blocking::Client,
    base_url: String,
    api_key: String,
    models: Vec<String>,
    retry: RetryPolicy,
}

impl GeminiClient {
    /// Creates the client; an empty or missing `model` uses the default model and
    /// adds the fallbacks in case the primary one no longer exists.
    pub fn new(api_key: impl Into<String>, base_url: impl Into<String>, model: Option<&str>) -> Self {
        let mut models = Vec::new();
        if let Some(model) = model {
            let model = model.trim();
            if !model.is_empty() {
                models.push(model.to_owned());
            }
        }
        if models.is_empty() {
            models.push(GEMINI_DEFAULT_MODEL.to_owned());
        }
        for fallback in GEMINI_FALLBACK_MODELS {
            if !models.iter().any(|model| model == fallback) {
                models.push((*fallback).to_owned());
            }
        }
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
            models,
            retry: RetryPolicy::default(),
        }
    }

    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// Models it will try, in order.
    pub fn models(&self) -> &[String] {
        &self.models
    }

    /// Analyzes a PNG image: returns the Chinese text and its translation.
    /// If the primary model does not exist, it tries the fallbacks.
    pub fn analyze_png(
        &self,
        png: &[u8],
        prompt: &str,
        cancel: &Cancellation,
    ) -> Result<FixedTerms, CloudError> {
        let mut last: Option<CloudError> = None;
        for model in &self.models {
            match self.analyze_with_model(model, png, prompt, cancel) {
                Ok(terms) => return Ok(terms),
                Err(error @ CloudError::ModelUnavailable(_)) => last = Some(error),
                Err(error) => return Err(error),
            }
        }
        Err(last.unwrap_or_else(|| {
            CloudError::ModelUnavailable(t!("sin modelos de Gemini disponibles"))
        }))
    }

    fn analyze_with_model(
        &self,
        model: &str,
        png: &[u8],
        prompt: &str,
        cancel: &Cancellation,
    ) -> Result<FixedTerms, CloudError> {
        let url = format!(
            "{}/v1beta/models/{}:generateContent",
            self.base_url, model
        );
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        let body = serde_json::json!({
            "contents": [{
                "parts": [
                    {"text": prompt},
                    {"inline_data": {"mime_type": "image/png", "data": data}}
                ]
            }],
            "generationConfig": {"temperature": 0.1}
        });
        let value = self.post_json(&url, &body, cancel)?;
        let text = gemini_text(&value)?;
        let terms = parse_fixed_terms(&text);
        if terms.chinese.is_empty() && terms.translation.is_empty() {
            return Err(CloudError::Parse(
                t!("la respuesta no traía texto chino ni traducción"),
            ));
        }
        Ok(terms)
    }

    fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
        cancel: &Cancellation,
    ) -> Result<serde_json::Value, CloudError> {
        let mut attempt: u32 = 0;
        loop {
            if cancel.check().is_err() {
                return Err(CloudError::Cancelled);
            }
            let sent = self
                .client
                .post(url)
                .header("x-goog-api-key", self.api_key.as_str())
                .json(body)
                .send();
            match sent {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let text = response.text().unwrap_or_default();
                    if cancel.check().is_err() {
                        return Err(CloudError::Cancelled);
                    }
                    if (200..300).contains(&status) {
                        return serde_json::from_str(&text)
                            .map_err(|e| CloudError::Parse(tf!("JSON ilegible: {e}", e = e)));
                    }
                    let error = classify_error(status, &text);
                    if retryable(&error) && attempt + 1 < self.retry.attempts {
                        attempt += 1;
                        std::thread::sleep(self.retry.delay * attempt);
                        continue;
                    }
                    return Err(error);
                }
                Err(e) => {
                    if attempt + 1 < self.retry.attempts {
                        attempt += 1;
                        std::thread::sleep(self.retry.delay * attempt);
                        continue;
                    }
                    return Err(CloudError::Network(describe(&e)));
                }
            }
        }
    }
}

/// DeepL client (text translation).
pub struct DeepLClient {
    client: reqwest::blocking::Client,
    url: String,
    api_key: String,
    retry: RetryPolicy,
}

impl DeepLClient {
    pub fn new(api_key: impl Into<String>, url: impl Into<String>) -> Self {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new());
        Self {
            client,
            url: url.into(),
            api_key: api_key.into(),
            retry: RetryPolicy::default(),
        }
    }

    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// Translates `texts` into the `target` language (e.g. `ES`). Returns `None` for
    /// texts that DeepL detects are already in the target language or are empty.
    pub fn translate(
        &self,
        texts: &[String],
        target: &str,
        cancel: &Cancellation,
    ) -> Result<Vec<Option<String>>, CloudError> {
        let target = target.trim().to_uppercase();
        let payload: Vec<(usize, &String)> = texts
            .iter()
            .enumerate()
            .filter(|(_, text)| !text.trim().is_empty())
            .collect();
        if payload.is_empty() {
            return Ok(vec![None; texts.len()]);
        }
        let mut body = format!("target_lang={}", urlencode(&target));
        for (_, text) in &payload {
            body.push_str("&text=");
            body.push_str(&urlencode(text));
        }
        let value = self.post_form(&body, cancel)?;
        let translations = value
            .get("translations")
            .and_then(|list| list.as_array())
            .ok_or_else(|| CloudError::Parse(t!("respuesta sin translations")))?;
        let mut result = vec![None; texts.len()];
        for (position, item) in translations.iter().enumerate() {
            let Some((original, _)) = payload.get(position) else {
                break;
            };
            let detected = item
                .get("detected_source_language")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            let text = item.get("text").and_then(|value| value.as_str()).unwrap_or_default();
            result[*original] = if detected.eq_ignore_ascii_case(&target) {
                None
            } else {
                Some(text.to_owned())
            };
        }
        Ok(result)
    }

    fn post_form(&self, body: &str, cancel: &Cancellation) -> Result<serde_json::Value, CloudError> {
        let mut attempt: u32 = 0;
        loop {
            if cancel.check().is_err() {
                return Err(CloudError::Cancelled);
            }
            let sent = self
                .client
                .post(&self.url)
                .header(
                    "Authorization",
                    format!("DeepL-Auth-Key {}", self.api_key),
                )
                .header("content-type", "application/x-www-form-urlencoded")
                .body(body.to_owned())
                .send();
            match sent {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let text = response.text().unwrap_or_default();
                    if cancel.check().is_err() {
                        return Err(CloudError::Cancelled);
                    }
                    if (200..300).contains(&status) {
                        return serde_json::from_str(&text)
                            .map_err(|e| CloudError::Parse(tf!("JSON ilegible: {e}", e = e)));
                    }
                    let error = classify_error(status, &text);
                    if retryable(&error) && attempt + 1 < self.retry.attempts {
                        attempt += 1;
                        std::thread::sleep(self.retry.delay * attempt);
                        continue;
                    }
                    return Err(error);
                }
                Err(e) => {
                    if attempt + 1 < self.retry.attempts {
                        attempt += 1;
                        std::thread::sleep(self.retry.delay * attempt);
                        continue;
                    }
                    return Err(CloudError::Network(describe(&e)));
                }
            }
        }
    }
}

fn classify_error(status: u16, body: &str) -> CloudError {
    let message = extract_message(body);
    match status {
        401 | 403 => CloudError::Auth(message),
        429 => CloudError::Quota(message),
        404 => CloudError::ModelUnavailable(message),
        400 if message.to_lowercase().contains("model") => CloudError::ModelUnavailable(message),
        _ => CloudError::Http { status, message },
    }
}

fn extract_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(|message| message.as_str())
                .map(|message| message.to_owned())
        })
        .unwrap_or_else(|| body.chars().take(200).collect())
}

fn gemini_text(value: &serde_json::Value) -> Result<String, CloudError> {
    let parts = value
        .get("candidates")
        .and_then(|list| list.as_array())
        .and_then(|list| list.first())
        .and_then(|candidate| candidate.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(|parts| parts.as_array());
    let Some(parts) = parts else {
        return Err(CloudError::Parse(
            t!("respuesta sin candidates[0].content.parts"),
        ));
    };
    let mut text = String::new();
    for part in parts {
        if let Some(chunk) = part.get("text").and_then(|value| value.as_str()) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(chunk);
        }
    }
    if text.trim().is_empty() {
        return Err(CloudError::Parse(t!("respuesta sin texto")));
    }
    Ok(text)
}

/// `application/x-www-form-urlencoded` encoding.
fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Cloud queue configuration.
#[derive(Debug, Clone, Default)]
pub struct CloudConfig {
    pub gemini_key: Option<String>,
    pub gemini_model: Option<String>,
    pub gemini_prompt: Option<String>,
    pub gemini_base_url: Option<String>,
    pub deepl_key: Option<String>,
    pub deepl_base_url: Option<String>,
    pub retry: RetryPolicy,
}

impl CloudConfig {
    /// Keys from the Windows credential store (or development environment
    /// variables); default model and prompt.
    pub fn from_environment() -> Self {
        Self {
            gemini_key: gemini_key(),
            gemini_model: std::env::var("GEMINI_MODEL")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            gemini_prompt: std::env::var("GEMINI_PROMPT")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            gemini_base_url: None,
            deepl_key: deepl_key(),
            deepl_base_url: None,
            retry: RetryPolicy::default(),
        }
    }
}

/// Which services are configured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudAvailability {
    pub gemini: bool,
    pub deepl: bool,
}

/// Cloud job type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudKind {
    Gemini,
    DeepL,
}

/// Result of a cloud job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudResult {
    FixedTerms(FixedTerms),
    Translations(Vec<Option<String>>),
}

/// Job result, with its identity and context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudOutcome {
    pub id: u64,
    /// Context of the project that requested it (the window discards old ones).
    pub context: u64,
    pub kind: CloudKind,
    pub result: Result<CloudResult, String>,
}

enum CloudPayload {
    Gemini { png: Vec<u8>, prompt: String },
    DeepL { texts: Vec<String>, target: String },
}

struct CloudJob {
    id: u64,
    context: u64,
    kind: CloudKind,
    payload: CloudPayload,
    cancel: Cancellation,
}

/// Cloud job queue: its own thread, bounded queue, cancellation per
/// job or per context, and result polling.
pub struct CloudQueue {
    jobs: Option<mpsc::SyncSender<CloudJob>>,
    outcomes: mpsc::Receiver<CloudOutcome>,
    cancels: Arc<Mutex<HashMap<u64, (u64, Cancellation)>>>,
    queued: Arc<AtomicUsize>,
    running: Arc<AtomicUsize>,
    gemini: bool,
    deepl: bool,
    prompt: String,
    next_id: u64,
}

impl CloudQueue {
    /// Builds the queue with the given configuration (without keys, submissions
    /// fail with a clear message).
    pub fn from_config(config: CloudConfig) -> Self {
        let gemini_client = config.gemini_key.as_ref().map(|key| {
            GeminiClient::new(
                key.clone(),
                config
                    .gemini_base_url
                    .clone()
                    .unwrap_or_else(|| GEMINI_BASE_URL.to_owned()),
                config.gemini_model.as_deref(),
            )
            .with_retry(config.retry.clone())
        });
        let deepl_client = config.deepl_key.as_ref().map(|key| {
            DeepLClient::new(
                key.clone(),
                config
                    .deepl_base_url
                    .clone()
                    .unwrap_or_else(|| DEEPL_FREE_URL.to_owned()),
            )
            .with_retry(config.retry.clone())
        });
        let prompt = config
            .gemini_prompt
            .clone()
            .unwrap_or_else(|| DEFAULT_GEMINI_PROMPT.to_owned());
        let (job_tx, job_rx): (mpsc::SyncSender<CloudJob>, mpsc::Receiver<CloudJob>) =
            mpsc::sync_channel(8);
        let (outcome_tx, outcome_rx): (
            mpsc::Sender<CloudOutcome>,
            mpsc::Receiver<CloudOutcome>,
        ) = mpsc::channel();
        let cancels = Arc::new(Mutex::new(HashMap::new()));
        let queued = Arc::new(AtomicUsize::new(0));
        let running = Arc::new(AtomicUsize::new(0));
        let gemini = gemini_client.is_some();
        let deepl = deepl_client.is_some();
        let worker_cancels = Arc::clone(&cancels);
        let worker_queued = Arc::clone(&queued);
        let worker_running = Arc::clone(&running);
        let _ = std::thread::Builder::new()
            .name("snapcue-cloud".to_owned())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    worker_queued.fetch_sub(1, Ordering::Relaxed);
                    worker_running.store(1, Ordering::Relaxed);
                    let result = if job.cancel.check().is_err() {
                        Err(CloudError::Cancelled)
                    } else {
                        match &job.payload {
                            CloudPayload::Gemini { png, prompt } => match &gemini_client {
                                Some(client) => client
                                    .analyze_png(png.as_slice(), prompt.as_str(), &job.cancel)
                                    .map(CloudResult::FixedTerms),
                                None => Err(CloudError::Auth(
                                    t!("clave de Gemini no configurada"),
                                )),
                            },
                            CloudPayload::DeepL { texts, target } => match &deepl_client {
                                Some(client) => client
                                    .translate(texts.as_slice(), target.as_str(), &job.cancel)
                                    .map(CloudResult::Translations),
                                None => Err(CloudError::Auth(
                                    t!("clave de DeepL no configurada"),
                                )),
                            },
                        }
                    };
                    worker_cancels.lock().unwrap().remove(&job.id);
                    worker_running.store(0, Ordering::Relaxed);
                    let outcome = CloudOutcome {
                        id: job.id,
                        context: job.context,
                        kind: job.kind,
                        result: result.map_err(|error| error.to_string()),
                    };
                    if outcome_tx.send(outcome).is_err() {
                        break;
                    }
                    snapcue_contracts::wake::wake();
                }
            });
        Self {
            jobs: Some(job_tx),
            outcomes: outcome_rx,
            cancels,
            queued,
            running,
            gemini,
            deepl,
            prompt,
            next_id: 1,
        }
    }

    /// Queue with the environment configuration (Windows store or variables).
    pub fn from_environment() -> Self {
        Self::from_config(CloudConfig::from_environment())
    }

    pub fn availability(&self) -> CloudAvailability {
        CloudAvailability {
            gemini: self.gemini,
            deepl: self.deepl,
        }
    }

    /// Submits an image to analyze with Gemini.
    pub fn submit_gemini(&mut self, png: Vec<u8>, context: u64) -> Result<u64, String> {
        let prompt = self.prompt.clone();
        self.submit(
            CloudKind::Gemini,
            CloudPayload::Gemini { png, prompt },
            context,
        )
    }

    /// Submits texts to translate with DeepL into the `target` language (e.g. `ES`).
    pub fn submit_deepl(
        &mut self,
        texts: Vec<String>,
        target: &str,
        context: u64,
    ) -> Result<u64, String> {
        self.submit(
            CloudKind::DeepL,
            CloudPayload::DeepL {
                texts,
                target: target.to_owned(),
            },
            context,
        )
    }

    fn submit(
        &mut self,
        kind: CloudKind,
        payload: CloudPayload,
        context: u64,
    ) -> Result<u64, String> {
        let available = match kind {
            CloudKind::Gemini => self.gemini,
            CloudKind::DeepL => self.deepl,
        };
        if !available {
            return Err(match kind {
                CloudKind::Gemini => {
                    t!("clave de Gemini no configurada (almacén de Windows o GEMINI_API_KEY)")
                }
                CloudKind::DeepL => {
                    t!("clave de DeepL no configurada (almacén de Windows o DEEPL_API_KEY)")
                }
            });
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let cancel = Cancellation::default();
        self.cancels
            .lock()
            .unwrap()
            .insert(id, (context, cancel.clone()));
        let job = CloudJob {
            id,
            context,
            kind,
            payload,
            cancel,
        };
        let sender = self.jobs.as_ref().ok_or_else(|| t!("cola de nube cerrada"))?;
        match sender.try_send(job) {
            Ok(()) => {
                self.queued.fetch_add(1, Ordering::Relaxed);
                Ok(id)
            }
            Err(mpsc::TrySendError::Full(_)) => {
                self.cancels.lock().unwrap().remove(&id);
                Err(t!("la cola de nube está llena"))
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.cancels.lock().unwrap().remove(&id);
                Err(t!("el hilo de nube terminó"))
            }
        }
    }

    /// Collects ready results (non-blocking).
    pub fn poll(&self) -> Vec<CloudOutcome> {
        let mut outcomes = Vec::new();
        while let Ok(outcome) = self.outcomes.try_recv() {
            outcomes.push(outcome);
        }
        outcomes
    }

    /// Cancels a job by identifier.
    pub fn cancel(&self, id: u64) -> bool {
        let cancels = self.cancels.lock().unwrap();
        if let Some((_, cancel)) = cancels.get(&id) {
            cancel.cancel();
            true
        } else {
            false
        }
    }

    /// Cancels all jobs of a context (when switching projects).
    pub fn cancel_context(&self, context: u64) -> usize {
        let cancels = self.cancels.lock().unwrap();
        let mut count = 0;
        for (_, (job_context, cancel)) in cancels.iter() {
            if *job_context == context {
                cancel.cancel();
                count += 1;
            }
        }
        count
    }

    /// Pending or running jobs (for the status bar).
    pub fn pending(&self) -> usize {
        self.queued.load(Ordering::Relaxed) + self.running.load(Ordering::Relaxed)
    }
}

/// Local verification without network: starts the mock server and exercises the
/// two real clients (Gemini with model fallback and DeepL skipping
/// texts already at the target). Returns the report lines.
pub fn self_test() -> Result<Vec<String>, String> {
    use crate::mock_http::{MockResponse, MockServer};

    let gemini_ok = r#"{"candidates":[{"content":{"parts":[{"text":"Número de imagen: 1\nVersión Solo China con formato:\n你好 \\N{\\fs40} 世界\nTraducción:\nHola \\N{\\fs40} Mundo"}]}}]}"#;
    let deepl_ok = r#"{"translations":[{"detected_source_language":"ZH","text":"Hola mundo"},{"detected_source_language":"ES","text":"Ya en español"}]}"#;
    let server = MockServer::start(vec![
        MockResponse::status(404, r#"{"error":{"message":"models/gemini-2.5-flash is not found"}}"#),
        MockResponse::json(gemini_ok),
        MockResponse::json(deepl_ok),
    ])?;
    let mut lines = Vec::new();

    let retry = RetryPolicy {
        attempts: 2,
        delay: Duration::from_millis(10),
    };
    let gemini = GeminiClient::new("clave-selftest", server.base_url(), None).with_retry(retry.clone());
    let cancel = Cancellation::default();
    let terms = gemini
        .analyze_png(b"png-de-prueba", DEFAULT_GEMINI_PROMPT, &cancel)
        .map_err(|e| format!("gemini: {e}"))?;
    if terms.chinese != "你好 \\N {\\fs40} 世界" {
        return Err(format!("gemini: texto chino inesperado: {:?}", terms.chinese));
    }
    if terms.translation != "Hola \\N {\\fs40} Mundo" {
        return Err(format!(
            "gemini: traducción inesperada: {:?}",
            terms.translation
        ));
    }
    let gemini_requests = server.request_count();
    if gemini_requests != 2 {
        return Err(format!(
            "gemini: se esperaban 2 peticiones (404 y reintento con otro modelo) y hubo {gemini_requests}"
        ));
    }
    let first_path = server.requests()[0].path.clone();
    let second_path = server.requests()[1].path.clone();
    lines.push(format!(
        "gemini: {gemini_requests} peticiones ({first_path} → 404, {second_path} → 200); texto chino y traducción extraídos"
    ));

    let deepl = DeepLClient::new("clave-selftest", format!("{}/v2/translate", server.base_url()))
        .with_retry(retry);
    let texts = vec!["你好世界".to_owned(), "Ya en español".to_owned()];
    let translated = deepl
        .translate(&texts, "ES", &cancel)
        .map_err(|e| format!("deepl: {e}"))?;
    if translated.first() != Some(&Some("Hola mundo".to_owned())) || translated.get(1) != Some(&None) {
        return Err(format!("deepl: traducciones inesperadas: {translated:?}"));
    }
    let last = server.requests().last().cloned().ok_or("deepl: sin petición")?;
    if last.header("authorization") != Some("DeepL-Auth-Key clave-selftest") {
        return Err("deepl: falta la cabecera de autorización".to_owned());
    }
    if !last.body.contains("target_lang=ES") || !last.body.contains("text=%E4%BD%A0%E5%A5%BD%E4%B8%96%E7%95%8C") {
        return Err(format!("deepl: cuerpo inesperado: {}", last.body));
    }
    lines.push(format!(
        "deepl: {} textos (1 traducido, 1 ya en destino); cabecera DeepL-Auth-Key y formulario correctos",
        texts.len()
    ));
    lines.push(format!(
        "servidor simulado local: {} peticiones registradas en {}",
        server.request_count(),
        server.base_url()
    ));
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_http::{MockResponse, MockServer};

    fn fast_retry() -> RetryPolicy {
        RetryPolicy {
            attempts: 3,
            delay: Duration::from_millis(10),
        }
    }

    fn gemini_ok_body() -> String {
        r#"{"candidates":[{"content":{"parts":[{"text":"Número de imagen: 1\nVersión Solo China con formato:\n你好 \\N{\\fs40} 世界\nTraducción:\nHola \\N{\\fs40} Mundo"}]}}]}"#.to_owned()
    }

    #[test]
    fn gemini_sends_image_and_parses_chinese_and_translation() {
        let server = MockServer::start(vec![MockResponse::json(gemini_ok_body())]).expect("mock");
        let client = GeminiClient::new("clave", server.base_url(), Some("gemini-2.5-flash"))
            .with_retry(fast_retry());
        let cancel = Cancellation::default();
        let terms = client
            .analyze_png(b"png", DEFAULT_GEMINI_PROMPT, &cancel)
            .expect("analizar");
        assert_eq!(terms.chinese, "你好 \\N {\\fs40} 世界");
        assert_eq!(terms.translation, "Hola \\N {\\fs40} Mundo");

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].path.ends_with("/v1beta/models/gemini-2.5-flash:generateContent"));
        assert_eq!(requests[0].header("x-goog-api-key"), Some("clave"));
        let body: serde_json::Value = serde_json::from_str(&requests[0].body).expect("json");
        let parts = body["contents"][0]["parts"].as_array().expect("parts");
        assert_eq!(parts[0]["text"], DEFAULT_GEMINI_PROMPT);
        assert_eq!(parts[1]["inline_data"]["mime_type"], "image/png");
        assert_eq!(
            parts[1]["inline_data"]["data"],
            base64::engine::general_purpose::STANDARD.encode(b"png")
        );
    }

    #[test]
    fn gemini_falls_back_when_the_model_is_gone() {
        let server = MockServer::start(vec![
            MockResponse::status(
                404,
                r#"{"error":{"message":"models/gemini-2.5-flash is not found"}}"#,
            ),
            MockResponse::json(gemini_ok_body()),
        ])
        .expect("mock");
        let client =
            GeminiClient::new("clave", server.base_url(), None).with_retry(fast_retry());
        assert_eq!(client.models()[0], "gemini-2.5-flash");
        assert!(client.models().len() >= 2, "hay modelos alternativos");
        let cancel = Cancellation::default();
        let terms = client
            .analyze_png(b"png", DEFAULT_GEMINI_PROMPT, &cancel)
            .expect("analizar con fallback");
        assert!(!terms.chinese.is_empty());
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].path.contains("gemini-2.5-flash"));
        assert!(requests[1].path.contains(client.models()[1].as_str()));
    }

    #[test]
    fn gemini_retries_quota_and_then_succeeds() {
        let server = MockServer::start(vec![
            MockResponse::status(429, r#"{"error":{"message":"quota exceeded"}}"#),
            MockResponse::json(gemini_ok_body()),
        ])
        .expect("mock");
        let client =
            GeminiClient::new("clave", server.base_url(), None).with_retry(fast_retry());
        let cancel = Cancellation::default();
        client
            .analyze_png(b"png", DEFAULT_GEMINI_PROMPT, &cancel)
            .expect("tras reintento");
        assert_eq!(server.request_count(), 2);
    }

    #[test]
    fn gemini_rejects_bad_key_without_retrying() {
        let server = MockServer::start(vec![MockResponse::status(
            403,
            r#"{"error":{"message":"API key not valid"}}"#,
        )])
        .expect("mock");
        let client =
            GeminiClient::new("clave", server.base_url(), None).with_retry(fast_retry());
        let cancel = Cancellation::default();
        let error = client
            .analyze_png(b"png", DEFAULT_GEMINI_PROMPT, &cancel)
            .expect_err("clave inválida");
        assert!(matches!(error, CloudError::Auth(_)), "{error}");
        assert_eq!(server.request_count(), 1, "sin reintentos para 403");
    }

    #[test]
    fn deepl_translates_and_skips_texts_already_in_target() {
        let server = MockServer::start(vec![MockResponse::json(
            r#"{"translations":[{"detected_source_language":"ZH","text":"Hola mundo"},{"detected_source_language":"ES","text":"Ya en español"}]}"#,
        )])
        .expect("mock");
        let client = DeepLClient::new("clave", format!("{}/v2/translate", server.base_url()))
            .with_retry(fast_retry());
        let cancel = Cancellation::default();
        let texts = vec!["你好世界".to_owned(), "Ya en español".to_owned()];
        let translated = client.translate(&texts, "es", &cancel).expect("traducir");
        assert_eq!(translated, vec![Some("Hola mundo".to_owned()), None]);

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].header("authorization"),
            Some("DeepL-Auth-Key clave")
        );
        assert!(requests[0].body.contains("target_lang=ES"));
        assert!(requests[0]
            .body
            .contains("text=%E4%BD%A0%E5%A5%BD%E4%B8%96%E7%95%8C"));
        assert!(requests[0].body.contains("text=Ya+en+espa%C3%B1ol"));
    }

    #[test]
    fn deepl_retries_server_errors_and_then_fails() {
        let server = MockServer::start(vec![
            MockResponse::status(500, "boom"),
            MockResponse::status(500, "boom"),
            MockResponse::status(500, "boom"),
        ])
        .expect("mock");
        let client = DeepLClient::new("clave", format!("{}/v2/translate", server.base_url()))
            .with_retry(fast_retry());
        let cancel = Cancellation::default();
        let result = client.translate(&["hola".to_owned()], "ES", &cancel);
        match &result {
            Err(CloudError::Http { status: 500, .. }) => {}
            other => panic!(
                "se esperaba HTTP 500 y llegó {other:?}; eventos: {:?}",
                server.events()
            ),
        }
        assert_eq!(
            server.request_count(),
            3,
            "agota los reintentos; eventos: {:?}",
            server.events()
        );
    }

    #[test]
    fn queue_runs_jobs_and_reports_outcomes_with_context() {
        let server = MockServer::start(vec![
            MockResponse::json(gemini_ok_body()),
            MockResponse::json(
                r#"{"translations":[{"detected_source_language":"ZH","text":"Hola"}]}"#,
            ),
        ])
        .expect("mock");
        let config = CloudConfig {
            gemini_key: Some("clave".to_owned()),
            gemini_base_url: Some(server.base_url()),
            deepl_key: Some("clave".to_owned()),
            deepl_base_url: Some(format!("{}/v2/translate", server.base_url())),
            retry: fast_retry(),
            ..CloudConfig::default()
        };
        let mut queue = CloudQueue::from_config(config);
        assert_eq!(
            queue.availability(),
            CloudAvailability {
                gemini: true,
                deepl: true
            }
        );
        let gemini_id = queue.submit_gemini(b"png".to_vec(), 7).expect("gemini");
        let deepl_id = queue
            .submit_deepl(vec!["你好".to_owned()], "ES", 7)
            .expect("deepl");
        assert_ne!(gemini_id, deepl_id);
        assert_eq!(queue.pending(), 2);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut outcomes = Vec::new();
        while outcomes.len() < 2 && std::time::Instant::now() < deadline {
            outcomes.extend(queue.poll());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(outcomes.len(), 2, "dos resultados");
        assert_eq!(queue.pending(), 0);
        let gemini = outcomes
            .iter()
            .find(|outcome| outcome.kind == CloudKind::Gemini)
            .expect("gemini");
        assert_eq!(gemini.id, gemini_id);
        assert_eq!(gemini.context, 7);
        match &gemini.result {
            Ok(CloudResult::FixedTerms(terms)) => {
                assert_eq!(terms.translation, "Hola \\N {\\fs40} Mundo")
            }
            other => panic!("resultado inesperado: {other:?}"),
        }
        let deepl = outcomes
            .iter()
            .find(|outcome| outcome.kind == CloudKind::DeepL)
            .expect("deepl");
        assert_eq!(deepl.id, deepl_id);
        assert_eq!(
            deepl.result,
            Ok(CloudResult::Translations(vec![Some("Hola".to_owned())]))
        );
    }

    #[test]
    fn queue_cancel_stops_a_queued_job() {
        let server = MockServer::start(vec![
            MockResponse::json(gemini_ok_body()).delayed(Duration::from_millis(400)),
        ])
        .expect("mock");
        let config = CloudConfig {
            gemini_key: Some("clave".to_owned()),
            gemini_base_url: Some(server.base_url()),
            retry: fast_retry(),
            ..CloudConfig::default()
        };
        let mut queue = CloudQueue::from_config(config);
        let first = queue.submit_gemini(b"png".to_vec(), 1).expect("primero");
        std::thread::sleep(Duration::from_millis(50));
        let second = queue.submit_gemini(b"png".to_vec(), 1).expect("segundo");
        assert!(queue.cancel(second), "cancelar el encolado");

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut outcomes = Vec::new();
        while outcomes.len() < 2 && std::time::Instant::now() < deadline {
            outcomes.extend(queue.poll());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(outcomes.len(), 2);
        let first = outcomes.iter().find(|o| o.id == first).expect("primero");
        assert!(first.result.is_ok());
        let second = outcomes.iter().find(|o| o.id == second).expect("segundo");
        assert!(
            matches!(&second.result, Err(message) if message.contains("cancelado")),
            "{:?}",
            second.result
        );
        assert_eq!(server.request_count(), 1, "el cancelado no llega a la red");
    }

    #[test]
    fn queue_without_keys_rejects_submissions_with_clear_message() {
        let mut queue = CloudQueue::from_config(CloudConfig::default());
        assert_eq!(
            queue.availability(),
            CloudAvailability {
                gemini: false,
                deepl: false
            }
        );
        let error = queue.submit_gemini(b"png".to_vec(), 1).expect_err("sin clave");
        assert!(error.contains("Gemini"), "{error}");
        let error = queue
            .submit_deepl(vec!["hola".to_owned()], "ES", 1)
            .expect_err("sin clave");
        assert!(error.contains("DeepL"), "{error}");
    }

    #[test]
    fn self_test_exercises_both_clients_against_the_local_server() {
        let lines = self_test().expect("verificación local");
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("gemini"));
        assert!(lines[1].contains("deepl"));
    }
}
