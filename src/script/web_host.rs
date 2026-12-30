//! Host functions behind Web APIs that need the engine rather than plain
//! script: URL parsing (the `URL` object in `web_prelude.js` keeps a parsed
//! record from here), the page's requests to the browser (navigation,
//! history), `document.cookie`, UTF-8 for `TextEncoder`/`TextDecoder`, and
//! OS randomness for `crypto`, and the microtask queue. Bindings live above [`FIRST`], apart from
//! the DOM's.
use std::borrow::Cow;
use liora::runtime::JsStr;

use super::{CookieAccess, PageRequest};
use super::worker_host::{Fetches, Hub, Report, WorkerLink, fetch_text};
use super::zlib_host;
use crate::indexed_db::IndexedDb;
use crate::storage::StorageArea;
use crate::url::Url;
use liora::{
    realm::Realm,
    runtime::{
        Heap, Value,
        heap::buffers::{ElementKind, TypedView},
    },
};
use std::cell::RefCell;
use std::sync::Arc;

pub(super) const FIRST: u32 = 10_000;
const URL_PARSE: u32 = FIRST;
const URL_SET: u32 = FIRST + 1;
const NAVIGATE: u32 = FIRST + 2;
const URL_CHANGED: u32 = FIRST + 3;
const TRAVERSE: u32 = FIRST + 4;
const COOKIE_GET: u32 = FIRST + 5;
const COOKIE_SET: u32 = FIRST + 6;
const UTF8_ENCODE: u32 = FIRST + 7;
const UTF8_DECODE: u32 = FIRST + 8;
const RANDOM_FILL: u32 = FIRST + 9;
const STORAGE: u32 = FIRST + 10;
const QUEUE_MICROTASK: u32 = FIRST + 11;
const CSS_SUPPORTS: u32 = FIRST + 12;
const PARSE_COLOR: u32 = FIRST + 13;
const WS_OPEN: u32 = FIRST + 14;
const WS_SEND: u32 = FIRST + 15;
const WS_CLOSE: u32 = FIRST + 16;
const WS_STATE: u32 = FIRST + 17;
const WS_POLL: u32 = FIRST + 18;
const IDB: u32 = FIRST + 19;
const WORKER_START: u32 = FIRST + 20;
const WORKER_POST: u32 = FIRST + 21;
const WORKER_TERMINATE: u32 = FIRST + 22;
const WORKER_POLL: u32 = FIRST + 23;
const WORKER_SELF_POST: u32 = FIRST + 24;
const WORKER_FETCH: u32 = FIRST + 25;
const WORKER_CLOSE: u32 = FIRST + 26;
const DIGEST: u32 = FIRST + 27;
const ZLIB_CREATE: u32 = FIRST + 28;
const ZLIB_WRITE: u32 = FIRST + 29;
const ZLIB_CLOSE: u32 = FIRST + 30;
const FETCH_START: u32 = FIRST + 31;
const FETCH_POLL: u32 = FIRST + 32;
const FETCH_HEADER: u32 = FIRST + 33;
const FETCH_BODY: u32 = FIRST + 34;
const FRAME_SEND: u32 = FIRST + 36;
const FETCH_SEND: u32 = FIRST + 35;
const FETCH_TAKE_BODY: u32 = FIRST + 37;
/// `__celeris_dynamic_ready(node, url, text)`: a script the page inserted is ready to run.
const DYNAMIC_READY: u32 = FIRST + 44;
/// `__celeris_link_sheet(node, text)`: a stylesheet the page inserted has been fetched.
const LINK_SHEET: u32 = FIRST + 45;
/// `__celeris_dynamic_module(node, url, text, resolved)`: one module of an inserted module graph,
/// dependencies first. `node` is the element on the graph's last module, `0` before it.
const DYNAMIC_MODULE: u32 = FIRST + 46;
/// `__celeris_module_requests(text, url, maps, base)`: what the module at `url` imports, a line of
/// specifier, tab and address each. `maps` are the page's import maps, a NUL between them.
const MODULE_REQUESTS: u32 = FIRST + 47;
/// Bytes as hex text, and hex text as bytes, natively (no per-byte page loops).
const OPEN_TAB: u32 = FIRST + 48;
const FAVICON: u32 = FIRST + 49;
/// `__celeris_console(level, text)`: a message of the page's console, see `console_prelude.js`.
pub(super) const CONSOLE: u32 = FIRST + 54;
/// The players of the page's media elements; see `media_prelude.js`.
const MEDIA: u32 = FIRST + 50;
const MEDIA_SUPPORTS: u32 = FIRST + 51;
const MEDIA_OPEN: u32 = FIRST + 52;
const MEDIA_APPEND: u32 = FIRST + 53;
/// `__celeris_canvas(action, canvas, list, list, list, n, n, n, n)`; see `canvas_prelude.js`.
const CANVAS: u32 = FIRST + 55;
const HEX_ENCODE: u32 = FIRST + 38;
const HEX_DECODE: u32 = FIRST + 39;
const LATIN1_DECODE: u32 = FIRST + 40;
const LATIN1_ENCODE: u32 = FIRST + 41;
const BASE64_ENCODE: u32 = FIRST + 42;
const BASE64_DECODE: u32 = FIRST + 43;

