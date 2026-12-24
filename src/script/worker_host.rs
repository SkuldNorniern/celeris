//! Dedicated workers. Each one runs its own script engine on its own thread,
//! with the page's preludes and the worker scope (`worker_scope.js`). The
//! page and the worker exchange text messages, which `clone_prelude.js`
//! encodes; the worker fetches its own scripts, with `data:` URLs read in place.

use crate::indexed_db::json_string;
use crate::networking::{NetworkManager, OutgoingRequest};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::Arc;
use std::time::Duration;

/// The worker's scope: `self`, `postMessage`, `onmessage`, `importScripts`, `close`.
const WORKER_SCOPE: &str = include_str!("worker_scope.js");

/// Stack for a worker thread: its engine recurses like a page's does.
const WORKER_STACK: usize = 32 << 20;

/// What a worker reports to its page.
pub enum Report {
    /// A message, structured-clone encoded.
    Message(String),
    /// An uncaught error, as text.
    Error(String),
}

/// The worker side of the link to its page, held by the worker's engine.
pub struct WorkerLink {
    pub outbox: Sender<Report>,
    pub stop: Arc<AtomicBool>,
    pub network: Option<Arc<NetworkManager>>,
}

struct Handle {
    inbox: Sender<String>,
    reports: Receiver<Report>,
    stop: Arc<AtomicBool>,
}

/// The page's workers, by the id their `Worker` objects hold.
#[derive(Default)]
pub struct Hub {
    workers: BTreeMap<u32, Handle>,
    next: u32,
    network: Option<Arc<NetworkManager>>,
    pending: RefCell<Vec<(u32, Report)>>,
}

impl Hub {
    pub fn set_network(&mut self, network: Arc<NetworkManager>) {
        self.network = Some(network);
    }

    /// Starts a worker running the script at `url`; its id.
    pub fn start(&mut self, url: String) -> u32 {
        self.next += 1;
        let id = self.next;
        let (inbox, inbox_rx) = channel();
        let (outbox, reports) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let link = WorkerLink { outbox: outbox.clone(), stop: Arc::clone(&stop), network: self.network.clone() };
        let spawned = std::thread::Builder::new()
            .name(format!("celeris-worker-{id}"))
            .stack_size(WORKER_STACK)
            .spawn(move || run(url, inbox_rx, link));
        if spawned.is_err() {
            let _ = outbox.send(Report::Error("the worker could not start".to_string()));
        }
        self.workers.insert(id, Handle { inbox, reports, stop });
        id
    }

    pub fn post(&self, id: u32, text: String) {
        if let Some(handle) = self.workers.get(&id) {
            let _ = handle.inbox.send(text);
        }
    }

    pub fn terminate(&mut self, id: u32) {
        if let Some(handle) = self.workers.remove(&id) {
            handle.stop.store(true, Ordering::SeqCst);
        }
    }

    /// Moves what the workers reported into the pending list.
    fn gather(&self) {
        let mut pending = self.pending.borrow_mut();
        for (id, handle) in &self.workers {
            while let Ok(report) = handle.reports.try_recv() {
                pending.push((*id, report));
            }
        }
    }

    /// Whether any worker reported since the last poll.
    pub fn pending(&self) -> bool {
        self.gather();
        !self.pending.borrow().is_empty()
    }

    /// The reports since the last poll, as a JSON array: `{"id", "type":
    /// "message", "data"}` (the data is the encoded text) or `{"id", "type":
    /// "error", "message"}`.
    pub fn poll_json(&self) -> String {
        self.gather();
        let reports = std::mem::take(&mut *self.pending.borrow_mut());
        let items: Vec<String> = reports
            .into_iter()
            .map(|(id, report)| match report {
                Report::Message(text) => format!("{{\"id\":{id},\"type\":\"message\",\"data\":{}}}", json_string(&text)),
                Report::Error(message) => format!("{{\"id\":{id},\"type\":\"error\",\"message\":{}}}", json_string(&message)),
            })
            .collect();
        format!("[{}]", items.join(","))
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        for handle in self.workers.values() {
            handle.stop.store(true, Ordering::SeqCst);
        }
    }
}

