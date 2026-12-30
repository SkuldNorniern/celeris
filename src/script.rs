//! Script execution boundary. The page pipeline talks to [`ScriptEngine`];
//! which JavaScript engine runs behind it is a build choice.
//!
//! - `liora` (default): Liora. Each page gets one realm its scripts share,
//!   with `window` and `self` naming the global object and initial live
//!   document lookup, attribute and text-insertion methods.
//! - `legacy-js`: the old built-in evaluator, kept until Liora has DOM host objects.
//! - neither: scripts are skipped.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use crate::dom;

#[cfg(feature = "liora")]
mod dom_host;
#[cfg(feature = "liora")]
mod web_host;
mod media_host;
mod indexed_db_host;
mod worker_host;
mod memory;
mod watchdog;
pub(crate) mod profile;
mod zlib_host;
pub(crate) mod dom_tree;

/// `(level, message)` pairs from `console.*`.
pub type ConsoleSender = Sender<(String, String)>;

/// The page's view of the cookie jar (`document.cookie`).
pub trait CookieAccess {
    fn document_cookie(&self, url: &str) -> String;
    fn set_document_cookie(&self, url: &str, text: &str);
}

/// What a click did in the page.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PointerOutcome {
    /// Whether a script prevented the click's default action.
    pub prevented: bool,
    /// The address a link the click was on leads to, when it was not prevented.
    pub navigate: Option<String>,
    /// The node the click fired on (its default action runs there); 0 when no click fired.
    pub target: usize,
    /// The address a link the click was on leads to in a new tab, when it was not prevented.
    pub open_tab: Option<String>,
    /// Whether the page's scripts could not run, so no event fired.
    pub refused: bool,
}

/// Something a page asked of the browser it runs in.
#[derive(Clone, Debug, PartialEq)]
pub enum PageRequest {
    /// Load `url` (`location.href = ...`, `location.assign/replace/reload`).
    /// With `replace`, the new page takes the current history entry.
    Navigate { url: String, replace: bool },
    /// Load what `url` answers to the form `post`, in a new tab when `new_tab` is set.
    Submit { url: String, post: crate::FormPost, new_tab: bool },
    /// The document's URL changed without a load (`history.pushState`,
    /// `replaceState`, fragment changes): update the address and history.
    UrlChanged { url: String, replace: bool },
    /// Move through session history by `delta` entries beyond the ones
    /// this document created (`history.back()` to the previous page).
    Traverse { delta: i32 },
    /// Open `url` in a new tab: `window.open`, or a link or form whose `target` names a
    /// window other than the current one. `background` asks that the tab not take focus.
    OpenTab { url: String, background: bool },
    /// The page's icon: the address of its `<link rel="icon">`, or `/favicon.ico`.
    Favicon { url: String },
    /// A `<select>` was clicked: the host shows a popup of `options`, in order, with the option at
    /// `selected` marked. `rect` is the select's box in page coordinates. The chosen index is an
    /// index into `options`, for `Browser::select_choose`.
    SelectPopup { options: Vec<SelectOptionInfo>, selected: usize, rect: [f32; 4] },
}

/// One option of a `<select>` popup.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectOptionInfo {
    /// The option's text, whitespace collapsed.
    pub label: String,
    /// Disabled by its own `disabled` attribute or by its `<optgroup>`'s.
    pub disabled: bool,
    /// The `label` of the `<optgroup>` the option is in, if any.
    pub group: Option<String>,
}

pub trait ScriptEngine {
    /// Shared interruption signal for the page's bytecode execution.
    fn set_interrupt_flag(&mut self, _flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>) {}

    /// Sets the most private bytes the process may commit for the page's scripts (0 for none).
    /// Scripts that would start while the process is over it are not run, and a running one is
    /// stopped. Defaults to 4 GB, or half of the free memory at first use.
    fn set_memory_limit(&mut self, _bytes: u64) {}

    /// Whether the page was stopped for memory since this was last asked; the first call after a stop returns true.
    fn take_memory_stop(&mut self) -> bool {
        false
    }

    /// Forgets the previous page's scripts; called before a page's first one.
    fn begin_page(&mut self) {}

    /// The URL and viewport the next bound document reports to scripts.
    fn set_page(&mut self, _url: &str, _viewport: (u32, u32)) {}

    /// The viewport changed: the page's media queries are re-evaluated.
    fn set_viewport(&mut self, _width: u32, _height: u32) {}

    /// The profile's `localStorage`.
    fn set_local_storage(&mut self, _area: std::sync::Arc<crate::storage::StorageArea>) {}

    /// The profile's IndexedDB databases.
    fn set_indexed_db(&mut self, _db: std::sync::Arc<crate::indexed_db::IndexedDb>) {}

    /// Runs a call the host makes into the page's helpers (pointer and wheel dispatch).
    fn run_host_call(&mut self, _call: &str) {}

    /// A flag the page's helpers set while handling a host call, such as "prevented".
    fn host_flag(&self, _name: &str) -> bool {
        false
    }

    /// A number the page's helpers left in a global, such as a node id; 0 when unset.
    fn host_number(&self, _name: &str) -> usize {
        0
    }

    /// A string the page's helpers left in a global; empty when unset.
    fn host_text(&self, _name: &str) -> String {
        String::new()
    }

    /// Dispatches a click at DOM node `node`, at page point `(x, y)`: pointerdown,
    /// mousedown, pointerup, mouseup and click, then the link default action when the
    /// page did not prevent it.
    fn dispatch_click(&mut self, _node: u32, _x: f32, _y: f32) -> PointerOutcome {
        PointerOutcome::default()
    }

    /// Presses the pointer on DOM node `node` at page point `(x, y)`: pointerdown and
    /// mousedown fire. Returns whether mousedown was prevented.
    fn dispatch_pointer_down(&mut self, _node: u32, _x: f32, _y: f32, _button: u8, _clicks: u32) -> bool {
        false
    }

    /// Releases the pointer on `node`: pointerup and mouseup fire, then click on the common
    /// ancestor of the press and release elements when the press began on a related one.
    fn dispatch_pointer_up(&mut self, _node: u32, _x: f32, _y: f32, _button: u8) -> PointerOutcome {
        PointerOutcome::default()
    }

    /// Fires contextmenu at `node`: whether the page cancelled it, and the absolute address of the
    /// nearest link.
    fn dispatch_context_menu(&mut self, _node: u32, _x: f32, _y: f32) -> (bool, Option<String>) {
        (false, None)
    }