/// What the page reaches through the host: its requests to the browser,
/// waiting for the embedder, and the cookie jar.
#[derive(Default)]
pub(super) struct WebHost {
    requests: RefCell<Vec<PageRequest>>,
    cookies: RefCell<Option<Arc<dyn CookieAccess + Send + Sync>>>,
    /// The profile's `localStorage` (none in a bare engine: then per tab).
    local_storage: RefCell<Option<Arc<StorageArea>>>,
    /// This tab's `sessionStorage`, kept across its navigations.
    session_storage: StorageArea,
    /// The page's WebSockets, by the id the page holds them under.
    sockets: RefCell<std::collections::BTreeMap<u32, crate::networking::websocket_client::Socket>>,
    next_socket: std::cell::Cell<u32>,
    /// The profile's IndexedDB databases (shared by the profile's browsers).
    indexed_db: RefCell<Arc<IndexedDb>>,
    /// The page's compression streams.
    zlib: RefCell<zlib_host::Streams>,
    /// The page's fetches.
    fetches: RefCell<Fetches>,
    /// Messages to the parent (node 0) or to a frame (its node), not yet delivered.
    frame_outbox: RefCell<Vec<(u32, String)>>,
    /// This page's dedicated workers.
    workers: RefCell<Hub>,
    /// The link to the page, when this engine is a dedicated worker's.
    worker_link: RefCell<Option<WorkerLink>>,
    /// Scripts the page inserted after load, fetched and ready to run, in run order.
    dynamic: RefCell<std::collections::VecDeque<DynamicScript>>,
    /// Stylesheets the page inserted after load (`<link rel=stylesheet>`), fetched: (element, text).
    link_sheets: RefCell<std::collections::VecDeque<(usize, String)>>,
    media: RefCell<super::media_host::Media>,
    pub(super) canvases: RefCell<crate::canvas::Canvases>,
}

/// A classic script inserted into the page after load: the element it came from
/// (`0` for none), its URL and its source text.
pub(super) struct DynamicScript {
    pub node: usize,
    pub url: String,
    pub text: String,
    /// For a module: its specifiers and their resolved URLs, one `specifier<TAB>url` per line.
    pub module: Option<String>,
}

impl WebHost {
    /// The next script to run, in the order the page inserted them.
    pub(super) fn take_dynamic(&self) -> Option<DynamicScript> {
        self.dynamic.borrow_mut().pop_front()
    }

    /// The stylesheets inserted since the last call.
    pub(super) fn take_link_sheets(&self) -> Vec<(usize, String)> {
        self.link_sheets.borrow_mut().drain(..).collect()
    }

    pub(super) fn take_requests(&self) -> Vec<PageRequest> {
        std::mem::take(&mut self.requests.borrow_mut())
    }

    pub(super) fn set_local_storage(&self, area: Arc<StorageArea>) {
        *self.local_storage.borrow_mut() = Some(area);
    }

    /// The messages this page posted to its parent or frames, since the last call.
    pub(super) fn take_frame_messages(&self) -> Vec<(u32, String)> {
        std::mem::take(&mut *self.frame_outbox.borrow_mut())
    }

    pub(super) fn set_indexed_db(&self, db: Arc<IndexedDb>) {
        *self.indexed_db.borrow_mut() = db;
    }

    pub(super) fn set_network(&self, network: Arc<crate::networking::NetworkManager>) {
        self.fetches.borrow_mut().set_network(network.clone());
        self.workers.borrow_mut().set_network(network);
    }

    pub(super) fn set_canvas_backend(&self, backend: Arc<dyn crate::canvas::CanvasBackend>) {
        self.canvases.borrow_mut().backend = Some(backend);
    }

    pub(super) fn set_media_backend(&self, backend: Arc<dyn crate::media::MediaBackend>) {
        self.media.borrow_mut().backend = Some(backend);
    }

    pub(super) fn set_worker_link(&self, link: WorkerLink) {
        *self.worker_link.borrow_mut() = Some(link);
    }

    /// Whether a fetch finished that the page has not handled yet.
    pub(super) fn fetches_pending(&self) -> bool {
        self.fetches.borrow().pending()
    }

    /// Whether a worker reported something the page has not handled yet.
    pub(super) fn workers_pending(&self) -> bool {
        self.workers.borrow().pending()
    }