/// The body of a worker thread: load the scope and the script, then run
/// messages and timers until terminated or closed.
fn run(url: String, inbox: Receiver<String>, link: WorkerLink) {
    let outbox = link.outbox.clone();
    let stop = Arc::clone(&link.stop);
    let network = link.network.clone();
    let mut engine = crate::script::default_engine();
    engine.set_worker_link(link);
    let mut parser = crate::html::parser::Parser::new("<html><head></head><body></body></html>".into());
    let document = parser.parse();
    let Some(root) = document.root() else { return };
    let root = Rc::new(RefCell::new(root.clone()));
    engine.begin_page();
    engine.set_page(&url, (1, 1));
    engine.bind_document(root);
    let started = engine.run_script(WORKER_SCOPE, "worker scope").and_then(|()| {
        let source = fetch_text(&url, network.as_deref())?;
        // Imports written as literal URLs run first, at global scope, so their
        // declarations are visible to the script (see `importScripts` in worker_scope.js).
        for import in imported_literals(&source) {
            let resolved = resolve_import(&url, &import);
            let text = fetch_text(&resolved, network.as_deref())?;
            engine.run_script(&text, &resolved)?;
            engine.run_script(&format!("__celeris_worker_loaded[{}] = true;", json_string(&import)), "worker scope")?;
        }
        engine.run_script(&source, &url)
    });
    if let Err(error) = started {
        let _ = outbox.send(Report::Error(error_message(&error)));
    }
    while !stop.load(Ordering::SeqCst) {
        let mut busy = false;
        match inbox.try_recv() {
            Ok(text) => {
                busy = true;
                let call = format!("__celeris_worker_dispatch({});", json_string(&text));
                if let Err(error) = engine.run_script(&call, &url) {
                    let _ = outbox.send(Report::Error(error_message(&error)));
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => break,
        }
        busy |= engine.pump_due();
        if !busy {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The exception's name and message from an engine error, as an ErrorEvent
/// carries them: `Error: boom` for `throw new Error('boom')`.
fn error_message(error: &str) -> String {
    let text = match error.split_once("uncaught exception: ") {
        Some((_, rest)) => rest,
        None => error,
    };
    match text.split_once(" (at ") {
        Some((message, _)) => message.to_string(),
        None => text.to_string(),
    }
}

/// The URLs of `importScripts('...')` calls whose arguments are string literals.
fn imported_literals(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find("importScripts(") {
        rest = &rest[at + "importScripts(".len()..];
        loop {
            let trimmed = rest.trim_start();
            let Some(quote) = trimmed.chars().next().filter(|c| matches!(c, '\'' | '"' | '`')) else { break };
            let body = &trimmed[1..];
            let Some(end) = body.find(quote) else { break };
            let literal = &body[..end];
            if literal.contains('\\') {
                break;
            }
            found.push(literal.to_string());
            rest = body[end + 1..].trim_start();
            match rest.chars().next() {
                Some(',') => rest = &rest[1..],
                _ => break,
            }
        }
    }
    found
}

/// The URL an import names, resolved against the worker's script URL.
fn resolve_import(base: &str, import: &str) -> String {
    if import.starts_with("data:") || import.contains("://") {
        return import.to_string();
    }
    match base.rfind('/') {
        Some(at) => format!("{}{}", &base[..=at], import.trim_start_matches('/')),
        None => import.to_string(),
    }
}

/// The runtime every request runs on. Pooled connections belong to the runtime
/// that opened them, so requests share one that lives as long as the process.
fn request_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("celeris-requests")
            .enable_all()
            .build()
            .expect("the request runtime starts")
    })
}

/// The text at `url` for a script: the body of a successful response.
pub fn fetch_text(url: &str, network: Option<&NetworkManager>) -> Result<String, String> {
    let (status, body) = fetch_bytes(url, network)?;
    if !(200..300).contains(&status) {
        return Err(format!("NetworkError: the script at {url} could not be loaded"));
    }
    Ok(crate::networking::body_text(&body).into_owned())
}

/// The status and body of a GET for `url` (a `data:` URL's body included).
pub fn fetch_bytes(url: &str, network: Option<&NetworkManager>) -> Result<(u16, Vec<u8>), String> {
    if let Some(data) = url.strip_prefix("data:") {
        return data_url_text(data).map(|text| (200, text.into_bytes()));
    }
    let manager = network.ok_or_else(|| "NetworkError: scripts cannot be fetched here".to_string())?;
    let response = request_runtime()
        .block_on(manager.fetch(url))
        .map_err(|error| format!("NetworkError: {error:?}"))?;
    Ok((response.status.code, response.body))
}

/// A finished request: what the page sees of the response.
pub struct FetchOutcome {
    pub status: u16,
    pub status_text: String,
    pub url: String,
    pub redirected: bool,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

type Reported = (u32, Result<FetchOutcome, String>);

/// Requests a page makes. A request is built up by id (URL, method, headers,
/// body), then sent on its own thread; its outcome is reported on the next pump.
pub struct Fetches {
    next: u32,
    network: Option<Arc<NetworkManager>>,
    tx: Sender<Reported>,
    rx: Receiver<Reported>,
    results: RefCell<Vec<Reported>>,
    /// Response bodies waiting for the page to take them as bytes.
    bodies: RefCell<BTreeMap<u32, Vec<u8>>>,
    building: BTreeMap<u32, OutgoingRequest>,
}

impl Default for Fetches {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { next: 0, network: None, tx, rx, results: RefCell::new(Vec::new()), bodies: RefCell::new(BTreeMap::new()), building: BTreeMap::new() }
    }
}

impl Fetches {
    pub fn set_network(&mut self, network: Arc<NetworkManager>) {
        self.network = Some(network);
    }

    /// Starts a request to `url`; its id until it is sent.
    pub fn begin(&mut self, url: String, method: String, follow_redirects: bool, credentials: bool) -> u32 {
        self.next += 1;
        let spec = OutgoingRequest { method, url, headers: Vec::new(), body: Vec::new(), follow_redirects, credentials };
        self.building.insert(self.next, spec);
        self.next
    }

    pub fn header(&mut self, id: u32, name: String, value: String) {
        if let Some(spec) = self.building.get_mut(&id) {
            spec.headers.push((name, value));
        }
    }

    pub fn body(&mut self, id: u32, body: Vec<u8>) {
        if let Some(spec) = self.building.get_mut(&id) {
            spec.body = body;
        }
    }

    /// Sends the request built under `id` on its own thread.
    pub fn send(&mut self, id: u32) {
        let Some(spec) = self.building.remove(&id) else { return };
        let tx = self.tx.clone();
        let network = self.network.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("celeris-fetch-{id}"))
            .stack_size(WORKER_STACK)
            .spawn(move || {
                let result = run_request(&spec, network.as_deref());
                match &result {
                    Ok(outcome) => log::info!(target: "network", "{} {} -> {}", spec.method, spec.url, outcome.status),
                    Err(error) => log::info!(target: "network", "{} {} failed: {}", spec.method, spec.url, error),
                }
                dump_request(id, &spec, &result);
                let _ = tx.send((id, result));
            });
        if spawned.is_err() {
            let _ = self.tx.send((id, Err("the request could not start".to_string())));
        }
    }

    fn gather(&self) {
        let mut results = self.results.borrow_mut();
        while let Ok(result) = self.rx.try_recv() {
            results.push(result);
        }
    }

    /// Whether a request finished since the last poll.
    pub fn pending(&self) -> bool {
        self.gather();
        !self.results.borrow().is_empty()
    }

    /// The finished requests since the last poll, as JSON: `{"id", "status",
    /// "statusText", "url", "redirected", "headers": [[name, value]...],
    /// "body"}` with the body hex-encoded, or `{"id", "error"}`.
    pub fn poll_json(&self) -> String {
        self.gather();
        let results = std::mem::take(&mut *self.results.borrow_mut());
        let items: Vec<String> = results
            .into_iter()
            .map(|(id, result)| match result {
                Ok(mut outcome) => {
                    self.bodies.borrow_mut().insert(id, std::mem::take(&mut outcome.body));
                    let headers: Vec<String> = outcome
                        .headers
                        .iter()
                        .map(|(name, value)| format!("[{},{}]", json_string(name), json_string(value)))
                        .collect();
                    format!(
                        "{{\"id\":{id},\"status\":{},\"statusText\":{},\"url\":{},\"redirected\":{},\"headers\":[{}]}}",
                        outcome.status,
                        json_string(&outcome.status_text),
                        json_string(&outcome.url),
                        outcome.redirected,
                        headers.join(",")
                    )
                }
                Err(message) => format!("{{\"id\":{id},\"error\":{}}}", json_string(&message)),
            })
            .collect();
        format!("[{}]", items.join(","))
    }

    /// The response body of a finished request, as bytes; taken once.
    pub fn take_body(&self, id: u32) -> Vec<u8> {
        self.bodies.borrow_mut().remove(&id).unwrap_or_default()
    }
}

/// One request on this thread: data: URLs are read in place, others go
/// through the network with cookies and redirects as the page asked.
fn run_request(spec: &OutgoingRequest, network: Option<&NetworkManager>) -> Result<FetchOutcome, String> {
    if let Some(data) = spec.url.strip_prefix("data:") {
        let text = data_url_text(data)?;
        return Ok(FetchOutcome {
            status: 200,
            status_text: "OK".to_string(),
            url: spec.url.clone(),
            redirected: false,
            headers: vec![("content-type".to_string(), "text/plain;charset=US-ASCII".to_string())],
            body: text.into_bytes(),
        });
    }
    let manager = network.ok_or_else(|| "NetworkError: requests cannot be sent here".to_string())?;
    let fetched = request_runtime()
        .block_on(manager.send_request(spec))
        .map_err(|error| format!("NetworkError: {error:?}"))?;
    let headers = fetched
        .response
        .headers
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    Ok(FetchOutcome {
        status: fetched.response.status.code,
        status_text: fetched.response.status.text.clone(),
        url: fetched.url,
        redirected: fetched.redirected,
        headers,
        body: fetched.response.body,
    })
}

/// Debug: `RUNE_NET_DUMP=<dir>` writes what each script request sent and got, numbered in order.
fn dump_request(id: u32, spec: &OutgoingRequest, result: &Result<FetchOutcome, String>) {
    let Some(dir) = std::env::var_os("RUNE_NET_DUMP") else { return };
    let dir = std::path::Path::new(&dir);
    let mut head = format!("{} {}\n", spec.method, spec.url);
    for (name, value) in &spec.headers {
        head.push_str(&format!("> {name}: {value}\n"));
    }
    match result {
        Ok(outcome) => {
            head.push_str(&format!("< {}\n", outcome.status));
            for (name, value) in &outcome.headers {
                head.push_str(&format!("< {name}: {value}\n"));
            }
            let _ = std::fs::write(dir.join(format!("{id:04}.got")), &outcome.body);
        }
        Err(error) => head.push_str(&format!("< failed: {error}\n")),
    }
    let _ = std::fs::write(dir.join(format!("{id:04}.sent")), &spec.body);
    let _ = std::fs::write(dir.join(format!("{id:04}.txt")), head);
}

/// The body of `data:<meta>,<body>`, percent-decoded. Base64 bodies are not read.
fn data_url_text(rest: &str) -> Result<String, String> {
    let (meta, body) = rest.split_once(',').ok_or_else(|| "SyntaxError: the data URL has no body".to_string())?;
    if meta.ends_with(";base64") {
        return Err("NetworkError: base64 data URLs are not supported for scripts".to_string());
    }
    let bytes = body.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::{data_url_text, error_message, imported_literals};

    #[test]
    fn data_urls_decode_their_body() {
        assert_eq!(data_url_text("text/javascript,var%20a%3D1%3B").unwrap(), "var a=1;");
        assert_eq!(data_url_text(",plain").unwrap(), "plain");
        assert!(data_url_text("text/plain").is_err());
        assert!(data_url_text("text/plain;base64,AAAA").is_err());
    }

    #[test]
    fn literal_imports_are_found_in_order() {
        let source = "importScripts('a.js', \"b.js\"); x(); importScripts(c); importScripts(`d.js`);";
        assert_eq!(imported_literals(source), vec!["a.js", "b.js", "d.js"]);
    }

    #[test]
    fn error_events_carry_name_and_message() {
        assert_eq!(error_message("data:x: uncaught exception: Error: boom (at 1:11, near `x`) (LIORA-RUN-002)"), "Error: boom");
        assert_eq!(error_message("plain failure"), "plain failure");
    }
}