    /// This tab's `sessionStorage` for `origin`.
    fn session_items(&self, _origin: &str) -> Vec<(String, String)> {
        Vec::new()
    }

    /// What the page's scripts hold, in bytes.
    fn held_bytes(&self) -> u64 {
        0
    }

    /// Marks this engine as an iframe's: its page sees a parent window.
    fn set_in_frame(&mut self, _in_frame: bool) {}

    /// The next page may play sound before the user acts on it.
    fn set_user_active(&mut self) {}

    /// Messages the page posted to its parent (node 0) or to one of its frames
    /// (that frame's node), since the last call.
    fn take_frame_messages(&mut self) -> Vec<(u32, String)> {
        Vec::new()
    }

    /// Delivers a message from the parent (node 0) or from the frame at `node`.
    /// Reports whether the page ran it.
    fn deliver_frame_message(&mut self, _node: u32, _text: &str) -> bool {
        false
    }

    /// The profile's network, which dedicated workers fetch their scripts with.
    fn set_network(&mut self, _network: std::sync::Arc<crate::networking::NetworkManager>) {}

    /// What plays the page's video and sound.
    fn set_media_backend(&mut self, _backend: std::sync::Arc<dyn crate::media::MediaBackend>) {}
    fn set_canvas_backend(&mut self, _backend: std::sync::Arc<dyn crate::canvas::CanvasBackend>) {}

    /// Makes this engine a dedicated worker's: its messages go to the page through `link`.
    fn set_worker_link(&mut self, _link: worker_host::WorkerLink) {}

    /// Where `document.cookie` reads and writes.
    fn set_cookie_access(&mut self, _cookies: std::sync::Arc<dyn CookieAccess + Send + Sync>) {}

    /// Runs one classic script. `origin` names it in errors (URL or "inline").
    fn run_script(&mut self, source: &str, origin: &str) -> Result<(), String>;

    /// The specifiers an ES module requests, or `None` if this engine does
    /// not run modules.
    fn module_requests(&mut self, _source: &str) -> Option<Result<Vec<String>, String>> {
        None
    }

    /// Whether the module at `url` already ran in this page.
    fn linked_modules(&self) -> std::collections::HashSet<String> {
        Default::default()
    }

    fn has_module(&self, _url: &str) -> bool {
        false
    }

    /// Links and runs the module graph rooted at `entry`; `modules` holds
    /// (url, source, specifier -> resolved url) for each module not yet run.
    fn run_modules(&mut self, _entry: &str, _modules: Vec<ModuleSource>) -> Result<(), String> {
        Err("modules are not supported by this script engine".into())
    }

    /// Makes the document visible to scripts, where the engine supports it.
    fn bind_document(&mut self, _document: Rc<RefCell<dom::Node>>) {}

    /// The page's layout, which its geometry reads lay out on demand.
    fn set_layout_service(&mut self, _layout: Rc<crate::rendering::LayoutService>) {}

    /// Fires `DOMContentLoaded`, where the engine supports events.
    fn dom_content_loaded(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// Runs the timers and messages that are due, up to a budget, so work
    /// scheduled by scripts that ran since the last call happens. Reports
    /// whether any task ran (the page may have changed).
    fn run_tasks(&mut self) -> bool {
        false
    }

    /// Runs the timers and messages whose time has come by the clock. Reports
    /// whether any ran.
    fn pump_due(&mut self) -> bool {
        false
    }

    fn set_console_sender(&mut self, sender: ConsoleSender);

    /// `import()` requests the engine is waiting on, taken once: (request id, specifier, referrer).
    /// An empty referrer is a classic script, resolved against the page.
    fn take_import_requests(&mut self) -> Vec<(u32, String, String)> {
        Vec::new()
    }

    /// Runs the promise jobs the host callbacks queued (after a timer, an event, a completed request).
    fn microtask_checkpoint(&mut self) {}

    /// Completes an import request with the modules it needs, the requested one first, or with an error.
    fn finish_import(&mut self, _id: u32, _result: Result<Vec<ModuleSource>, String>) -> Result<(), String> {
        Ok(())
    }

    /// The element `document.currentScript` names while a script runs.
    fn set_current_script(&mut self, _node: Option<usize>) {}

    /// Requests the page made since the last call.
    fn take_page_requests(&mut self) -> Vec<PageRequest> {
        Vec::new()
    }

    /// Fires a non-bubbling event (`load`, `error`) at a node.
    fn fire_event(&mut self, _node: usize, _event_type: &str) {}

    /// Node IDs of the `<script>` elements page scripts created.
    fn created_scripts(&self) -> Vec<usize> {
        Vec::new()
    }

    /// Fires a bubbling, cancelable event of `event_type` at a node, as the
    /// user doing it would. False if a listener called `preventDefault()`.
    fn dispatch_event(&mut self, _node: usize, _event_type: &str) -> bool {
        true
    }
}

/// One fetched ES module.
pub struct ModuleSource {
    pub url: String,
    pub source: String,
    pub resolved: std::collections::HashMap<String, String>,
}

pub fn default_engine() -> Box<dyn ScriptEngine> {
    #[cfg(feature = "liora")]
    {
        Box::new(liora_engine::LioraEngine::default())
    }
    #[cfg(all(not(feature = "liora"), feature = "legacy-js"))]
    {
        Box::new(legacy::LegacyEngine::default())
    }
    #[cfg(not(any(feature = "liora", feature = "legacy-js")))]
    {
        Box::new(NoScript::default())
    }
}

/// The document's own scripts have run, and everything it needs is loaded.
pub(crate) const INTERACTIVE: &str = "document.readyState = 'interactive'; __celeris_fire(document, 'DOMContentLoaded', true);";
pub(crate) const COMPLETE: &str = "document.readyState = 'complete'; __celeris_fire(window, 'load', false); __celeris_refresh();";

/// Drops terminal colour codes from engine error text.
pub(crate) fn plain(text: &str) -> String {
    liora::diagnostics::without_colors(text).trim().to_string()
}

#[cfg(feature = "liora")]
mod liora_engine {
    use super::{ConsoleSender, ScriptEngine, memory, plain};
    use liora::host::HostHooks;
    use super::{dom_host::DocumentHost, dom, web_host::WebHost, Rc, RefCell};
    use liora::runtime::{Heap, Value};

    use liora::realm::Realm;