    pub(super) fn set_cookies(&self, cookies: Arc<dyn CookieAccess + Send + Sync>) {
        *self.cookies.borrow_mut() = Some(cookies);
    }
}

/// A number the prelude gave, 0 when it gave none.
fn number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Int(n)) => f64::from(*n),
        Some(Value::Number(n)) => *n,
        _ => 0.0,
    }
}

fn type_error(message: &str) -> Value {
    Value::String(JsStr::from(format!("TypeError: {message}")))
}

/// The bytes behind a typed array, `DataView` or `ArrayBuffer`.
pub(super) fn bytes_of(value: Option<&Value>, heap: &Heap) -> Option<Vec<u8>> {
    let Some(Value::Object(id)) = value else { return None };
    if let Some(view) = heap.typed_view(*id) {
        let start = view.offset;
        let end = start + view.length * view.kind.size();
        return heap.buffer_range(view.buffer, start, end - start).map(Cow::into_owned);
    }
    if let Some(view) = heap.data_view(*id) {
        return heap.buffer_range(view.buffer, view.offset, view.length).map(Cow::into_owned);
    }
    heap.array_buffer_bytes(*id).map(Cow::into_owned)
}

/// A new `Uint8Array` holding `bytes`.
pub(super) fn uint8_array(bytes: Vec<u8>, heap: &mut Heap) -> Value {
    let length = bytes.len();
    let buffer = heap.alloc_array_buffer(bytes);
    Value::Object(heap.alloc_typed_view(TypedView { kind: ElementKind::Uint8, buffer, offset: 0, length, tracking: false }))
}

fn int_arg(args: &[Value], index: usize) -> u32 {
    match args.get(index) {
        Some(Value::Int(n)) => (*n).max(0) as u32,
        Some(Value::Number(n)) if *n >= 0.0 => *n as u32,
        _ => 0,
    }
}

/// Every WebSocket event since the last poll, as a JSON array for the page.
fn poll_sockets_json(host: &WebHost) -> String {
    use crate::networking::websocket::Message;
    use crate::networking::websocket_client::Event;
    fn quote(text: &str) -> String {
        let mut out = String::from("\"");
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }
    let mut parts = Vec::new();
    for (id, socket) in host.sockets.borrow().iter() {
        for event in socket.poll() {
            parts.push(match event {
                Event::Open { protocol } => format!("{{\"id\":{id},\"type\":\"open\",\"protocol\":{}}}", quote(&protocol)),
                Event::Message(Message::Text(text)) => format!("{{\"id\":{id},\"type\":\"message\",\"data\":{}}}", quote(&text)),
                Event::Message(Message::Binary(bytes)) => {
                    let latin1: String = bytes.iter().map(|b| *b as char).collect();
                    format!("{{\"id\":{id},\"type\":\"message\",\"binary\":{}}}", quote(&latin1))
                }
                Event::Message(_) => continue,
                Event::Error(message) => format!("{{\"id\":{id},\"type\":\"error\",\"message\":{}}}", quote(&message)),
                Event::Close { code, reason, clean } => format!("{{\"id\":{id},\"type\":\"close\",\"code\":{code},\"reason\":{},\"clean\":{clean}}}", quote(&reason)),
            });
        }
    }
    format!("[{}]", parts.join(","))
}

impl WebHost {
    /// This tab's `sessionStorage` for `origin`.
    pub(super) fn session_items(&self, origin: &str) -> Vec<(String, String)> {
        self.session_storage.items(origin)
    }
}

