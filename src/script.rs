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
pub(crate) mod dom_tree;

/// `(level, message)` pairs from `console.*`.
pub type ConsoleSender = Sender<(String, String)>;

pub trait ScriptEngine {
    /// Shared interruption signal for the page's bytecode execution.
    fn set_interrupt_flag(&mut self, _flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>) {}

    /// Forgets the previous page's scripts; called before a page's first one.
    fn begin_page(&mut self) {}

    /// Runs one classic script. `origin` names it in errors (URL or "inline").
    fn run_script(&mut self, source: &str, origin: &str) -> Result<(), String>;

    /// Makes the document visible to scripts, where the engine supports it.
    fn bind_document(&mut self, _document: Rc<RefCell<dom::Node>>) {}

    /// Fires `DOMContentLoaded`, where the engine supports events.
    fn dom_content_loaded(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn set_console_sender(&mut self, sender: ConsoleSender);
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

/// Drops terminal colour codes from engine error text.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}

#[cfg(feature = "liora")]
mod liora_engine {
    use super::{ConsoleSender, ScriptEngine, plain};
    use liora::host::HostHooks;
    use super::{dom_host::DocumentHost, dom, Rc, RefCell};
    use liora::runtime::{Heap, Value};

    use liora::realm::Realm;

    pub struct LioraEngine {
        console: Option<ConsoleSender>,
        realm: Realm,
        document: Option<Rc<DocumentHost>>,
        interrupt: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    }

    impl Default for LioraEngine {
        fn default() -> Self {
            Self {
                console: None,
                realm: page_realm(),
                document: None,
                interrupt: None,
            }
        }
    }

    const PAGE_SCRIPT_STEPS: u64 = 5_000_000;

    /// Events and timers for the page, in JavaScript.
    const PRELUDE: &str = include_str!("script/dom_prelude.js");

    /// The document finished parsing and its scripts ran: fire the load
    /// events, then run the timers that are already due.
    const LOADED: &str = "document.readyState = 'interactive'; __celeris_fire(document, 'DOMContentLoaded', true); document.readyState = 'complete'; __celeris_fire(window, 'load', false); __celeris_run_timers(1000, 5000);";

    /// A realm whose global object is also `window`, `self` and friends.
    fn page_realm() -> Realm {
        let mut realm = Realm::new();
        realm.set_instruction_limit(Some(PAGE_SCRIPT_STEPS));
        let global = realm.global();
        for name in ["window", "self", "frames", "parent", "top"] {
            realm.set_global(name, global.clone());
        }
        realm
    }

    struct ConsoleHost {
        console: Option<ConsoleSender>,
        document: Option<Rc<DocumentHost>>,
    }

    impl HostHooks for ConsoleHost {
        fn call(&self, binding: u32, this: &Value, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
            self.document.as_ref().ok_or_else(|| Value::String("TypeError: document is unavailable".into()))?
                .call(binding, this, args, heap)
        }

        fn print(&self, args: &[&str]) {
            let message = args.join(" ");
            log::info!(target: "console", "{}", message);
            if let Some(console) = &self.console {
                let _ = console.send(("log".to_string(), message));
            }
        }
    }

    impl ScriptEngine for LioraEngine {
        fn set_interrupt_flag(&mut self, flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>) {
            self.realm.set_interrupt_flag(flag.clone());
            self.interrupt = flag;
        }

        fn begin_page(&mut self) {
            self.document = None;
            self.realm = page_realm();
            self.realm.set_interrupt_flag(self.interrupt.clone());
        }

        fn run_script(&mut self, source: &str, origin: &str) -> Result<(), String> {
            let host = ConsoleHost {
                console: self.console.clone(),
                document: self.document.clone(),
            };
            // A realm runs page code on the interpreter only.
            self.realm
                .run_script(&host, source)
                .map_err(|e| format!("{}: {}", origin, plain(&e.to_string())))
        }

        fn bind_document(&mut self, document: Rc<RefCell<dom::Node>>) {
            self.document = Some(Rc::new(DocumentHost::install(&mut self.realm, document)));
            if let Err(e) = self.run_script(PRELUDE, "dom prelude") {
                log::error!(target: "javascript", "DOM prelude failed: {}", e);
            }
        }

        fn dom_content_loaded(&mut self) -> Result<(), String> {
            if self.document.is_none() {
                return Ok(());
            }
            self.run_script(LOADED, "page load events")
        }

        fn set_console_sender(&mut self, sender: ConsoleSender) {
            self.console = Some(sender);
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
