//! What a page asked the network for, for the developer tools.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use super::http::Headers;
use super::{NetworkError, http};

/// Requests kept per page, oldest dropped first.
const MAX_ENTRIES: usize = 500;
/// The longest address and header value kept.
const MAX_TEXT: usize = 2048;
/// The largest reply text kept, and all of them together.
const MAX_REPLY: usize = 256 * 1024;
const MAX_REPLIES: usize = 4 * 1024 * 1024;

/// One request. Times are in milliseconds from the log's start.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RequestEntry {
    pub id: u64,
    pub url: String,
    pub method: String,
    /// 0 until the reply is here, or when none came.
    pub status: u16,
    pub kind: &'static str,
    /// The reply's body in bytes, unpacked.
    pub size: usize,
    pub started: f64,
    pub ended: Option<f64>,
    /// It came from the cache.
    pub cached: bool,
    pub error: Option<String>,
    /// Kept while the developer tools are open.
    pub sent: Vec<(String, String)>,
    pub received: Vec<(String, String)>,
    pub reply: Option<String>,
}

pub struct RequestLog {
    entries: Mutex<VecDeque<RequestEntry>>,
    next: AtomicU64,
    /// Rises with every change.
    revision: AtomicU64,
    /// Headers and replies are kept too.
    detailed: AtomicBool,
    start: Instant,
}

impl Default for RequestLog {
    fn default() -> Self {
        Self { entries: Default::default(), next: AtomicU64::new(1), revision: AtomicU64::new(0), detailed: AtomicBool::new(false), start: Instant::now() }
    }
}

impl RequestLog {
    fn lock(&self) -> MutexGuard<'_, VecDeque<RequestEntry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    fn changed(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn set_detailed(&self, on: bool) {
        self.detailed.store(on, Ordering::Relaxed);
        if !on {
            for entry in self.lock().iter_mut() {
                (entry.sent, entry.received, entry.reply) = Default::default();
            }
        }
    }

    /// The requests, oldest first, without their reply texts.
    pub fn entries(&self) -> Vec<RequestEntry> {
        self.lock().iter().map(|entry| RequestEntry { reply: None, ..entry.clone() }).collect()
    }

    pub fn reply(&self, id: u64) -> Option<String> {
        self.lock().iter().find(|entry| entry.id == id)?.reply.clone()
    }

    pub fn clear(&self) {
        self.lock().clear();
        self.changed();
    }

    pub(super) fn begin(&self, url: &str, method: &str, headers: &[(String, String)]) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let detailed = self.detailed.load(Ordering::Relaxed);
        let sent = if detailed { headers.iter().map(|(name, value)| (name.clone(), clipped(value))).collect() } else { Vec::new() };
        let entry = RequestEntry { id, url: clipped(url), method: method.to_string(), kind: "other", started: self.now(), sent, ..Default::default() };
        let mut entries = self.lock();
        if entries.len() == MAX_ENTRIES {
            entries.pop_front();
        }
        entries.push_back(entry);
        drop(entries);
        self.changed();
        id
    }

    pub(super) fn end(&self, id: u64, result: Result<&http::Response, &NetworkError>, cached: bool) {
        let now = self.now();
        let detailed = self.detailed.load(Ordering::Relaxed);
        let mut entries = self.lock();
        let kept: usize = entries.iter().filter_map(|entry| entry.reply.as_ref()).map(String::len).sum();
        let Some(entry) = entries.iter_mut().rev().find(|entry| entry.id == id) else { return };
        entry.ended = Some(now);
        entry.cached = cached;
        match result {
            Ok(response) => {
                entry.status = response.status.code;
                entry.size = response.body.len();
                entry.kind = kind(&response.headers, &entry.url);
                if detailed {
                    entry.received = response.headers.iter().map(|(name, value)| (name.clone(), clipped(value))).collect();
                    entry.received.sort();
                    if matches!(entry.kind, "document" | "style" | "script" | "fetch") && response.body.len() <= MAX_REPLY && kept + response.body.len() <= MAX_REPLIES {
                        entry.reply = Some(super::body_text(&response.body).into_owned());
                    }
                }
            }
            Err(error) => entry.error = Some(error.to_string()),
        }
        drop(entries);
        self.changed();
    }
}

fn clipped(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_string();
    }
    let end = (0..=MAX_TEXT).rev().find(|&at| text.is_char_boundary(at)).unwrap_or(0);
    format!("{}…", &text[..end])
}

/// What a reply is, by its type, or by the address when it names none.
fn kind(headers: &Headers, url: &str) -> &'static str {
    let mime = headers.get("content-type").map(|mime| mime.to_ascii_lowercase()).unwrap_or_default();
    let mime = mime.split(';').next().unwrap_or_default().trim();
    let path = url.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();
    let ends = |endings: &[&str]| endings.iter().any(|ending| path.ends_with(ending));
    if mime.contains("html") {
        "document"
    } else if mime == "text/css" || mime.is_empty() && ends(&[".css"]) {
        "style"
    } else if mime.contains("javascript") || mime.contains("ecmascript") || mime.is_empty() && ends(&[".js", ".mjs"]) {
        "script"
    } else if mime.starts_with("image/") || mime.is_empty() && ends(&[".png", ".jpg", ".webp", ".svg", ".gif", ".ico"]) {
        "picture"
    } else if mime.contains("font") || ends(&[".woff2", ".woff", ".ttf"]) {
        "font"
    } else if mime.starts_with("video/") || mime.starts_with("audio/") {
        "media"
    } else if mime.contains("json") || mime.starts_with("text/") {
        "fetch"
    } else {
        "other"
    }
}