/// Defines the host functions as globals.
pub(super) fn install(realm: &mut Realm) {
    for (binding, name, length) in [
        (URL_PARSE, "__celeris_url_parse", 2),
        (URL_SET, "__celeris_url_set", 3),
        (NAVIGATE, "__celeris_navigate", 2),
        (URL_CHANGED, "__celeris_url_changed", 2),
        (TRAVERSE, "__celeris_traverse", 1),
        (OPEN_TAB, "__celeris_open_tab", 2),
        (CONSOLE, "__celeris_console", 2),
        (FAVICON, "__celeris_favicon", 1),
        (MEDIA, "__celeris_media", 5),
        (MEDIA_SUPPORTS, "__celeris_media_supports", 1),
        (CANVAS, "__celeris_canvas", 9),
        (MEDIA_OPEN, "__celeris_media_open", 2),
        (MEDIA_APPEND, "__celeris_media_append", 3),
        (COOKIE_GET, "__celeris_cookie_get", 1),
        (COOKIE_SET, "__celeris_cookie_set", 2),
        (UTF8_ENCODE, "__celeris_utf8_encode", 1),
        (DYNAMIC_READY, "__celeris_dynamic_ready", 3),
        (LINK_SHEET, "__celeris_link_sheet", 2),
        (DYNAMIC_MODULE, "__celeris_dynamic_module", 4),
        (MODULE_REQUESTS, "__celeris_module_requests", 4),
        (HEX_ENCODE, "__celeris_hex_encode", 1),
        (HEX_DECODE, "__celeris_hex_decode", 1),
        (LATIN1_DECODE, "__celeris_latin1_decode", 1),
        (LATIN1_ENCODE, "__celeris_latin1_encode", 1),
        (BASE64_ENCODE, "__celeris_base64_encode", 1),
        (BASE64_DECODE, "__celeris_base64_decode", 1),
        (UTF8_DECODE, "__celeris_utf8_decode", 3),
        (RANDOM_FILL, "__celeris_random_fill", 1),
        (STORAGE, "__celeris_storage", 5),
        (QUEUE_MICROTASK, "__celeris_queue_microtask", 1),
        (CSS_SUPPORTS, "__celeris_css_supports", 2),
        (PARSE_COLOR, "__celeris_parse_color", 1),
        (WS_OPEN, "__celeris_ws_open", 2),
        (WS_SEND, "__celeris_ws_send", 3),
        (WS_CLOSE, "__celeris_ws_close", 3),
        (WS_STATE, "__celeris_ws_state", 1),
        (WS_POLL, "__celeris_ws_poll", 0),
        (IDB, "__celeris_idb", 0),
        (WORKER_START, "__celeris_worker_start", 1),
        (WORKER_POST, "__celeris_worker_post", 2),
        (WORKER_TERMINATE, "__celeris_worker_terminate", 1),
        (WORKER_POLL, "__celeris_worker_poll", 0),
        (WORKER_SELF_POST, "__celeris_worker_self_post", 1),
        (WORKER_FETCH, "__celeris_worker_fetch", 1),
        (WORKER_CLOSE, "__celeris_worker_close", 0),
        (DIGEST, "__celeris_digest", 2),
        (ZLIB_CREATE, "__celeris_zlib_create", 2),
        (ZLIB_WRITE, "__celeris_zlib_write", 3),
        (ZLIB_CLOSE, "__celeris_zlib_close", 1),
        (FETCH_START, "__celeris_fetch_start", 4),
        (FETCH_HEADER, "__celeris_fetch_header", 3),
        (FETCH_BODY, "__celeris_fetch_body", 2),
        (FETCH_TAKE_BODY, "__celeris_fetch_take_body", 1),
        (FETCH_SEND, "__celeris_fetch_send", 1),
        (FRAME_SEND, "__celeris_frame_send", 2),
        (FETCH_POLL, "__celeris_fetch_poll", 0),
    ] {
        let function = realm.heap_mut().alloc_host_function(binding, name, length);
        realm.set_global(name, function);
    }
}