    pub struct LioraEngine {
        console: Option<ConsoleSender>,
        realm: Realm,
        document: Option<Rc<DocumentHost>>,
        layout: Option<Rc<crate::rendering::LayoutService>>,
        interrupt: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
        url: String,
        viewport: (u32, u32),
        web: Rc<WebHost>,
        in_frame: bool,
        user_active: bool,
        watch: std::sync::Arc<super::watchdog::Watch>,
        imports: Rc<RefCell<Vec<(u32, String, String)>>>,
        /// The process's private bytes after the last collection.
        settled_at: u64,
    }

    impl Default for LioraEngine {
        fn default() -> Self {
            Self {
                console: None,
                in_frame: false,
                user_active: false,
                realm: page_realm(),
                document: None,
                layout: None,
                interrupt: None,
                url: "about:blank".to_string(),
                imports: Rc::new(RefCell::new(Vec::new())),
                viewport: (1280, 800),
                web: Rc::new(WebHost::default()),
                watch: super::watchdog::Watch::new_page(),
                settled_at: memory::private_bytes().unwrap_or(0),
            }
        }
    }


    /// Events and timers for the page, in JavaScript.
    const PRELUDE: &str = include_str!("script/dom_prelude.js");

    /// `location`, `navigator`, `URL` and the rest of the Web platform pages expect.
    const WEB_PRELUDE: &str = include_str!("script/web_prelude.js");

    /// The clock, marks, measures and the navigation timing.
    const PERFORMANCE_PRELUDE: &str = include_str!("script/performance_prelude.js");

    /// Headers, Blob, FormData, Request, Response, fetch and XMLHttpRequest.
    const FETCH_PRELUDE: &str = include_str!("script/fetch_prelude.js");

    /// The Streams API and the text stream classes.
    const STREAMS_PRELUDE: &str = include_str!("script/streams_prelude.js");

    /// Structured-clone encoding for values that cross as text (IndexedDB, messages).
    const CLONE_PRELUDE: &str = include_str!("script/clone_prelude.js");

    /// `indexedDB`, over the profile's databases in the host.
    const INDEXED_DB_PRELUDE: &str = include_str!("script/indexeddb_prelude.js");

    /// `Worker`, over the dedicated workers in the host.
    const WORKER_PRELUDE: &str = include_str!("script/worker_prelude.js");

    /// `window.parent`, `top`, and iframes' `contentWindow.postMessage`.
    const FRAMES_PRELUDE: &str = include_str!("script/frames_prelude.js");

    /// Pointer events and the default actions of clicks (`__celeris_click`).
    /// Ranges, the document selection and the selectionchange event.
    const RANGE_PRELUDE: &str = include_str!("script/range_prelude.js");
    /// What the element interfaces add to `Element`: reflected attributes, tables, dialogs.
    const ELEMENTS_PRELUDE: &str = include_str!("script/elements_prelude.js");
    /// `document.write` and its kin.
    const WRITE_PRELUDE: &str = include_str!("script/write_prelude.js");
    const POINTER_PRELUDE: &str = include_str!("script/pointer_prelude.js");
    const SCROLL_PRELUDE: &str = include_str!("script/scroll_prelude.js");
    /// Element geometry, the scroll and resize events, and the observers that follow the layout.
    const MOTION_PRELUDE: &str = include_str!("script/motion_prelude.js");
    const PLATFORM_PRELUDE: &str = include_str!("script/platform_prelude.js");
    const FONTS_PRELUDE: &str = include_str!("script/fonts_prelude.js");
    const MEDIA_PRELUDE: &str = include_str!("script/media_prelude.js");
    /// `CanvasRenderingContext2D`, `OffscreenCanvas`, `ImageBitmap` and `Path2D`.
    const CANVAS_PRELUDE: &str = include_str!("script/canvas_prelude.js");
    const LAYOUT_PRELUDE: &str = include_str!("script/layout_prelude.js");
    const CONSOLE_PRELUDE: &str = include_str!("script/console_prelude.js");

    /// The document finished parsing and its scripts ran: the load events
    /// fire as separate tasks, so microtasks queued by one run before the next.
    const LOADED: [&str; 2] = [
        super::INTERACTIVE,
        super::COMPLETE,
    ];

    /// One timer task: the earliest timer due within the delay runs; the
    /// global reports whether one did.
    const NEXT_TIMER: &str = "__celeris_timer_ran = __celeris_run_timer(5000);";

    /// The earliest timer whose time has come by the clock.
    const DUE_TIMER: &str = "__celeris_timer_ran = __celeris_run_due();";

    /// The earliest zero-delay message task, if one is queued.
    const IMMEDIATE_TIMER: &str = "__celeris_timer_ran = __celeris_run_timer(0, true);";

    /// Timers run after load, one task each; a page that keeps scheduling
    /// is cut off here.
    const TIMER_TASKS: usize = 1000;
    /// Time one pump may spend running tasks; the rest waits for the next tick.
    const TICK_BUDGET: std::time::Duration = std::time::Duration::from_millis(50);
    /// A task that runs longer than this is reported (the watchdog).
    /// Scripts at least this long have their parse-and-run time logged.
    const LARGE_SCRIPT: usize = 100 * 1024;
    const LONG_TASK: std::time::Duration = std::time::Duration::from_millis(200);

    /// A realm whose global object is also `window`, `self` and friends.
    /// The click results the page left in its globals after a pointer event.
    fn pointer_outcome(realm: &Realm) -> super::PointerOutcome {
        let prevented = realm.get_global("__celeris_click_prevented") == Value::Bool(true);
        let navigate = match realm.get_global("__celeris_click_navigate") {
            Value::String(url) if !url.is_empty() => Some(url.to_string()),
            _ => None,
        };
        let target = match realm.get_global("__celeris_click_target") {
            Value::Number(n) if n > 0.0 => n as usize,
            Value::Int(n) if n > 0 => n as usize,
            _ => 0,
        };
        let open_tab = match realm.get_global("__celeris_click_open") {
            Value::String(url) if !url.is_empty() => Some(url.to_string()),
            _ => None,
        };
        super::PointerOutcome { prevented, navigate, target, open_tab, refused: false }
    }

    fn page_realm() -> Realm {
        liora::runtime::zone::use_system();
        let mut realm = Realm::new();
        // A page may allocate up to 2 GB before its script is stopped (liora reports OOM first).
        realm.set_heap_limit(Some(2048 << 20));
        let global = realm.global();
        for name in ["window", "self", "frames", "parent", "top"] {
            realm.set_global(name, global.clone());
        }
        realm
    }

    struct ConsoleHost {
        console: Option<ConsoleSender>,
        web: Rc<WebHost>,
        document: Option<Rc<DocumentHost>>,
        imports: Rc<RefCell<Vec<(u32, String, String)>>>,
    }

    impl ConsoleHost {
    fn say(&self, level: &str, message: String) {
        if super::profile::enabled() {
            super::profile::record(super::profile::CONSOLE, std::time::Duration::ZERO);
        }
        log::info!(target: "console", "{}", message);
        if let Some(console) = &self.console {
            let _ = console.send((level.to_string(), message));
        }
    }

    fn call_binding(&self, binding: u32, this: &Value, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
        let started = super::profile::enabled().then(std::time::Instant::now);
        let result = if binding == super::web_host::CONSOLE {
            let part = |at: usize| match args.get(at) {
                Some(Value::String(text)) => text.to_string(),
                _ => String::new(),
            };
            self.say(&part(0), part(1));
            Ok(Value::Undefined)
        } else if let (super::dom_host::CANVAS_SOURCE, Some(document)) = (binding, &self.document) {
            document.canvas_source(&self.web.canvases, args, heap)
        } else if binding >= super::web_host::FIRST {
            super::web_host::call(&self.web, binding, args, heap)
        } else {
            self.document.as_ref().ok_or_else(|| Value::String("TypeError: document is unavailable".into()))?
                .call(binding, this, args, heap)
        };
        if let Some(started) = started {
            super::profile::record(binding, started.elapsed());
            super::profile::report_if_due(super::profile::label);
        }
        result
    }
    }

    impl HostHooks for ConsoleHost {
        fn import_module(&self, specifier: &str, referrer: &str, request: liora::host::ImportRequestId) -> bool {
            self.imports.borrow_mut().push((request.0, specifier.to_string(), referrer.to_string()));
            true
        }

        fn named(&self, object: usize, key: &str, heap: &mut Heap) -> Option<Value> {
            self.document.as_ref()?.named(object, key, heap)
        }

        fn collect(&self, heap: &mut Heap) {
            match &self.document {
                Some(document) => document.collect(heap),
                None => heap.collect(&mut |_| Vec::new()),
            };
        }

        fn call(&self, binding: u32, this: &Value, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
            // A host call can re-enter the script engine (a listener, a timer), so it may nest.
            crate::stack::grow(|| self.call_binding(binding, this, args, heap))
        }


        fn print(&self, args: &[&str]) {
            self.say("log", args.join(" "));
        }
    }

    impl LioraEngine {
        /// Runs engine-provided shim code under the name `celeris:<origin>`. Liora's native mode
        /// drops the script name (its frames then print as `<anonymous>`), so the shim is run as
        /// a named script; its functions then show their file in stacks, and the source is shown.
        fn run_native_script(&mut self, source: &str, origin: &str) -> Result<(), String> {
            let host = ConsoleHost {
                console: self.console.clone(),
                web: Rc::clone(&self.web),
                document: self.document.clone(),
                imports: Rc::clone(&self.imports),
            };
            let name = format!("celeris:{}", origin.replace(' ', "-"));
            self.realm
                .run_script_named(&host, &name, source)
                .map_err(|e| format!("{}: {}", origin, plain(&e.to_string())))
        }

        /// Runs timers with `next` (one task each) until none is due or the
        /// task budget is spent; a throwing timer is logged and skipped.
        /// Runs `next` until it reports nothing more is due, or `budget` is spent (live pumps only).
        fn drain_tasks(&mut self, next: &str, budget: Option<std::time::Duration>) -> bool {
            let started = std::time::Instant::now();
            let mut ran = false;
            for _ in 0..TIMER_TASKS {
                if budget.is_some_and(|budget| started.elapsed() > budget) {
                    log::debug!(target: "javascript", "tick budget spent; the remaining tasks wait for the next tick");
                    break;
                }
                self.run_timed(next, "timer");
                if self.realm.get_global("__celeris_timer_ran") != Value::Bool(true) {
                    break;
                }
                ran = true;
            }
            ran
        }

        /// Fires `unhandledrejection` and `rejectionhandled` for the promises whose
        /// state changed during the last task. Runs a few rounds, since a handler
        /// can reject more promises.
        fn dispatch_rejections(&mut self) {
            for _ in 0..8 {
                let mut events = self.realm.take_rejection_events();
                if events.is_empty() {
                    return;
                }
                // One that got its handler within the same task was never unhandled.
                while let Some((rejected, handled)) = handled_in_time(&events) {
                    events.remove(handled);
                    events.remove(rejected);
                }
                let host = ConsoleHost {
                    console: self.console.clone(),
                    web: Rc::clone(&self.web),
                    document: self.document.clone(),
                    imports: Rc::clone(&self.imports),
                };
                // Reporting one runs scripts, and they may collect what the others name.
                let mut held = Vec::new();
                for event in &events {
                    match event {
                        liora::runtime::RejectionEvent::Unhandled { promise, reason } => held.extend([self.realm.root(promise), self.realm.root(reason)]),
                        liora::runtime::RejectionEvent::Handled { promise } => held.push(self.realm.root(promise)),
                    }
                }
                for event in events {
                    let (promise, reason, handled) = match event {
                        liora::runtime::RejectionEvent::Unhandled { promise, reason } => (promise, reason, false),
                        liora::runtime::RejectionEvent::Handled { promise } => (promise, Value::Undefined, true),
                    };
                    self.realm.set_global("__celeris_rejection_promise", promise);
                    self.realm.set_global("__celeris_rejection_reason", reason);
                    let source = format!("__celeris_dispatch_rejection({handled});");
                    if let Err(e) = self.realm.run_script(&host, &source) {
                        log::warn!(target: "javascript", "rejection dispatch failed: {}", plain(&e.to_string()));
                    }
                }
                for root in held {
                    self.realm.unroot(root);
                }
            }
        }

        /// Logs where a cancelled task stopped, and the registration site it came from.
        fn report_cancel(&self, origin: &str) {
            let point = self
                .realm
                .last_interrupt()
                .map(|p| format!("{}:{} (depth {}) in `{}`: {}", p.line, p.column, p.depth, p.function_head, p.snippet))
                .unwrap_or_default();
            let task = match self.realm.get_global("__celeris_last_task") {
                Value::String(text) => text,
                _ => String::new().into(),
            };
            log::warn!(target: "javascript", "cancelled a {origin} task at {point}; registered at {task}");
        }