pub(super) fn call(host: &WebHost, binding: u32, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
    let text = |index: usize| match args.get(index) {
        Some(Value::String(text)) => Some(text.to_string()),
        Some(Value::Undefined) | None => None,
        Some(other) => Some(other.to_string()),
    };
    match binding {
        CSS_SUPPORTS => {
            let condition = match (text(0), text(1)) {
                (Some(property), Some(value)) => format!("({property}: {value})"),
                (Some(condition), None) => condition,
                _ => return Ok(Value::Bool(false)),
            };
            Ok(Value::Bool(crate::css::style::supports_matches(&condition)))
        }
        PARSE_COLOR => {
            // Canvas styles serialize as `#rrggbb`, or `rgba(...)` when
            // translucent; `null` for anything that is not a color.
            let source = text(0).unwrap_or_default();
            Ok(match crate::rendering::computed::parse_colour(&source).map(|c| c.rgba()) {
                Some((r, g, b, 255)) => Value::String(JsStr::from(format!("#{r:02x}{g:02x}{b:02x}"))),
                Some((r, g, b, a)) => {
                    let alpha = (f32::from(a) / 255.0 * 1000.0).round() / 1000.0;
                    Value::String(JsStr::from(format!("rgba({r}, {g}, {b}, {alpha})")))
                }
                None => Value::Null,
            })
        }
        WS_OPEN => {
            use crate::networking::websocket_client::Socket;
            let url = text(0).unwrap_or_default();
            let protocols: Vec<String> = text(1).unwrap_or_default().split(',').filter(|p| !p.is_empty()).map(str::to_string).collect();
            let id = host.next_socket.get() + 1;
            host.next_socket.set(id);
            host.sockets.borrow_mut().insert(id, Socket::connect(&url, protocols));
            Ok(Value::Int(id as i32))
        }
        WS_SEND => {
            use crate::networking::websocket::Message;
            let id = int_arg(args, 0);
            let data = text(1).unwrap_or_default();
            let binary = matches!(args.get(2), Some(Value::Bool(true)));
            let message = if binary {
                // Binary data arrives as a string with one byte per character.
                Message::Binary(data.chars().map(|c| c as u32 as u8).collect())
            } else {
                Message::Text(data)
            };
            let sent = host.sockets.borrow().get(&id).is_some_and(|s| s.send(message));
            Ok(Value::Bool(sent))
        }
        WS_CLOSE => {
            let id = int_arg(args, 0);
            let code = int_arg(args, 1).clamp(0, 65535) as u16;
            let reason = text(2).unwrap_or_default();
            if let Some(socket) = host.sockets.borrow().get(&id) {
                socket.close(code, reason);
            }
            Ok(Value::Undefined)
        }
        WS_STATE => {
            let id = int_arg(args, 0);
            let state = host.sockets.borrow().get(&id).map(|s| s.ready_state()).unwrap_or(3);
            Ok(Value::Int(i32::from(state)))
        }
        WS_POLL => Ok(Value::String(JsStr::from(poll_sockets_json(host)))),
        IDB => {
            let db = host.indexed_db.borrow().clone();
            Ok(Value::String(JsStr::from(super::indexed_db_host::call(&db, args))))
        }
        WORKER_START => Ok(Value::Int(host.workers.borrow_mut().start(text(0).unwrap_or_default()) as i32)),
        WORKER_POST => {
            host.workers.borrow().post(int_arg(args, 0), text(1).unwrap_or_default());
            Ok(Value::Undefined)
        }
        WORKER_TERMINATE => {
            host.workers.borrow_mut().terminate(int_arg(args, 0));
            Ok(Value::Undefined)
        }
        WORKER_POLL => Ok(Value::String(JsStr::from(host.workers.borrow().poll_json()))),
        WORKER_SELF_POST => {
            if let Some(link) = host.worker_link.borrow().as_ref() {
                let _ = link.outbox.send(Report::Message(text(0).unwrap_or_default()));
            }
            Ok(Value::Undefined)
        }
        WORKER_FETCH => {
            let network = host.worker_link.borrow().as_ref().and_then(|link| link.network.clone());
            fetch_text(&text(0).unwrap_or_default(), network.as_deref()).map(|s| Value::String(s.into())).map_err(|s| Value::String(s.into()))
        }
        DIGEST => {
            let algorithm: &ring::digest::Algorithm = match text(0).unwrap_or_default().as_str() {
                "SHA-1" => &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
                "SHA-256" => &ring::digest::SHA256,
                "SHA-384" => &ring::digest::SHA384,
                "SHA-512" => &ring::digest::SHA512,
                _ => return Err(Value::String(JsStr::from("NotSupportedError: unsupported digest algorithm".to_string()))),
            };
            let data = bytes_of(args.get(1), heap).unwrap_or_default();
            let digest = ring::digest::digest(algorithm, &data);
            Ok(uint8_array(digest.as_ref().to_vec(), heap))
        }
        ZLIB_CREATE => Ok(Value::Int(host.zlib.borrow_mut().create(&text(0).unwrap_or_default(), &text(1).unwrap_or_default()).map_err(|s| Value::String(s.into()))? as i32)),
        ZLIB_WRITE => {
            let input = bytes_of(args.get(1), heap).unwrap_or_default();
            let finish = matches!(args.get(2), Some(Value::Bool(true)));
            let output = host.zlib.borrow_mut().write(int_arg(args, 0), &input, finish).map_err(|s| Value::String(s.into()))?;
            Ok(uint8_array(output, heap))
        }
        FETCH_START => {
            let id = host.fetches.borrow_mut().begin(
                text(0).unwrap_or_default(),
                text(1).unwrap_or_else(|| "GET".to_string()),
                matches!(args.get(2), Some(Value::Bool(true))),
                matches!(args.get(3), Some(Value::Bool(true))),
            );
            Ok(Value::Int(id as i32))
        }
        FETCH_HEADER => {
            host.fetches.borrow_mut().header(int_arg(args, 0), text(1).unwrap_or_default(), text(2).unwrap_or_default());
            Ok(Value::Undefined)
        }
        FETCH_BODY => {
            let body = bytes_of(args.get(1), heap).unwrap_or_default();
            host.fetches.borrow_mut().body(int_arg(args, 0), body);
            Ok(Value::Undefined)
        }
        FRAME_SEND => {
            host.frame_outbox.borrow_mut().push((int_arg(args, 0), text(1).unwrap_or_default()));
            Ok(Value::Undefined)
        }
        FETCH_SEND => {
            host.fetches.borrow_mut().send(int_arg(args, 0));
            Ok(Value::Undefined)
        }
        FETCH_POLL => Ok(Value::String(JsStr::from(host.fetches.borrow().poll_json()))),
        FETCH_TAKE_BODY => {
            let bytes = host.fetches.borrow().take_body(int_arg(args, 0));
            Ok(uint8_array(bytes, heap))
        }
        ZLIB_CLOSE => {
            host.zlib.borrow_mut().close(int_arg(args, 0));
            Ok(Value::Undefined)
        }
        WORKER_CLOSE => {
            if let Some(link) = host.worker_link.borrow().as_ref() {
                link.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(Value::Undefined)
        }
        QUEUE_MICROTASK => {
            heap.enqueue_microtask(args.first().cloned().unwrap_or(Value::Undefined));
            Ok(Value::Undefined)
        }
        URL_PARSE => {
            let input = text(0).unwrap_or_default();
            let base = match text(1) {
                Some(base) => match Url::parse(&base) {
                    Ok(base) => Some(base),
                    Err(_) => return Ok(Value::Null),
                },
                None => None,
            };
            Ok(match Url::parse_with_base(&input, base.as_ref()) {
                Ok(url) => record(&url, heap),
                Err(_) => Value::Null,
            })
        }
        URL_SET => {
            let Ok(mut url) = Url::parse(&text(0).unwrap_or_default()) else {
                return Ok(Value::Null);
            };
            let value = text(2).unwrap_or_default();
            match text(1).as_deref() {
                Some("href") => {
                    if url.set_href(&value).is_err() {
                        return Err(Value::String(JsStr::from(format!("TypeError: Failed to set the 'href' property on 'URL': Invalid URL '{value}'"))));
                    }
                }
                Some("protocol") => url.set_protocol(&value),
                Some("username") => url.set_username(&value),
                Some("password") => url.set_password(&value),
                Some("host") => url.set_host(&value),
                Some("hostname") => url.set_hostname(&value),
                Some("port") => url.set_port(&value),
                Some("pathname") => url.set_pathname(&value),
                Some("search") => url.set_search(&value),
                Some("query") => url.set_query_raw((!value.is_empty()).then_some(value)),
                Some("hash") => url.set_hash(&value),
                _ => return Err(Value::String(JsStr::from("TypeError: unknown URL component".to_string()))),
            }
            Ok(record(&url, heap))
        }
        NAVIGATE | URL_CHANGED => {
            let url = text(0).unwrap_or_default();
            let replace = matches!(args.get(1), Some(Value::Bool(true)));
            let request = if binding == NAVIGATE { PageRequest::Navigate { url, replace } } else { PageRequest::UrlChanged { url, replace } };
            host.requests.borrow_mut().push(request);
            Ok(Value::Undefined)
        }
        OPEN_TAB => {
            let url = text(0).unwrap_or_default();
            let background = matches!(args.get(1), Some(Value::Bool(true)));
            host.requests.borrow_mut().push(PageRequest::OpenTab { url, background });
            Ok(Value::Undefined)
        }
        FAVICON => {
            let url = text(0).unwrap_or_default();
            host.requests.borrow_mut().push(PageRequest::Favicon { url });
            Ok(Value::Undefined)
        }
        MEDIA => {
            let action = text(1).unwrap_or_default();
            Ok(host.media.borrow_mut().call(number(args.first()) as u64, &action, number(args.get(2)), number(args.get(3)), number(args.get(4))))
        }
        CANVAS => {
            use crate::canvas::Answer;
            let action = text(0).unwrap_or_default();
            let lists = [2, 3, 4].map(|i| match args.get(i) {
                Some(Value::Array(id)) => heap.array_elements(*id).unwrap_or_default().iter().flat_map(|n| (number(Some(n)) as f32).to_ne_bytes()).collect(),
                list => bytes_of(list, heap).unwrap_or_default(),
            });
            let answer = host.canvases.borrow_mut().call(&action, number(args.get(1)) as u32, lists.each_ref().map(Vec::as_slice), [5, 6, 7, 8].map(|i| number(args.get(i))));
            Ok(match answer {
                Answer::None => Value::Undefined,
                Answer::Flag(yes) => Value::Bool(yes),
                Answer::Number(n) => Value::Number(f64::from(n)),
                Answer::Bytes(bytes) => uint8_array(bytes, heap),
            })
        }
        MEDIA_SUPPORTS => Ok(Value::Bool(host.media.borrow().supports(&text(0).unwrap_or_default()))),
        MEDIA_OPEN => {
            let file = bytes_of(args.first(), heap);
            Ok(Value::Number(host.media.borrow_mut().open(file, matches!(args.get(1), Some(Value::Bool(true)))) as f64))
        }
        MEDIA_APPEND => {
            let bytes = bytes_of(args.get(2), heap).ok_or_else(|| type_error("The provided value is not of type '(ArrayBuffer or ArrayBufferView)'"))?;
            let wrong = host.media.borrow().append(number(args.first()) as u64, number(args.get(1)) as usize, &bytes);
            Ok(Value::String(JsStr::from(wrong)))
        }
        TRAVERSE => {
            let delta = match args.first() {
                Some(Value::Int(n)) => *n,
                Some(Value::Number(n)) if n.is_finite() => *n as i32,
                _ => 0,
            };
            host.requests.borrow_mut().push(PageRequest::Traverse { delta });
            Ok(Value::Undefined)
        }
        COOKIE_GET => {
            let cookies = host.cookies.borrow().clone();
            Ok(Value::String(JsStr::from(cookies.map(|jar| jar.document_cookie(&text(0).unwrap_or_default())).unwrap_or_default())))
        }
        COOKIE_SET => {
            if let Some(jar) = host.cookies.borrow().clone() {
                jar.set_document_cookie(&text(0).unwrap_or_default(), &text(1).unwrap_or_default());
            }
            Ok(Value::Undefined)
        }
        UTF8_ENCODE => Ok(uint8_array(text(0).unwrap_or_default().into_bytes(), heap)),
        DYNAMIC_READY => {
            let script = DynamicScript {
                node: int_arg(args, 0) as usize,
                url: text(1).unwrap_or_default(),
                text: text(2).unwrap_or_default(),
                module: None,
            };
            host.dynamic.borrow_mut().push_back(script);
            Ok(Value::Undefined)
        }
        DYNAMIC_MODULE => {
            let script = DynamicScript {
                node: int_arg(args, 0) as usize,
                url: text(1).unwrap_or_default(),
                text: text(2).unwrap_or_default(),
                module: Some(text(3).unwrap_or_default()),
            };
            host.dynamic.borrow_mut().push_back(script);
            Ok(Value::Undefined)
        }
        MODULE_REQUESTS => match liora::realm::Realm::module_requests(&text(0).unwrap_or_default()) {
            Ok(requests) => {
                let failed = |what: String| Value::String(JsStr::from(format!("TypeError: {what}")));
                let url = text(1).unwrap_or_default();
                let mut map = crate::import_map::ImportMap::default();
                if let Ok(base) = crate::networking::Uri::parse(&text(3).unwrap_or_default()) {
                    text(2).unwrap_or_default().split('\0').filter(|json| !json.is_empty()).for_each(|json| map.add(json, &base));
                }
                let mut lines = Vec::with_capacity(requests.len());
                for specifier in requests {
                    let target = map.resolve(&specifier, &url).ok_or_else(|| failed(format!("cannot resolve module specifier '{specifier}'")))?;
                    lines.push(format!("{specifier}\t{target}"));
                }
                Ok(Value::String(JsStr::from(lines.join("\n"))))
            }
            Err(error) => Err(Value::String(JsStr::from(format!("SyntaxError: {}", error.to_string())))),
        },
        LINK_SHEET => {
            host.link_sheets.borrow_mut().push_back((int_arg(args, 0) as usize, text(1).unwrap_or_default()));
            Ok(Value::Undefined)
        }
        HEX_ENCODE => {
            let bytes = bytes_of(args.first(), heap).unwrap_or_default();
            let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            Ok(Value::String(JsStr::from(text)))
        }
        LATIN1_DECODE => {
            let text = text(0).unwrap_or_default();
            let bytes: Vec<u8> = text.chars().map(|c| (c as u32 & 0xff) as u8).collect();
            Ok(uint8_array(bytes, heap))
        }
        LATIN1_ENCODE => {
            let bytes = bytes_of(args.first(), heap).unwrap_or_default();
            Ok(Value::String(bytes.iter().map(|&b| b as char).collect::<String>().into()))
        }
        BASE64_ENCODE => {
            let bytes = bytes_of(args.first(), heap).unwrap_or_default();
            Ok(Value::String(JsStr::from(base64_encode(&bytes))))
        }
        BASE64_DECODE => {
            let text = text(0).unwrap_or_default();
            Ok(uint8_array(base64_decode(&text), heap))
        }
        HEX_DECODE => {
            let text = text(0).unwrap_or_default();
            let bytes: Vec<u8> = text.as_bytes().chunks(2).filter_map(|pair| std::str::from_utf8(pair).ok().and_then(|h| u8::from_str_radix(h, 16).ok())).collect();
            Ok(uint8_array(bytes, heap))
        }
        UTF8_DECODE => {
            let mut bytes = match args.first() {
                None | Some(Value::Undefined) => Vec::new(),
                source => bytes_of(source, heap).ok_or_else(|| type_error("The provided value is not of type '(ArrayBuffer or ArrayBufferView)'"))?,
            };
            let fatal = matches!(args.get(1), Some(Value::Bool(true)));
            let ignore_bom = matches!(args.get(2), Some(Value::Bool(true)));
            if !ignore_bom && bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
                bytes.drain(..3);
            }
            match String::from_utf8(bytes) {
                Ok(decoded) => Ok(Value::String(JsStr::from(decoded))),
                Err(_) if fatal => Err(type_error("The encoded data was not valid utf-8")),
                Err(invalid) => Ok(Value::String(JsStr::from(String::from_utf8_lossy(invalid.as_bytes()).into_owned()))),
            }
        }
        RANDOM_FILL => {
            let view = match args.first() {
                Some(Value::Object(id)) => heap.typed_view(*id),
                _ => None,
            };
            let Some(view) = view.filter(|v| !matches!(v.kind, ElementKind::Float32 | ElementKind::Float64)) else {
                return Err(Value::String(JsStr::from("TypeMismatchError: The provided ArrayBufferView is not an integer array".to_string())));
            };
            let length = view.length * view.kind.size();
            if length > 65_536 {
                return Err(Value::String(JsStr::from(format!(
                    "QuotaExceededError: The ArrayBufferView's byte length ({length}) exceeds the number of bytes of entropy available via this API (65536)"
                ))));
            }
            let mut random = vec![0u8; length];
            ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut random)
                .map_err(|_| Value::String(JsStr::from("OperationError: no randomness available".to_string())))?;
            if let Some(target) = heap.array_buffer_bytes_mut(view.buffer).and_then(|b| b.get_mut(view.offset..view.offset + length)) {
                target.copy_from_slice(&random);
            }
            Ok(args.first().cloned().unwrap_or(Value::Undefined))
        }
        STORAGE => {
            let local = host.local_storage.borrow().clone();
            let area: &StorageArea = match (text(0).as_deref(), local.as_deref()) {
                (Some("local"), Some(shared)) => shared,
                _ => &host.session_storage,
            };
            let origin = text(2).unwrap_or_default();
            if origin == "null" {
                return Err(Value::String(JsStr::from("SecurityError: Storage is disabled inside 'data:' URLs and opaque origins".to_string())));
            }
            let key = text(3).unwrap_or_default();
            Ok(match text(1).as_deref() {
                Some("get") => area.get(&origin, &key).map(|s| Value::String(s.into())).unwrap_or(Value::Null),
                Some("set") => {
                    area.set(&origin, &key, &text(4).unwrap_or_default()).map_err(|_| {
                        Value::String(JsStr::from("QuotaExceededError: Failed to execute 'setItem' on 'Storage': the quota has been exceeded".to_string()))
                    })?;
                    Value::Undefined
                }
                Some("remove") => {
                    area.remove(&origin, &key);
                    Value::Undefined
                }
                Some("clear") => {
                    area.clear(&origin);
                    Value::Undefined
                }
                Some("key") => area.key(&origin, key.parse().unwrap_or(usize::MAX)).map(|s| Value::String(s.into())).unwrap_or(Value::Null),
                Some("length") => Value::Int(area.len(&origin) as i32),
                _ => return Err(type_error("unknown storage operation")),
            })
        }
        _ => Err(Value::String(JsStr::from("TypeError: unknown host function".to_string()))),
    }
}