        /// Runs `source` as one task, warning when it takes longer than `LONG_TASK`.
        fn run_timed(&mut self, source: &str, origin: &str) -> std::time::Duration {
            let started = std::time::Instant::now();
            if let Err(error) = self.run_script(source, origin) {
                warn_error(&error);
            }
            let took = started.elapsed();
            if took > LONG_TASK {
                let last = match self.realm.get_global("__celeris_last_task") {
                    Value::String(text) => text,
                    _ => String::new().into(),
                };
                log::warn!(target: "javascript", "a {origin} task ran for {} ms: {}", took.as_millis(), last);
            }
            took
        }
    }

    /// The places of a rejection and of the later handler for the same promise.
    fn handled_in_time(events: &[liora::runtime::RejectionEvent]) -> Option<(usize, usize)> {
        use liora::runtime::RejectionEvent::{Handled, Unhandled};
        events.iter().enumerate().find_map(|(at, event)| {
            let Unhandled { promise, .. } = event else { return None };
            let later = events[at..].iter().position(|e| matches!(e, Handled { promise: p } if p == promise))?;
            Some((at, at + later))
        })
    }

    /// How the error of a script refused for memory ends.
    const MEMORY_REFUSAL: &str = "page memory limit reached; the script was not run";

    /// Logs a script error. A memory refusal was already reported once by `run_script_on_stack`.
    fn warn_error(error: &impl std::fmt::Display) {
        let error = error.to_string();
        if !error.ends_with(MEMORY_REFUSAL) {
            log::warn!(target: "javascript", "{error}");
        }
    }

    impl LioraEngine {
        /// Runs the scripts the page inserted after load, in order, as classic scripts
        /// (their own URL, `document.currentScript` set), then fires each element's
        /// `load` or `error`. Applies the stylesheet links it inserted. Reports whether
        /// anything was handled.
        fn flush_inserted(&mut self) -> bool {
            let mut handled = false;
            if self.document.as_ref().is_some_and(|document| document.has_loads())
                && let Err(error) = self.run_script("__celeris_take_inserted();", "inserted")
            {
                warn_error(&error);
            }
            for (node, text) in self.web.take_link_sheets() {
                handled = true;
                if let Some(layout) = &self.layout {
                    layout.set_link_sheet(node, &text);
                }
                if let Err(error) = self.run_script(&format!("__celeris_dynamic_done({node}, true);"), "inserted") {
                    warn_error(&error);
                }
            }
            while let Some(script) = self.web.take_dynamic() {
                handled = true;
                if let Some(resolved) = &script.module {
                    // Its dependencies were sent first and are linked already, so this links only this module.
                    let resolved = resolved
                        .lines()
                        .filter_map(|line| line.split_once('\t'))
                        .map(|(spec, url)| (spec.to_string(), url.to_string()))
                        .collect();
                    let module = super::ModuleSource { url: script.url.clone(), source: script.text.clone(), resolved };
                    let result = self.run_modules(&script.url, vec![module]);
                    if let Err(error) = &result {
                        warn_error(&error);
                    }
                    if script.node != 0 {
                        let done = format!("__celeris_dynamic_done({}, {});", script.node, result.is_ok());
                        if let Err(error) = self.run_script(&done, "inserted") {
                            warn_error(&error);
                        }
                    }
                    continue;
                }
                self.set_current_script(Some(script.node));
                // Inserted scripts take the same debug patch and dump hook as load-time ones.
                let text = crate::patch_script(&script.url, std::borrow::Cow::Borrowed(script.text.as_str())).into_owned();
                let result = self.run_script(&text, &script.url);
                self.set_current_script(None);
                if let Err(error) = &result {
                    warn_error(&error);
                }
                let done = format!("__celeris_dynamic_done({}, {});", script.node, result.is_ok());
                if let Err(error) = self.run_script(&done, "inserted") {
                    warn_error(&error);
                }
            }
            handled
        }
    }

    impl LioraEngine {
    fn run_script_on_stack(&mut self, source: &str, origin: &str) -> Result<(), String> {
        // A page over its memory limit runs no more script; the console says why once per call.
        if self.watch.enforce_memory_limit() {
            let message = format!("{origin}: {MEMORY_REFUSAL}");
            if self.watch.first_refusal() {
                log::warn!(target: "javascript", "{message}");
                if let Some(console) = &self.console {
                    let _ = console.send(("error".to_string(), message.clone()));
                }
            }
            return Err(message);
        }
        // A stop the embedder asked for applies at once, not at the watchdog's next poll.
        if self.watch.stopped() {
            self.watch.flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let host = ConsoleHost {
            console: self.console.clone(),
            web: Rc::clone(&self.web),
            document: self.document.clone(),
            imports: Rc::clone(&self.imports),
        };
        // A realm runs page code on the interpreter only. Every script runs under the
        // watchdog, so a runaway one is cancelled and named by its origin.
        let started = std::time::Instant::now();
        self.watch.begin();
        // Named, so an error thrown by this script's code can be traced to its URL.
        let result = self
            .realm
            .run_script_named(&host, origin, source)
            .map_err(|e| format!("{}: {}", origin, plain(&e.to_string())));
        if let Err(error) = &result {
            if error.contains("cancel") {
                self.report_cancel(origin);
            }
        }
        self.watch.end();
        self.collect_garbage();
        // The page's memory is now known; a page over the limit may be the one stopped.
        self.watch.publish_bytes(self.realm.allocated_bytes() as u64);
        self.watch.enforce_memory_limit();
        let took = started.elapsed();
        if super::profile::enabled() {
            super::profile::record(super::profile::RUN, took);
        }
        if source.len() >= LARGE_SCRIPT {
            // Under profiling, parsing alone is timed too (the script is parsed a second time for this).
            let parse = if super::profile::enabled() {
                let parsing = std::time::Instant::now();
                let _ = liora::frontend::Parser::new(source).parse();
                parsing.elapsed().as_millis()
            } else {
                0
            };
            log::info!(target: "javascript", "ran {origin} ({} KB) in {} ms, parse alone {} ms", source.len() / 1024, took.as_millis(), parse);
        }
        self.dispatch_rejections();
        result
    }

    /// Frees what the page can no longer reach, once it allocated enough to be worth it.
    fn collect_garbage(&mut self) {
        const GROWTH: u64 = 256 << 20;
        let stress = cfg!(test) && std::env::var_os("CELERIS_GC_STRESS").is_some();
        // The heap counts what scripts allocate roughly; the process tells what it all comes to.
        let grown = memory::private_bytes().is_some_and(|now| now > self.settled_at + GROWTH.max(self.settled_at / 2));
        if !stress && !grown && !self.realm.wants_collection() {
            return;
        }
        let started = std::time::Instant::now();
        let stats = match self.document.clone() {
            Some(document) => document.collect(self.realm.heap_mut()),
            None => self.realm.collect(&mut |_| Vec::new()),
        };
        self.settled_at = memory::private_bytes().unwrap_or(0);
        log::debug!(
            target: "javascript",
            "collected {} of {} MB in {} ms; {} of {} objects live",
            stats.bytes_before.saturating_sub(stats.bytes_after) >> 20,
            stats.bytes_before >> 20,
            started.elapsed().as_millis(),
            stats.objects,
            stats.total_objects
        );
    }
}

impl ScriptEngine for LioraEngine {
        fn set_memory_limit(&mut self, bytes: u64) {
            self.watch.set_memory_limit(bytes);
        }