/// The URL's components as a plain object.
fn record(url: &Url, heap: &mut Heap) -> Value {
    let object = heap.alloc_object();
    let port = url.port().map(|p| p.to_string()).unwrap_or_default();
    for (key, value) in [
        ("href", url.to_string()),
        ("origin", url.origin()),
        ("protocol", url.protocol()),
        ("username", url.username().to_string()),
        ("password", url.password().to_string()),
        ("host", url.host()),
        ("hostname", url.hostname()),
        ("port", port),
        ("pathname", url.pathname()),
        ("search", url.search()),
        ("query", url.query().unwrap_or_default().to_string()),
        ("hash", url.hash()),
    ] {
        heap.set_prop(object, key, Value::String(JsStr::from(value)));
    }
    Value::Object(object)
}

const BASE64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(BASE64_ALPHABET[(n >> 18 & 63) as usize] as char);
        out.push(BASE64_ALPHABET[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 { BASE64_ALPHABET[(n >> 6 & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { BASE64_ALPHABET[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// Decodes base64 text whose characters the page has already checked: bits
/// accumulate six at a time and whole bytes are emitted.
fn base64_decode(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut value) = (0u32, 0u32);
    for c in text.bytes() {
        let Some(index) = BASE64_ALPHABET.iter().position(|&a| a == c) else { continue };
        value = (value << 6) | index as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((value >> bits) & 255) as u8);
        }
    }
    out
}