        fn take_memory_stop(&mut self) -> bool {
            self.watch.take_memory_stop()
        }

        fn set_interrupt_flag(&mut self, flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>) {
            // The realm sees the watchdog's flag, which also follows this embedder flag.
            self.watch.set_embedder(flag.clone());
            // The interrupt state follows the embedder's: a stop cleared by the embedder ends.
            self.watch.flag.store(self.watch.stopped(), std::sync::atomic::Ordering::SeqCst);
            self.realm.set_interrupt_flag(Some(self.watch.flag.clone()));
            self.interrupt = flag;
        }

        fn set_layout_service(&mut self, layout: Rc<crate::rendering::LayoutService>) {
            self.layout = Some(layout);
        }

        fn begin_page(&mut self) {
            self.document = None;
            self.web.take_requests();
            self.realm = page_realm();
            self.realm.set_interrupt_flag(Some(self.watch.flag.clone()));
        }

        fn run_script(&mut self, source: &str, origin: &str) -> Result<(), String> {
            crate::stack::grow(|| self.run_script_on_stack(source, origin))
        }


        fn module_requests(&mut self, source: &str) -> Option<Result<Vec<String>, String>> {
            Some(liora::realm::Realm::module_requests(source).map_err(|e| plain(&e.to_string())))
        }

        fn linked_modules(&self) -> std::collections::HashSet<String> {
            self.realm.linked_modules().iter().cloned().collect()
        }

        fn has_module(&self, url: &str) -> bool {
            self.realm.has_module(url)
        }

        fn run_modules(&mut self, entry: &str, modules: Vec<super::ModuleSource>) -> Result<(), String> {
            let host = ConsoleHost {
                console: self.console.clone(),
                web: Rc::clone(&self.web),
                document: self.document.clone(),
                imports: Rc::clone(&self.imports),
            };
            let modules: Vec<liora::realm::ModuleSource> = modules
                .into_iter()
                .map(|m| liora::realm::ModuleSource { url: m.url, source: m.source, resolved: m.resolved.into_iter().collect() })
                .collect();
            self.realm
                .run_modules(&host, entry, &modules)
                .map_err(|e| format!("{}: {}", entry, plain(&e.to_string())))
        }

        fn set_local_storage(&mut self, area: std::sync::Arc<crate::storage::StorageArea>) {
            self.web.set_local_storage(area);
        }

        fn set_indexed_db(&mut self, db: std::sync::Arc<crate::indexed_db::IndexedDb>) {
            self.web.set_indexed_db(db);
        }

        fn set_user_active(&mut self) {
            self.user_active = true;
        }

        fn set_in_frame(&mut self, in_frame: bool) {
            self.in_frame = in_frame;
        }

        fn run_host_call(&mut self, call: &str) {
            if let Err(error) = self.run_script(call, "host call") {
                warn_error(&error);
            }
        }

        fn host_flag(&self, name: &str) -> bool {
            self.realm.get_global(name) == Value::Bool(true)
        }

        fn host_number(&self, name: &str) -> usize {
            match self.realm.get_global(name) {
                Value::Number(n) if n > 0.0 => n as usize,
                Value::Int(n) if n > 0 => n as usize,
                _ => 0,
            }
        }

        fn host_text(&self, name: &str) -> String {
            match self.realm.get_global(name) {
                Value::String(text) => text.to_string(),
                _ => String::new(),
            }
        }

        fn dispatch_click(&mut self, node: u32, x: f32, y: f32) -> super::PointerOutcome {
            if self.run_script(&format!("__celeris_click({node}, {x}, {y});"), "click").is_err() {
                return super::PointerOutcome::default();
            }
            pointer_outcome(&self.realm)
        }

        fn dispatch_pointer_down(&mut self, node: u32, x: f32, y: f32, button: u8, clicks: u32) -> bool {
            if self.run_script(&format!("__celeris_pointer_down({node}, {x}, {y}, {button}, {clicks});"), "pointer down").is_err() {
                return false;
            }
            self.realm.get_global("__celeris_pointer_prevented") == Value::Bool(true)
        }

        fn dispatch_pointer_up(&mut self, node: u32, x: f32, y: f32, button: u8) -> super::PointerOutcome {
            if self.run_script(&format!("__celeris_pointer_up({node}, {x}, {y}, {button});"), "pointer up").is_err() {
                return super::PointerOutcome { refused: true, ..Default::default() };
            }
            pointer_outcome(&self.realm)
        }

        fn dispatch_context_menu(&mut self, node: u32, x: f32, y: f32) -> (bool, Option<String>) {
            if self.run_script(&format!("__celeris_context_menu({node}, {x}, {y});"), "context menu").is_err() {
                return (false, None);
            }
            let prevented = self.realm.get_global("__celeris_context_prevented") == Value::Bool(true);
            let link = match self.realm.get_global("__celeris_context_link") {
                Value::String(url) if !url.is_empty() => Some(url.to_string()),
                _ => None,
            };
            (prevented, link)
        }

        fn take_frame_messages(&mut self) -> Vec<(u32, String)> {
            self.web.take_frame_messages()
        }

        fn deliver_frame_message(&mut self, node: u32, text: &str) -> bool {
            let call = format!("__celeris_frame_receive({node}, {});", crate::indexed_db::json_string(text));
            self.run_script(&call, "frame message").is_ok()
        }

        fn session_items(&self, origin: &str) -> Vec<(String, String)> {
            self.web.session_items(origin)
        }

        fn held_bytes(&self) -> u64 {
            self.realm.allocated_bytes() as u64
        }

        fn set_network(&mut self, network: std::sync::Arc<crate::networking::NetworkManager>) {
            self.web.set_network(network);
        }

        fn set_canvas_backend(&mut self, backend: std::sync::Arc<dyn crate::canvas::CanvasBackend>) {
            self.web.set_canvas_backend(backend);
        }

        fn set_media_backend(&mut self, backend: std::sync::Arc<dyn crate::media::MediaBackend>) {
            self.web.set_media_backend(backend);
        }

        fn set_worker_link(&mut self, link: super::worker_host::WorkerLink) {
            self.web.set_worker_link(link);
        }

        fn set_cookie_access(&mut self, cookies: std::sync::Arc<dyn super::CookieAccess + Send + Sync>) {
            self.web.set_cookies(cookies);
        }

        fn set_page(&mut self, url: &str, viewport: (u32, u32)) {
            self.url = url.to_string();
            self.viewport = viewport;
        }

        fn take_import_requests(&mut self) -> Vec<(u32, String, String)> {
            std::mem::take(&mut *self.imports.borrow_mut())
        }

        fn microtask_checkpoint(&mut self) {
            // A stopped page runs nothing more; its waiting jobs would fail at every turn.
            if self.watch.memory_stopped() || self.watch.stopped() {
                return;
            }
            let host = ConsoleHost {
                console: self.console.clone(),
                web: Rc::clone(&self.web),
                document: self.document.clone(),
                imports: Rc::clone(&self.imports),
            };
            self.watch.begin();
            let result = self.realm.perform_microtask_checkpoint(&host);
            self.watch.end();
            if let Err(error) = result {
                log::warn!(target: "javascript", "microtasks: {}", plain(&error.to_string()));
            }
        }

        fn finish_import(&mut self, id: u32, result: Result<Vec<super::ModuleSource>, String>) -> Result<(), String> {
            let host = ConsoleHost {
                console: self.console.clone(),
                web: Rc::clone(&self.web),
                document: self.document.clone(),
                imports: Rc::clone(&self.imports),
            };
            let result = result.map(|modules| {
                modules
                    .into_iter()
                    .map(|m| liora::realm::ModuleSource { url: m.url, source: m.source, resolved: m.resolved.into_iter().collect() })
                    .collect::<Vec<_>>()
            });
            self.realm
                .finish_import(&host, liora::host::ImportRequestId(id), result)
                .map_err(|e| plain(&e.to_string()))?;
            // The module ran; its then-callbacks wait in the job queue until a script run drains it.
            self.microtask_checkpoint();
            Ok(())
        }

        fn set_viewport(&mut self, width: u32, height: u32) {
            self.viewport = (width, height);
            if self.document.is_some() {
                if let Err(error) = self.run_script(&format!("__celeris_set_viewport({width}, {height});"), "viewport") {
                    log::error!(target: "javascript", "viewport change failed: {}", error);
                }
            }
        }

        fn bind_document(&mut self, document: Rc<RefCell<dom::Node>>) {
            self.document = Some(Rc::new(DocumentHost::install(&mut self.realm, document, &self.url, self.layout.clone())));
            super::web_host::install(&mut self.realm);
            let hints = crate::networking::client_hints();
            let environment = [
                ("__celeris_page_url", Value::String(self.url.as_str().into())),
                ("__celeris_user_active", Value::Bool(self.user_active)),
                ("__celeris_in_frame", Value::Bool(self.in_frame)),
                ("__celeris_product", Value::String(crate::networking::product().0.into())),
                ("__celeris_product_version", Value::String(crate::networking::product().1.into())),
                ("__celeris_engine_version", Value::String(env!("CARGO_PKG_VERSION").into())),
                ("__celeris_user_agent", Value::String(crate::networking::user_agent().into())),
                ("__celeris_platform", Value::String(crate::networking::navigator_platform().into())),
                ("__celeris_viewport_width", Value::Int(self.viewport.0 as i32)),
                ("__celeris_viewport_height", Value::Int(self.viewport.1 as i32)),
                ("__celeris_hint_platform", Value::String(hints.platform.into())),
                ("__celeris_hint_platform_version", Value::String(liora::runtime::JsStr::from(hints.platform_version.clone()))),
                ("__celeris_hint_architecture", Value::String(hints.architecture.into())),
                ("__celeris_hint_bitness", Value::String(hints.bitness.into())),
                ("__celeris_hint_mobile", Value::Bool(hints.mobile)),
                ("__celeris_languages", Value::String(liora::runtime::JsStr::from(crate::networking::languages().join(",")))),
                (
                    "__celeris_hardware_concurrency",
                    Value::Int(std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(1)),
                ),
            ];
            for (name, value) in environment {
                self.realm.set_global(name, value);
            }
            for (source, origin) in [(PRELUDE, "dom prelude"), (WEB_PRELUDE, "web prelude"), (PERFORMANCE_PRELUDE, "performance prelude"), (RANGE_PRELUDE, "range prelude"), (WRITE_PRELUDE, "write prelude"), (STREAMS_PRELUDE, "streams prelude"), (FETCH_PRELUDE, "fetch prelude"), (CLONE_PRELUDE, "clone prelude"), (INDEXED_DB_PRELUDE, "indexeddb prelude"), (WORKER_PRELUDE, "worker prelude"), (FRAMES_PRELUDE, "frames prelude"), (POINTER_PRELUDE, "pointer prelude"), (SCROLL_PRELUDE, "scroll prelude"), (LAYOUT_PRELUDE, "layout prelude"), (MEDIA_PRELUDE, "media prelude"), (ELEMENTS_PRELUDE, "elements prelude"), (MOTION_PRELUDE, "motion prelude"), (PLATFORM_PRELUDE, "platform prelude"), (FONTS_PRELUDE, "fonts prelude"), (CANVAS_PRELUDE, "canvas prelude"), (CONSOLE_PRELUDE, "console prelude")] {
                if let Err(e) = self.run_native_script(source, origin) {
                    log::error!(target: "javascript", "{} failed: {}", origin, e);
                    if let Some(console) = &self.console {
                        let _ = console.send(("error".to_string(), e));
                    }
                }
            }
        }

        fn dom_content_loaded(&mut self) -> Result<(), String> {
            if self.document.is_none() {
                return Ok(());
            }
            // Zero-delay tasks queued while the scripts ran (a message posted by
            // React, say) are delivered before DOMContentLoaded, as in a browser.
            self.drain_tasks(IMMEDIATE_TIMER, None);
            for task in LOADED {
                self.run_script(task, "page load events")?;
            }
            self.run_tasks();
            Ok(())
        }

        fn run_tasks(&mut self) -> bool {
            self.drain_tasks(NEXT_TIMER, None)
        }

        fn pump_due(&mut self) -> bool {
            if self.document.is_none() {
                return false;
            }
            let timing = super::profile::enabled().then(std::time::Instant::now);
            let timers = self.drain_tasks(DUE_TIMER, Some(TICK_BUDGET));
            if let Some(timing) = timing {
                super::profile::record(super::profile::TIMERS, timing.elapsed());
            }
            let sockets = self.run_script("__celeris_ws_ran = __celeris_ws_dispatch();", "websocket").is_ok() && self.realm.get_global("__celeris_ws_ran") == Value::Bool(true);
            let workers = self.web.workers_pending() && self.run_script("__celeris_worker_dispatch_events();", "worker").is_ok();
            let fetched = self.web.fetches_pending() && self.run_script("__celeris_fetch_dispatch();", "fetch").is_ok();
            let inserted = self.flush_inserted();
            let ran = timers || sockets || workers || fetched || inserted;
            self.microtask_checkpoint();
            ran
        }

        fn set_console_sender(&mut self, sender: ConsoleSender) {
            self.console = Some(sender);
        }

        fn set_current_script(&mut self, node: Option<usize>) {
            if let Some(document) = &self.document {
                document.set_current_script(self.realm.heap_mut(), node);
            }
        }

        fn dispatch_event(&mut self, node: usize, event_type: &str) -> bool {
            let Some(document) = self.document.clone() else { return true };
            let target = document.node_object(node, self.realm.heap_mut());
            self.realm.set_global("__celeris_event_target", target);
            self.realm.set_global("__celeris_event_type", Value::String(event_type.into()));
            let script = "__celeris_event_result = __celeris_fire(__celeris_event_target, __celeris_event_type, true);";
            if let Err(error) = self.run_script(script, "user event") {
                warn_error(&error);
            }
            let proceed = self.realm.get_global("__celeris_event_result") != Value::Bool(false);
            self.realm.set_global("__celeris_event_target", Value::Undefined);
            proceed
        }

        fn take_page_requests(&mut self) -> Vec<super::PageRequest> {
            self.web.take_requests()
        }

        fn fire_event(&mut self, node: usize, event_type: &str) {
            let Some(document) = self.document.clone() else { return };
            document.image_settled(node);
            let target = document.node_object(node, self.realm.heap_mut());
            self.realm.set_global("__celeris_event_target", target);
            self.realm.set_global("__celeris_event_type", Value::String(event_type.into()));
            let script = "__celeris_fire(__celeris_event_target, __celeris_event_type, false);";
            if let Err(error) = self.run_script(script, "element event") {
                warn_error(&error);
            }
            self.realm.set_global("__celeris_event_target", Value::Undefined);
        }

        fn created_scripts(&self) -> Vec<usize> {
            self.document.as_ref().map(|document| document.created_scripts()).unwrap_or_default()
        }
    }
}

#[cfg(all(not(feature = "liora"), feature = "legacy-js"))]
mod legacy {
    use super::{ConsoleSender, ScriptEngine};
    use crate::dom;
    use crate::javascript::JavaScriptEngine;
    use std::cell::RefCell;
    use std::rc::Rc;

    pub struct LegacyEngine {
        engine: JavaScriptEngine,
    }

    impl Default for LegacyEngine {
        fn default() -> Self {
            Self {
                engine: JavaScriptEngine::new(),
            }
        }
    }

    impl ScriptEngine for LegacyEngine {
        fn run_script(&mut self, source: &str, origin: &str) -> Result<(), String> {
            self.engine
                .evaluate(source)
                .map(|_| ())
                .map_err(|e| format!("{}: {}", origin, e))
        }

        fn bind_document(&mut self, document: Rc<RefCell<dom::Node>>) {
            self.engine.bind_dom_shared(document);
        }

        fn dom_content_loaded(&mut self) -> Result<(), String> {
            self.engine
                .runtime_mut()
                .fire_dom_content_loaded()
                .map_err(|e| e.to_string())
        }

        fn set_console_sender(&mut self, sender: ConsoleSender) {
            self.engine.set_console_log_sender(sender);
        }
    }
}

#[cfg(not(any(feature = "liora", feature = "legacy-js")))]
#[derive(Default)]
struct NoScript;

#[cfg(not(any(feature = "liora", feature = "legacy-js")))]
impl ScriptEngine for NoScript {
    fn run_script(&mut self, _source: &str, origin: &str) -> Result<(), String> {
        log::debug!(target: "javascript", "Scripting disabled in this build, skipped {}", origin);
        Ok(())
    }

    fn set_console_sender(&mut self, _sender: ConsoleSender) {}
}

#[cfg(all(test, feature = "liora"))]
mod dom_host_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_strips_colour_codes() {
        assert_eq!(plain("\u{1b}[31m\u{1b}[1mno main\n\u{1b}[0m"), "no main");
    }

    #[cfg(feature = "liora")]
    #[test]
    fn liora_console_reaches_sender() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut engine = default_engine();
        engine.set_console_sender(tx);
        engine
            .run_script("console.log('sum', 1 + 2);", "inline")
            .expect("script runs");
        assert_eq!(rx.try_recv().ok(), Some(("log".to_string(), "sum 3".to_string())));
    }

    #[cfg(feature = "liora")]
    #[test]
    fn interruption_survives_page_realm_replacement() {
        let mut engine = default_engine();
        engine.set_interrupt_flag(Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true))));
        engine.begin_page();
        assert!(engine.run_script("var value = 42;", "cancelled.js").unwrap_err().contains("execution cancelled"));
        engine.set_interrupt_flag(None);
        engine.run_script("var value = 42;", "resumed.js").unwrap();
    }

    #[cfg(feature = "liora")]
    #[test]
    fn a_page_shares_one_window_between_scripts() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut engine = default_engine();
        engine.set_console_sender(tx);
        engine.begin_page();
        engine
            .run_script("var lib = { n: 2 }; window.twice = function (x) { return x * lib.n; };", "a.js")
            .expect("first script runs");
        engine
            .run_script("console.log(twice(21), self === window, typeof lib);", "inline")
            .expect("second script runs");
        assert_eq!(rx.try_recv().ok(), Some(("log".to_string(), "42 true object".to_string())));
        engine.begin_page();
        engine
            .run_script("console.log(typeof lib);", "next page")
            .expect("runs");
        assert_eq!(rx.try_recv().ok(), Some(("log".to_string(), "undefined".to_string())));
    }
}
