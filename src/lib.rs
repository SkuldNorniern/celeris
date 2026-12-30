mod brotli;
mod css;
mod stack;
pub mod svg;
mod dom;
pub mod fonts;
mod forms;
mod frames;
mod locale;
mod html;
mod images;
mod import_map;
pub mod image;
pub mod indexed_db;
pub mod inspect;
pub mod logger;
pub mod canvas;
pub mod media;
mod networking;
pub mod parallel;
mod prefetch;
mod loading;
pub mod rendering;
pub mod storage;
pub mod url;
pub use networking::set_product;

pub use loading::Loading;
pub use forms::submission::FormPost;
pub use script::{PageRequest, SelectOptionInfo};
#[cfg(feature = "legacy-js")]
mod javascript;
mod script;

use log::{debug, info, trace};
use std::error::Error;

/// Cookies, cached responses, connections and `localStorage`. Clones share
/// them, so every browser of one profile uses one; a private window gets
/// its own.
#[derive(Clone)]
pub struct Network {
    manager: std::sync::Arc<networking::NetworkManager>,
    local_storage: std::sync::Arc<storage::StorageArea>,
    indexed_db: std::sync::Arc<indexed_db::IndexedDb>,
}

impl Network {
    /// Drops the stored copy of `url`, so the next load of it goes to the server.
    pub async fn forget(&self, url: &str) {
        self.manager.forget(url).await;
    }

    pub fn new() -> Self {
        Self {
            manager: std::sync::Arc::new(networking::NetworkManager::new()),
            local_storage: std::sync::Arc::new(storage::StorageArea::default()),
            indexed_db: std::sync::Arc::new(indexed_db::IndexedDb::default()),
        }
    }

    /// A network whose IndexedDB databases are kept in `dir`, the profile's
    /// own folder; the rest is as in [`Network::new`].
    pub fn with_indexed_db_dir(dir: std::path::PathBuf) -> Self {
        let mut network = Self::new();
        network.indexed_db = std::sync::Arc::new(indexed_db::IndexedDb::in_directory(dir));
        network
    }
}

impl script::CookieAccess for Network {
    fn document_cookie(&self, url: &str) -> String {
        self.manager.document_cookie(url)
    }

    fn set_document_cookie(&self, url: &str, text: &str) {
        self.manager.set_document_cookie(url, text);
    }
}

impl Default for Network {
    fn default() -> Self {
        Self::new()
    }
}

/// How far the pointer moves with the button held before a press becomes a drag, in pixels.
const DRAG_START: f32 = 4.0;

pub struct Browser {
    config: BrowserConfig,
    networking: Network,
    renderer: rendering::Renderer,
    script: Box<dyn script::ScriptEngine>,
    title: Option<String>,
    console: Option<std::sync::mpsc::Sender<(String, String)>>,
    page: Option<Page>,
    /// The import map of the page being loaded.
    import_map: import_map::ImportMap,
    viewport: (u32, u32),
    zoom: f32,
    /// Messages from this frame to the page that embeds it.
    for_parent: Vec<String>,
    /// Whether the page prefers a dark colour scheme.
    dark: bool,
    /// Where the held primary press began.
    pressing: Option<(f32, f32)>,
    /// The held press began at text that can be selected: a drag from it extends the selection.
    selecting: bool,
    /// Where in the window the pointer of a held press is.
    held_at: (f32, f32),
    /// The frame a held press began in, the frame under the pointer, the one with the keyboard and
    /// the one whose select popup is open.
    press_frame: Option<usize>,
    over_frame: Option<usize>,
    focus_frame: Option<usize>,
    select_frame: Option<usize>,
    /// The held press has moved far enough to be a drag, not a click.
    dragging: bool,
    /// The `<select>` whose popup is open (its node id), until a choice is made.
    select_popup: Option<usize>,
    /// How many frames this browser's document is nested in.
    frame_depth: u32,
    /// The embedder's text measurer, handed on to child frames.
    measure: Option<std::sync::Arc<dyn rendering::TextMeasure>>,
    /// Whether the user pressed the pointer or a key on the page.
    acted: bool,
    /// Plays the pages' video and sound.
    media: Option<std::sync::Arc<dyn media::MediaBackend>>,
    canvas: Option<std::sync::Arc<dyn canvas::CanvasBackend>>,
    /// Where `import()` requests complete: the graphs fetched for them, sent from their tasks.
    import_tx: std::sync::mpsc::Sender<(u32, Result<Vec<script::ModuleSource>, String>)>,
    import_rx: std::sync::mpsc::Receiver<(u32, Result<Vec<script::ModuleSource>, String>)>,
}

/// Fetches resources through a browser's network stack, from any task (see [`Browser::fetcher`]).
#[derive(Clone)]
pub struct Fetcher {
    manager: std::sync::Arc<networking::NetworkManager>,
}

impl Fetcher {
    /// Fetches `url`: the body and its `Content-Type` (without parameters) when the server sent
    /// one. A status of 400 or more is an error.
    pub async fn fetch_bytes(&self, url: &str) -> Result<(Vec<u8>, Option<String>), Box<dyn Error>> {
        let response = self.manager.fetch(url).await?;
        if response.status.code >= 400 {
            return Err(format!("{url} answered with status {}", response.status.code).into());
        }
        let mime = response.headers.get("content-type").map(|value| value.split(';').next().unwrap_or("").trim().to_string());
        Ok((response.body, mime))
    }
}

/// The module at `entry` and every module it imports, the entry first, each with its resolved
/// specifiers. Fetched through the engine's own network stack.
/// Fetches the module at `entry` and those it imports, save the ones in `linked`.
async fn gather_module_graph(manager: std::sync::Arc<networking::NetworkManager>, entry: String, map: import_map::ImportMap, linked: std::collections::HashSet<String>) -> Result<Vec<script::ModuleSource>, String> {
    const MAX_MODULES: usize = 500;
    type Found = Result<(script::ModuleSource, Vec<String>), String>;
    async fn one(manager: std::sync::Arc<networking::NetworkManager>, map: std::sync::Arc<import_map::ImportMap>, url: String) -> Found {
        let response = manager.fetch(&url).await.map_err(|e| format!("{url}: {e}"))?;
        if response.status.code >= 400 {
            return Err(format!("{url}: status {}", response.status.code));
        }
        let source = networking::body_text(&response.body).into_owned();
        let requests = liora::realm::Realm::module_requests(&source).map_err(|e| format!("{url}: {}", script::plain(&e.to_string())))?;
        let mut resolved = std::collections::HashMap::new();
        let mut targets = Vec::with_capacity(requests.len());
        for specifier in requests {
            let Some(target) = map.resolve(&specifier, &url) else {
                return Err(format!("{url}: cannot resolve module specifier '{specifier}'"));
            };
            targets.push(target.clone());
            resolved.insert(specifier, target);
        }
        let source = patch_script(&url, std::borrow::Cow::Owned(source)).into_owned();
        Ok((script::ModuleSource { url, source, resolved }, targets))
    }
    let map = std::sync::Arc::new(map);
    let mut modules = Vec::new();
    let mut seen = std::collections::HashSet::from([entry.clone()]);
    if linked.contains(&entry) {
        return Ok(vec![script::ModuleSource { url: entry, source: String::new(), resolved: Default::default() }]);
    }
    // Every import found is fetched at once; dropping the set on an error stops the rest.
    let mut fetches = tokio::task::JoinSet::new();
    fetches.spawn(one(std::sync::Arc::clone(&manager), std::sync::Arc::clone(&map), entry));
    while let Some(done) = fetches.join_next().await {
        let (module, targets) = done.map_err(|e| e.to_string())??;
        modules.push(module);
        for target in targets {
            if !linked.contains(&target) && !seen.contains(&target) {
                if seen.len() >= MAX_MODULES {
                    return Err(format!("more than {MAX_MODULES} modules"));
                }
                seen.insert(target.clone());
                fetches.spawn(one(std::sync::Arc::clone(&manager), std::sync::Arc::clone(&map), target));
            }
        }
    }
    Ok(modules)
}

/// Joins highlight boxes on one line into one box per line (left, right, y, height).
fn merge(rects: Vec<(f32, f32, f32, f32)>) -> Vec<(f32, f32, f32, f32)> {
    let mut out: Vec<(f32, f32, f32, f32)> = Vec::new();
    for (left, right, y, height) in rects {
        if let Some(last) = out.last_mut() {
            if (last.2 - y).abs() < 0.5 && (last.1 - left).abs() < 0.5 {
                last.1 = right;
                continue;
            }
        }
        out.push((left, right, y, height));
    }
    out
}

/// A clipboard request a key made in the page (see [`Browser::take_clipboard_request`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardRequest {
    /// Put this text on the clipboard.
    Copy(String),
    /// Put this text on the clipboard; the selection was removed from the page.
    Cut(String),
    /// Read the clipboard and insert its text with [`Browser::text_input`].
    Paste,
}

/// What a context-menu request did: whether the page cancelled it, and the absolute address of the
/// nearest link under the pointer, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuOutcome {
    pub prevented: bool,
    pub link: Option<String>,
}

/// The loaded document stays owned by the browser after its first frame.
/// What a click on the page did.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ClickOutcome {
    /// The DOM node the click landed on.
    pub node: Option<usize>,
    /// Whether a script prevented the default action.
    pub default_prevented: bool,
    /// Where a followed link leads (also queued as a page request).
    pub navigate: Option<String>,
}

/// Modifier keys held during a key event.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
}

impl Modifiers {
    fn bits(self) -> u32 {
        (self.alt as u32) | (self.ctrl as u32) << 1 | (self.meta as u32) << 2 | (self.shift as u32) << 3
    }
}

/// What a wheel turn did: a listener may prevent the scroll, and a scroll may not move
/// the document (already at its end).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct WheelOutcome {
    pub prevented: bool,
    pub scrolled: bool,
}

/// What a pointer press did on the page.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PressOutcome {
    /// Whether a listener prevented the mousedown (so focus did not move).
    pub prevented: bool,
}

/// What a key event did on the page.
/// Whether a link or form `target` names a window other than the current one (`_self`,
/// `_parent` and `_top` keep the page's own navigation).
fn opens_new_tab(target: Option<&str>) -> bool {
    match target.map(|t| t.trim()) {
        None | Some("") | Some("_self") | Some("_parent") | Some("_top") => false,
        Some(_) => true,
    }
}

/// The first `<link>` whose `rel` lists `icon`, with a usable `href`.
fn icon_href(node: &dom::Node) -> Option<String> {
    if node.is_element("link") {
        let rel = node.get_attribute("rel").unwrap_or("").to_ascii_lowercase();
        if rel.split_ascii_whitespace().any(|token| token == "icon") {
            if let Some(href) = node.get_attribute("href").map(str::trim).filter(|h| !h.is_empty()) {
                return Some(href.to_string());
            }
        }
    }
    node.children().iter().find_map(icon_href)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct KeyOutcome {
    /// Whether a script prevented the key event's default action.
    pub prevented: bool,
}

struct Page {
    root: std::rc::Rc<std::cell::RefCell<dom::Node>>,
    /// Navigations started by the user's form submissions.
    requests: Vec<PageRequest>,
    /// The styles, images and iframes the layout reads, shared with the script host.
    layout: std::rc::Rc<rendering::LayoutService>,
    /// The browsers running those documents, by iframe node: they keep their
    /// timers and scripts going, and their changes repaint the frame.
    child_frames: std::collections::HashMap<usize, Browser>,
    /// Links followed inside frames, to load there.
    frame_links: Vec<(usize, String, Option<FormPost>)>,
    /// What relative URLs in the page resolve against: its address, or its `<base href>`.
    base_url: String,
    /// The page's address.
    url: String,
    images: images::Images,
    fonts: fonts::FontLoads,
    /// The layout and the scroll offset the page's scripts were last told of.
    told: (u64, (f32, f32)),
}

impl Page {
    /// The nearest link at or above `node`: its node and absolute address.
    fn link_at(&self, node: usize) -> Option<(usize, String)> {
        fn walk<'a>(node: &'a dom::Node, id: usize, link: Option<&'a dom::Node>) -> Option<Option<&'a dom::Node>> {
            let link = if node.is_element("a") && node.get_attribute("href").is_some() { Some(node) } else { link };
            if node.id() == id {
                return Some(link);
            }
            node.children().iter().find_map(|child| walk(child, id, link))
        }
        let root = self.root.borrow();
        let link = walk(&root, node, None).flatten()?;
        let base = url::Url::parse(&self.base_url).ok();
        let url = url::Url::parse_with_base(link.get_attribute("href")?.trim(), base.as_ref()).ok()?.to_string();
        (!url.starts_with("javascript:")).then(|| (link.id(), url))
    }
}

#[derive(Clone)]
pub struct BrowserConfig {
    pub headless: bool,
    pub debug: bool,
    pub enable_javascript: bool,
}

impl Browser {
    /// A browser with a network of its own.
    pub fn new(config: BrowserConfig) -> Result<Self, Box<dyn Error>> {
        Self::with_network(config, Network::new())
    }

    /// A browser sharing `network` with others.
    pub fn with_network(config: BrowserConfig, network: Network) -> Result<Self, Box<dyn Error>> {
        let manager = std::sync::Arc::new(network.manager.for_page());
        Self::over(config, Network { manager, ..network })
    }

    /// A browser using exactly `network`: a frame's requests are its page's.
    fn over(config: BrowserConfig, network: Network) -> Result<Self, Box<dyn Error>> {
        let config_clone = config.clone();
        let (import_tx, import_rx) = std::sync::mpsc::channel();
        let mut browser = Self {
            config,
            networking: network.clone(),
            renderer: rendering::Renderer::new(config_clone.headless)?,
            script: {
                let mut engine = script::default_engine();
                engine.set_cookie_access(std::sync::Arc::new(network.clone()));
                engine.set_local_storage(std::sync::Arc::clone(&network.local_storage));
                engine.set_indexed_db(std::sync::Arc::clone(&network.indexed_db));
                engine.set_network(std::sync::Arc::clone(&network.manager));
                engine
            },
            title: None,
            console: None,
            page: None,
            import_map: Default::default(),
            viewport: (1280, 800),
            zoom: 1.0,
            for_parent: Vec::new(),
            dark: false,
            pressing: None,
            selecting: false,
            held_at: (0.0, 0.0),
            press_frame: None,
            over_frame: None,
            focus_frame: None,
            select_frame: None,
            dragging: false,
            select_popup: None,
            frame_depth: 0,
            measure: None,
            acted: false,
            media: None,
            canvas: None,
            import_tx,
            import_rx,
        };
        
        // In headless mode, use a reasonable default viewport size for layout calculations
        // This is needed for proper text extraction and layout, even without visual rendering
        if config_clone.headless {
            // Use a standard desktop viewport size for headless mode
            browser.set_viewport_size(1920, 1080);
        }
        // In GUI mode, viewport will be set by the GUI when window size is known
        
        Ok(browser)
    }

    pub fn set_viewport_size(&mut self, width: u32, height: u32) {
        // The same size changes nothing; a layout that is told so would be laid out again for no reason.
        if self.viewport == (width, height) {
            return;
        }
        self.viewport = (width, height);
        self.renderer.set_viewport_size(width, height);
        let (css_width, css_height) = self.css_viewport();
        // First the layout, so a resize listener that measures sees the new sizes.
        if let Some(page) = self.page.as_ref() {
            page.layout.set_viewport(width, height);
        }
        self.script.set_viewport(css_width, css_height);
    }

    /// The viewport in CSS pixels: the window size divided by the page zoom.
    fn css_viewport(&self) -> (u32, u32) {
        let zoom = self.zoom;
        ((self.viewport.0 as f32 / zoom).round() as u32, (self.viewport.1 as f32 / zoom).round() as u32)
    }

    /// Sets the page zoom: the page lays out at the window size divided by `factor`, its
    /// display list and hit regions are in window pixels, and `window.devicePixelRatio` is
    /// `factor`. Clamped to 0.25 through 5.0.
    pub fn set_zoom(&mut self, factor: f32) {
        let factor = if factor.is_finite() { factor.clamp(0.25, 5.0) } else { 1.0 };
        self.zoom = factor;
        if let Some(page) = self.page.as_ref() {
            page.layout.set_zoom(factor);
        }
        let (css_width, css_height) = self.css_viewport();
        self.script.set_viewport(css_width, css_height);
        self.script.run_host_call(&format!("window.devicePixelRatio = {factor};"));
    }

    /// The page zoom factor.
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Tells the page whether the user prefers a dark colour scheme, for `prefers-color-scheme`.
    pub fn set_prefers_dark(&mut self, dark: bool) {
        self.dark = dark;
        if let Some(page) = self.page.as_ref() {
            page.layout.set_dark(dark);
        }
        self.script.run_host_call(&format!("if (window.__celeris_set_prefers_dark) window.__celeris_set_prefers_dark({dark});"));
    }

    /// Stops page bytecode at interpreter checkpoints when the host sets the
    /// flag. Network futures must also be cancelled by the embedding host.
    pub fn set_interrupt_flag(&mut self, flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>) {
        self.script.set_interrupt_flag(flag);
    }

    /// Rebuilds the current document's frame without fetching resources or
    /// re-running scripts, laying the page out only if it changed. Returns None before a page has loaded.
    pub fn reflow(&mut self) -> Option<rendering::DisplayList> {
        self.sync_field_caret();
        let page = self.page.as_ref()?;
        let mut list = page.layout.current_list();
        self.paint_selection(&mut list);
        script::profile::part(script::profile::MOTION, || self.schedule_motion_events());
        if let Some(page) = self.page.as_mut() {
            page.images.scan_due = true;
        }
        Some(list)
    }

    /// Tells the page of the animations and transitions that started, went on or ended. The events
    /// are timers in the page, so `pump` delivers them.
    fn schedule_motion_events(&mut self) {
        let Some(page) = self.page.as_ref() else { return };
        let mut calls = String::new();
        for event in page.layout.take_motion_events() {
            let name = crate::indexed_db::json_string(&event.name);
            calls.push_str(&format!("__celeris_schedule_event({}, '{}', {name}, {}, '{}');", event.node, event.kind, event.elapsed, event.pseudo));
        }
        if !calls.is_empty() {
            self.script.run_host_call(&calls);
        }
    }

    /// Adds the selection's highlight and the caret to a display list: a translucent box over each
    /// selected run of characters, and a thin bar at a collapsed caret (from the page's text runs).
    fn paint_selection(&mut self, list: &mut rendering::DisplayList) {
        self.script.run_host_call("__celeris_selection_text = __celeris_geometry();");
        let geometry = self.script.host_text("__celeris_selection_text");
        let parts: Vec<usize> = geometry.split(',').filter_map(|p| p.parse().ok()).collect();
        if parts.len() != 5 || parts[0] == 0 {
            return;
        }
        let (start, end, collapsed) = ((parts[0], parts[1]), (parts[2], parts[3]), parts[4] == 1);
        let highlight = rendering::Color::new(51, 144, 255, 110);
        if !collapsed {
            let mut rects: Vec<(f32, f32, f32, f32)> = Vec::new();
            for run in list.text_runs() {
                for (i, pair) in run.boundaries.windows(2).enumerate() {
                    let position = (run.node, run.start + i);
                    if position >= start && position < end {
                        rects.push((pair[0], pair[1], run.y, run.height));
                    }
                }
            }
            for (left, right, y, height) in merge(rects) {
                list.add_item(rendering::DisplayItem::Rectangle { x: left, y, width: (right - left).max(0.0), height, color: highlight });
            }
        } else {
            let caret = list.text_runs().iter().find_map(|run| {
                if run.node != start.0 || start.1 < run.start || start.1 > run.start + run.boundaries.len().saturating_sub(1) {
                    return None;
                }
                Some((run.boundaries[start.1 - run.start], run.y, run.height))
            });
            if let Some((x, y, height)) = caret {
                list.add_item(rendering::DisplayItem::Rectangle { x, y, width: 1.5, height, color: rendering::Color::new(0, 0, 0, 255) });
            }
        }
    }

    /// A click at `(x, y)` in page content coordinates (the page's scroll offset
    /// included). The element under the point gets mousedown, mouseup and click,
    /// and a link it is on, or a link's enclosing frame, navigates unless a
    /// script prevented the click. A click inside an iframe goes to that frame's
    /// document. Navigations come back through `take_page_requests`.
    pub async fn click(&mut self, x: f32, y: f32) -> ClickOutcome {
        let Some(list) = self.reflow() else { return ClickOutcome::default() };
        let Some(node) = list.node_at((x, y)) else { return ClickOutcome::default() };
        // A click in an iframe belongs to the frame's own document, which follows its own links.
        if self.frame_under((x, y)) == Some(node) {
            self.pointer_down(x, y);
            let outcome = self.pointer_up(x, y);
            self.follow_frame_links().await;
            return outcome;
        }
        let result = self.script.dispatch_click(node as u32, x, y);
        // The default action runs on the element the click fired on, and only if a click fired.
        if !result.prevented && result.target != 0 {
            self.control_default(result.target);
        }
        let navigate = if result.prevented { None } else { result.navigate };
        let open_tab = if result.prevented { None } else { result.open_tab };
        self.queue_link_navigation(navigate.clone(), open_tab);
        ClickOutcome { node: Some(node), default_prevented: result.prevented, navigate }
    }

    /// Sends a key event to the focused element (or the body): `kind` is "keydown" or
    /// "keyup", `key` and `code` are the DOM key and code (for example "a" and "KeyA",
    /// "Enter" and "Enter"). The page's default actions run here too: Tab moves focus,
    /// a printable key types into a text field, Backspace deletes, Enter submits a text
    /// field's form or clicks a link or button, and Space clicks a button on keyup.
    /// Do not also send the typed character through [`Browser::text_input`].
    pub fn key_down(&mut self, key: &str, code: &str, modifiers: Modifiers) -> KeyOutcome {
        self.acted |= key != "Escape";
        self.key_event("keydown", key, code, modifiers)
    }

    /// The keyup counterpart of [`Browser::key_down`].
    pub fn key_up(&mut self, key: &str, code: &str, modifiers: Modifiers) -> KeyOutcome {
        self.key_event("keyup", key, code, modifiers)
    }

    /// Committed text that did not come from key events, such as a paste. It is typed
    /// into the focused text field, at its end.
    pub fn text_input(&mut self, text: &str) {
        if self.page.is_none() || self.in_focused_frame(|child| child.text_input(text)).is_some() {
            return;
        }
        self.script.run_host_call(&format!("__celeris_text({});", crate::indexed_db::json_string(text)));
    }

    /// An IME composition started in the focused field: `compositionstart` fires.
    pub fn ime_start(&mut self) {
        self.ime_call("start", "")
    }

    /// The IME's uncommitted text is now `text`: `compositionupdate` fires and the field
    /// shows `text` after the text it had when the composition started.
    pub fn ime_update(&mut self, text: &str) {
        self.ime_call("update", text)
    }

    /// The composition committed `text`: `compositionend` fires and the field keeps `text`.
    pub fn ime_end(&mut self, text: &str) {
        self.ime_call("end", text)
    }

    fn ime_call(&mut self, phase: &str, text: &str) {
        if self.page.is_none() || self.in_focused_frame(|child| child.ime_call(phase, text)).is_some() {
            return;
        }
        let call = format!("__celeris_composition({}, {});", crate::indexed_db::json_string(phase), crate::indexed_db::json_string(text));
        self.script.run_host_call(&call);
    }

    fn key_event(&mut self, kind: &str, key: &str, code: &str, modifiers: Modifiers) -> KeyOutcome {
        if self.page.is_none() {
            return KeyOutcome::default();
        }
        if let Some(outcome) = self.in_focused_frame(|child| child.key_event(kind, key, code, modifiers)) {
            return outcome;
        }
        let call = format!(
            "__celeris_key({}, {}, {}, {});",
            crate::indexed_db::json_string(kind),
            crate::indexed_db::json_string(key),
            crate::indexed_db::json_string(code),
            modifiers.bits()
        );
        self.script.run_host_call(&call);
        self.take_script_form_requests();
        let prevented = self.script.host_flag("__celeris_key_prevented");
        let submit = self.script.host_number("__celeris_key_submit");
        let activate = self.script.host_number("__celeris_key_activate");
        if !prevented {
            if submit != 0 {
                self.submit(submit);
            }
            if activate != 0 {
                self.key_activate(activate);
            }
        }
        KeyOutcome { prevented }
    }

    /// The click a key press asks for (Enter on a link or button, Space on a button): the
    /// click event fires and the control's default action runs. A link navigates unless a
    /// listener prevents the click.
    fn key_activate(&mut self, node: usize) {
        let navigate = self.page.as_ref().and_then(|page| {
            let root = page.root.borrow();
            let element = find_node(&root, node)?;
            if !element.is_element("a") {
                return None;
            }
            let href = element.get_attribute("href")?.trim().to_string();
            let url = url::Url::parse_with_base(&href, url::Url::parse(&page.base_url).ok().as_ref()).ok()?.to_string();
            Some((url, opens_new_tab(element.get_attribute("target"))))
        });
        if !self.script_click(node) {
            return;
        }
        self.control_default(node);
        if let (Some((url, new_tab)), Some(page)) = (navigate, self.page.as_mut()) {
            page.requests.push(if new_tab { PageRequest::OpenTab { url, background: false } } else { PageRequest::Navigate { url, replace: false } });
        }
    }

    /// Runs the page's due work: timers (including zero-delay ones), posted
    /// messages and the microtasks they queue, up to a fixed budget. Returns
    /// whether any task ran, meaning the page may have changed; call
    /// [`Browser::reflow`] and repaint then. Cheap when nothing is due.
    pub fn pump(&mut self) -> bool {
        if self.page.is_none() {
            return false;
        }
        // `import()` of modules not loaded yet: fetch their graphs on a task, then complete the request.
        for (id, specifier, referrer) in self.script.take_import_requests() {
            self.start_import(id, &specifier, &referrer);
        }
        let mut imported = false;
        while let Ok((id, result)) = self.import_rx.try_recv() {
            if let Err(error) = self.script.finish_import(id, result) {
                log::warn!(target: "javascript", "import() failed: {error}");
            }
            imported = true;
        }
        let pumping = crate::script::profile::enabled().then(std::time::Instant::now);
        let mut ran = imported | self.script.pump_due();
        if let Some(pumping) = pumping {
            crate::script::profile::record(crate::script::profile::PUMP, pumping.elapsed());
        }
        ran |= self.tell_layout();
        if self.page.as_ref().is_some_and(|page| page.layout.tick_motion()) {
            // Taken here and not at the next paint, so a page out of sight hears of its ends too.
            if let Some(page) = self.page.as_ref() {
                page.layout.relayout();
            }
            self.schedule_motion_events();
            ran = true;
        }
        self.take_script_form_requests();
        if self.page.as_ref().is_some_and(|page| page.images.scan_due || !page.layout.image_changes.borrow().is_empty()) {
            self.scan_images(false);
        }
        ran |= self.apply_images(false);
        ran |= self.load_text_fonts();
        ran |= self.scroll_with_drag();
        let mut repainted = Vec::new();
        if let Some(page) = self.page.as_mut() {
            // Messages between this page and its frames, delivered synchronously. Those for the page
            // that embeds this one wait for it.
            let mut to_frames = std::collections::HashSet::new();
            for (target, text) in self.script.take_frame_messages() {
                if target == 0 {
                    self.for_parent.push(text);
                } else if let Some(child) = page.child_frames.get_mut(&(target as usize)) {
                    child.script.deliver_frame_message(0, &text);
                    to_frames.insert(target as usize);
                }
            }
            // Frames run their own work; a frame whose layout changed repaints here.
            for (node, child) in page.child_frames.iter_mut() {
                let touched = child.pump() | to_frames.contains(node);
                for text in std::mem::take(&mut child.for_parent) {
                    ran |= self.script.deliver_frame_message(*node as u32, &text);
                }
                if touched && let Some(list) = child.frame_list() {
                    repainted.push((*node, std::sync::Arc::new(list)));
                }
            }
            for (node, list) in repainted.iter() {
                page.layout.frames.borrow_mut().insert(*node, list.clone());
                page.layout.mark_dirty();
            }
        }
        ran |= !repainted.is_empty();
        ran
    }

    /// Tells the page's scripts of a new layout or scroll offset: scroll events fire and the
    /// observers look again. Returns whether that changed the page.
    fn tell_layout(&mut self) -> bool {
        let Some(page) = self.page.as_mut() else { return false };
        let scroll = page.layout.scroll();
        let moved = scroll != page.told.1;
        let boxes = std::mem::take(&mut *page.layout.scrolled.borrow_mut());
        let number = page.layout.layout_number();
        if !moved && boxes.is_empty() && number.is_none_or(|number| number == page.told.0) {
            return false;
        }
        page.told = (number.unwrap_or(page.told.0), scroll);
        let layout = std::rc::Rc::clone(&page.layout);
        self.script.run_host_call(&format!("__celeris_layout_changed({moved}, {boxes:?});"));
        layout.layout_number() != number || layout.scroll() != scroll
    }

    /// Starts the fetch of one `import()` request: the specifier resolves against its referrer, or
    /// against the page for a classic script. The result is sent back on `import_tx`.
    fn start_import(&mut self, id: u32, specifier: &str, referrer: &str) {
        let base = if referrer.is_empty() {
            self.page.as_ref().map(|page| page.base_url.clone()).unwrap_or_default()
        } else {
            referrer.to_string()
        };
        let map = match &self.page {
            Some(page) => networking::Uri::parse(&page.base_url).map(|base| import_map::ImportMap::of(&page.root.borrow(), &base)).unwrap_or_default(),
            None => self.import_map.clone(),
        };
        let entry = map.resolve(specifier, &base);
        let tx = self.import_tx.clone();
        let Some(entry) = entry else {
            let _ = tx.send((id, Err(format!("cannot resolve {specifier}"))));
            return;
        };
        let manager = std::sync::Arc::clone(&self.networking.manager);
        let linked = self.script.linked_modules();
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    let url = entry.clone();
                    let result = gather_module_graph(manager, entry, map, linked).await;
                    match &result {
                        Ok(modules) => log::info!(target: "network", "import {url}: {} module(s)", modules.len()),
                        Err(error) => log::info!(target: "network", "import {url} failed: {error}"),
                    }
                    let _ = tx.send((id, result));
                });
            }
            Err(_) => {
                let _ = tx.send((id, Err("no async runtime to fetch the module".to_string())));
            }
        }
    }

    /// The current document as HTML markup, after scripts changed it.
    pub fn document_html(&self) -> Option<String> {
        let page = self.page.as_ref()?;
        let mut out = String::new();
        script::dom_tree::serialize_all(&page.root.borrow(), &mut out);
        Some(out)
    }

    /// A handle for fetching resources through this browser's network stack (its cookies and
    /// cache). It is `Clone` and `Send`, so a host can fetch on another task without borrowing
    /// the browser.
    pub fn fetcher(&self) -> Fetcher {
        Fetcher { manager: std::sync::Arc::clone(&self.networking.manager) }
    }

    /// Fetches a resource through the engine's own network stack. See [`Browser::fetcher`].
    pub async fn fetch_bytes(&self, url: &str) -> Result<(Vec<u8>, Option<String>), Box<dyn Error>> {
        self.fetcher().fetch_bytes(url).await
    }

    /// Fetches the page's images that have not loaded yet and waits for them. Returns whether
    /// any arrived; call [`Browser::reflow`] then. A live page needs no call: [`Browser::pump`]
    /// loads its images in the background.
    pub async fn load_images(&mut self) -> bool {
        let mut any = false;
        // Pictures of boxes that only appear once others have loaded take another round.
        for _ in 0..3 {
            self.reflow();
            self.scan_images(true);
            while let Some(page) = self.page.as_mut() {
                if !page.images.wait().await {
                    break;
                }
            }
            if !self.apply_images(true) {
                break;
            }
            any = true;
        }
        any
    }

    /// Fetches the fonts the page's text needs and waits for them. Returns whether any arrived;
    /// call [`Browser::reflow`] then. A live page needs no call, as with
    /// [`Browser::load_images`].
    pub async fn load_fonts(&mut self) -> bool {
        let mut any = false;
        // Text can need a second file once the first is in place, or failed.
        for _ in 0..3 {
            self.reflow();
            self.scan_fonts();
            let Some(page) = self.page.as_mut() else { break };
            while page.fonts.wait().await {}
            let changed = page.fonts.apply(&page.layout.fonts, true);
            if changed {
                page.layout.fonts_changed();
                any = true;
            }
            if !changed && !page.layout.fonts.has_wanted() {
                break;
            }
        }
        self.tell_fonts();
        any
    }

    /// Asks for the fonts the page needs and shows the ones that came. Returns whether text changed.
    fn load_text_fonts(&mut self) -> bool {
        self.scan_fonts();
        let changed = self.apply_fonts();
        self.tell_fonts();
        changed
    }

    fn tell_fonts(&mut self) {
        if self.config.enable_javascript && self.page.as_ref().is_some_and(|page| page.layout.fonts.take_news()) {
            self.script.run_host_call("__celeris_fonts_told();");
        }
    }

    fn scan_fonts(&mut self) {
        let manager = std::sync::Arc::clone(&self.networking.manager);
        if let Some(page) = self.page.as_mut().filter(|page| page.layout.fonts.has_wanted()) {
            page.fonts.start(&page.layout.fonts, &page.base_url, &manager, &page.layout.measure());
        }
    }

    /// Lays text out again in the fonts that arrived. Returns whether any did.
    fn apply_fonts(&mut self) -> bool {
        let Some(page) = self.page.as_mut() else { return false };
        let changed = page.fonts.apply(&page.layout.fonts, false);
        if changed {
            page.layout.fonts_changed();
        }
        changed
    }

    /// Starts fetching the images the page shows that were not asked for yet.
    fn scan_images(&mut self, all: bool) {
        let manager = std::sync::Arc::clone(&self.networking.manager);
        if let Some(page) = self.page.as_mut() {
            page.images.scan(&page.layout, &page.base_url, &manager, all);
        }
    }

    /// Shows the images that arrived and tells their elements. Returns whether the page changed.
    fn apply_images(&mut self, now: bool) -> bool {
        let Some(page) = self.page.as_mut() else { return false };
        let (changed, events) = page.images.apply(&page.layout, now);
        for (node, loaded) in &events {
            self.script.fire_event(*node, if *loaded { "load" } else { "error" });
        }
        changed || !events.is_empty()
    }

    /// Measures text the way the embedder will draw it; without this,
    /// layout guesses widths from character counts.
    pub fn set_text_measure(&mut self, measure: std::sync::Arc<dyn rendering::TextMeasure>) {
        self.measure = Some(std::sync::Arc::clone(&measure));
        let measure = rendering::widths::KeptWidths::over(measure);
        if let Some(page) = self.page.as_ref() {
            page.layout.set_measure(std::sync::Arc::clone(&measure));
        }
        self.renderer.set_text_measure(measure);
    }

    /// Script errors go to the console as well, as `("error", message)`.
    fn report_script_error(&self, message: &str) {
        log::warn!(target: "javascript", "{message}");
        if let Some(console) = &self.console {
            let _ = console.send(("error".to_string(), message.to_string()));
        }
    }

    /// The `<title>` of the last loaded page, whitespace collapsed.
    /// Navigation and history requests the page made since the last call
    /// (from scripts at load or in later events), for the embedder to act on.
    pub fn take_page_requests(&mut self) -> Vec<PageRequest> {
        let mut requests = self.script.take_page_requests();
        if let Some(page) = self.page.as_mut() {
            requests.append(&mut page.requests);
        }
        requests
    }

    /// The user typed into a text field: its value becomes `value` and an
    /// `input` event fires. Call [`Browser::reflow`] to see it.
    pub fn set_control_value(&mut self, node: usize, value: &str) -> bool {
        let Some(page) = self.page.as_ref() else { return false };
        let changed = {
            let mut root = page.root.borrow_mut();
            match find_node_mut(&mut root, node) {
                Some(element) if element.is_element("textarea") => {
                    *element.children_mut() = vec![dom::Node::new(dom::NodeType::Text(value.to_string()))];
                    true
                }
                Some(element) => {
                    if forms::keeps_typed_value(element) {
                        let default = element.get_attribute("value").map(str::to_string);
                        page.layout.note_default(node, default);
                    }
                    element.set_attribute("value", value);
                    true
                }
                None => false,
            }
        };
        if changed {
            page.layout.mark_dirty();
            self.script.dispatch_event(node, "input");
        }
        changed
    }

    /// The user clicked a control: its `click` event fires, then what the
    /// control does unless a listener prevented it (checkboxes toggle, radio
    /// buttons select, submit buttons submit their form).
    pub fn activate(&mut self, node: usize) -> bool {
        let Some(page) = self.page.as_ref() else { return false };
        if find_node(&page.root.borrow(), node).is_none() {
            return false;
        }
        if !self.script_click(node) {
            return true;
        }
        self.control_default(node);
        true
    }

    /// Clicks `node` as the user does without the pointer. Returns whether its default action
    /// goes on.
    fn script_click(&mut self, node: usize) -> bool {
        self.script.run_host_call(&format!("__celeris_activate({node});"));
        !self.script.host_flag("__celeris_click_prevented")
    }

    /// The nearest element at or above `node` that does something when clicked: a click on the
    /// icon in a button is a click on the button. `None` when that is disabled.
    fn activatable(&self, node: usize) -> Option<usize> {
        let page = self.page.as_ref()?;
        let root = page.root.borrow();
        let mut current = Some(node);
        while let Some(id) = current {
            let element = find_node(&root, id)?;
            let tag = element.tag_name().unwrap_or("").to_ascii_lowercase();
            if matches!(tag.as_str(), "input" | "button" | "select" | "textarea" | "label" | "summary") || tag == "a" && element.get_attribute("href").is_some() {
                return (tag == "label" || element.get_attribute("disabled").is_none()).then_some(id);
            }
            current = parent_of(&root, id);
        }
        None
    }

    /// The default action of a click on `node` that no listener prevented: a submit control
    /// submits its form, a select opens, and a label activates its control. A checkbox or radio
    /// has changed with the click itself, where scripts run.
    fn control_default(&mut self, node: usize) {
        let Some(node) = self.activatable(node) else { return };
        let Some(page) = self.page.as_ref() else { return };
        let kind = {
            let root = page.root.borrow();
            let Some(element) = find_node(&root, node) else { return };
            let tag = element.tag_name().unwrap_or("").to_ascii_lowercase();
            let kind = element.get_attribute("type").unwrap_or("").to_ascii_lowercase();
            (tag, kind)
        };
        match (kind.0.as_str(), kind.1.as_str()) {
            ("input", "checkbox") if !self.config.enable_javascript => self.toggle_checked(node, None),
            ("input", "radio") if !self.config.enable_javascript => self.toggle_checked(node, Some(true)),
            ("input", "submit" | "image") | ("button", "submit" | "") => {
                self.submit(node);
            }
            ("select", _) => self.open_select(node),
            ("label", _) => {
                if let Some(control) = self.label_control(node) {
                    self.activate(control);
                }
            }
            _ => {}
        }
    }

    /// Submits the form `node` belongs to (pressing Enter in a field, or a
    /// submit button).
    pub fn submit(&mut self, node: usize) -> bool {
        let Some(page) = self.page.as_ref() else { return false };
        let form = {
            let root = page.root.borrow();
            forms::submission::form_of(&root, node)
        };
        let Some(form) = form else { return false };
        let unchecked = |page: &Page| find_node(&page.root.borrow(), node).is_some_and(|n| n.get_attribute("formnovalidate").is_some());
        let invalid = self.page.as_ref().filter(|page| !unchecked(page)).map(|page| page.layout.invalid_controls(form)).unwrap_or_default();
        if let Some(&first) = invalid.first() {
            for control in &invalid {
                self.script.dispatch_event(*control, "invalid");
            }
            self.script.run_host_call(&format!("__celeris_focus_node({first});"));
            return true;
        }
        self.script.run_host_call(&format!("__celeris_submit_event({form}, {node});"));
        if self.script.host_flag("__celeris_submit_prevented") {
            return true;
        }
        self.navigate_form(form, node)
    }

    /// The navigation a form submission makes once its submit event was not prevented:
    /// a GET form navigates to its action with its fields as the query, a POST form sends them as
    /// the body. `submitter` is the
    /// control that submitted it (its own button is included in the query).
    fn navigate_form(&mut self, form: usize, submitter: usize) -> bool {
        let Some(page) = self.page.as_mut() else { return false };
        let root = page.root.borrow();
        let Some(form_node) = find_node(&root, form) else { return false };
        // The button that submits may say otherwise than the form.
        let button = find_node(&root, submitter).filter(|_| submitter != form);
        let says = |own: &str, form: &str| button.and_then(|b| b.get_attribute(own)).or_else(|| form_node.get_attribute(form)).map(|v| v.trim().to_string());
        let method = says("formmethod", "method").unwrap_or_default().to_ascii_lowercase();
        if method == "dialog" {
            drop(root);
            self.script.run_host_call(&format!("__celeris_close_dialog({form}, {submitter});"));
            return true;
        }
        let action = says("formaction", "action").filter(|a| !a.is_empty()).unwrap_or_else(|| page.url.clone());
        let Ok(mut url) = url::Url::parse_with_base(&action, url::Url::parse(&page.base_url).ok().as_ref()) else {
            return false;
        };
        let entries = forms::submission::entries(&root, form_node, submitter);
        let new_tab = opens_new_tab(says("formtarget", "target").as_deref());
        let post = (method == "post" && matches!(url.scheme(), "http" | "https")).then(|| {
            let (body, content_type) = forms::submission::encode(&entries, &says("formenctype", "enctype").unwrap_or_default());
            let policy = forms::submission::referrer_policy(&root);
            let (origin, referrer) = match url::Url::parse(&page.url) {
                Ok(from) => forms::submission::sender(&policy, &from, &url),
                Err(_) => ("null".to_string(), None),
            };
            FormPost { content_type, body, origin, referrer }
        });
        if post.is_none() {
            url.set_search(&forms::submission::url_encoded(&entries));
            url.set_hash("");
        }
        drop(root);
        let url = url.to_string();
        page.requests.push(match post {
            Some(post) => PageRequest::Submit { url, post, new_tab },
            None if new_tab => PageRequest::OpenTab { url, background: false },
            None => PageRequest::Navigate { url, replace: false },
        });
        true
    }

    /// Queues where a clicked link leads: this page, or a new tab for a target that names another window.
    fn queue_link_navigation(&mut self, navigate: Option<String>, open_tab: Option<String>) {
        let Some(page) = self.page.as_mut() else { return };
        if let Some(url) = open_tab {
            page.requests.push(PageRequest::OpenTab { url, background: false });
        } else if let Some(url) = navigate {
            page.requests.push(PageRequest::Navigate { url, replace: false });
        }
    }

    /// Asks for the page's icon: its `<link rel="icon">` address, else `/favicon.ico`.
    fn queue_favicon(&mut self) {
        let Some(page) = self.page.as_mut() else { return };
        let base = url::Url::parse(&page.base_url).ok();
        let declared = {
            let root = page.root.borrow();
            icon_href(&root)
        };
        let href = declared.unwrap_or_else(|| "/favicon.ico".to_string());
        if let Ok(url) = url::Url::parse_with_base(href.trim(), base.as_ref()) {
            page.requests.push(PageRequest::Favicon { url: url.to_string() });
        }
    }

    /// Navigates for a form that script asked to submit (`requestSubmit()` or
    /// `submit()`), once the host has read the request.
    fn take_script_form_requests(&mut self) {
        let form = self.script.host_number("__celeris_form_request");
        if form == 0 {
            return;
        }
        let submitter = self.script.host_number("__celeris_form_submitter");
        self.script.run_host_call("__celeris_form_request = 0;");
        self.navigate_form(form, submitter);
    }

    /// Asks the host for the popup of a `<select>`: its options in order (optgroups included) and
    /// the selected one.
    fn open_select(&mut self, node: usize) {
        let Some(page) = self.page.as_mut() else { return };
        let (options, selected) = {
            let root = page.root.borrow();
            let Some(select) = find_node(&root, node) else { return };
            let mut options = Vec::new();
            let mut selected = 0;
            let mut visit = |option: &dom::Node, group: Option<&dom::Node>, options: &mut Vec<SelectOptionInfo>| {
                if option.get_attribute("selected").is_some() {
                    selected = options.len();
                }
                let mut text = String::new();
                option.collect_text(&mut text);
                let group_disabled = group.is_some_and(|g| g.get_attribute("disabled").is_some());
                options.push(SelectOptionInfo {
                    label: text.split_whitespace().collect::<Vec<_>>().join(" "),
                    disabled: group_disabled || option.get_attribute("disabled").is_some(),
                    group: group.map(|g| g.get_attribute("label").unwrap_or("").to_string()),
                });
            };
            for child in select.children().iter() {
                if child.is_element("option") {
                    visit(child, None, &mut options);
                } else if child.is_element("optgroup") {
                    for option in child.children().iter().filter(|c| c.is_element("option")) {
                        visit(option, Some(child), &mut options);
                    }
                }
            }
            (options, selected)
        };
        let rect = page.layout.element_box(node).unwrap_or([0.0; 4]);
        page.requests.push(PageRequest::SelectPopup { options, selected, rect });
        self.select_popup = Some(node);
    }

    /// Has the pages play their video and sound with `backend`. Without one nothing plays.
    pub fn set_canvas_backend(&mut self, backend: std::sync::Arc<dyn canvas::CanvasBackend>) {
        self.script.set_canvas_backend(std::sync::Arc::clone(&backend));
        self.canvas = Some(backend);
    }

    pub fn set_media_backend(&mut self, backend: std::sync::Arc<dyn media::MediaBackend>) {
        self.script.set_media_backend(std::sync::Arc::clone(&backend));
        self.media = Some(backend);
    }

    /// The user came to the next page from one of its site they acted on, so it may play sound
    /// before they act on it.
    pub fn set_user_active(&mut self) {
        self.script.set_user_active();
    }

    /// Whether the user acted on this page, and `url` is of the same site.
    pub fn user_acted_near(&self, url: &str) -> bool {
        let host = |url: &str| crate::networking::Uri::parse(url).ok().map(|uri| uri.host().trim_start_matches("www.").to_ascii_lowercase());
        let Some((here, there)) = self.page.as_ref().and_then(|page| host(&page.base_url)).zip(host(url)) else { return false };
        self.acted && (here == there || here.ends_with(&format!(".{there}")) || there.ends_with(&format!(".{here}")))
    }

    /// Sets the language of the engine's own strings (control labels and validation messages),
    /// as a BCP 47 tag such as `ko-KR`. Without it the system's first language is used.
    pub fn set_language(&mut self, tag: &str) {
        locale::set_language(tag);
    }

    /// Chooses option `index` of the `<select>` whose popup is open: it becomes the selected
    /// option, and `input` and `change` fire. Returns false when no popup is open or the index
    /// is not a choosable option.
    pub fn select_choose(&mut self, index: usize) -> bool {
        if let Some(frame) = self.select_frame.take() {
            return self.in_frame(frame, (0.0, 0.0), |child, _, _| child.select_choose(index)).unwrap_or(false);
        }
        let Some(node) = self.select_popup.take() else { return false };
        self.script.run_host_call(&format!("__celeris_select_ok = __celeris_select_index({node}, {index});"));
        self.script.host_flag("__celeris_select_ok")
    }

    /// The control a `<label>` names: its `for` target, else its first control.
    fn label_control(&self, label: usize) -> Option<usize> {
        let page = self.page.as_ref()?;
        let root = page.root.borrow();
        let label_node = find_node(&root, label)?;
        match label_node.get_attribute("for") {
            Some(target) => element_with_id(&root, target).filter(|found| is_labelable(found)).map(|found| found.id()),
            None => first_labelable(label_node).map(|found| found.id()),
        }
    }

    fn toggle_checked(&mut self, node: usize, set: Option<bool>) {
        let Some(page) = self.page.as_ref() else { return };
        page.layout.mark_dirty();
        let mut root = page.root.borrow_mut();
        let group = find_node(&root, node).and_then(|n| n.get_attribute("name").map(str::to_string));
        let checked = match find_node(&root, node) {
            Some(element) => set.unwrap_or(element.get_attribute("checked").is_none()),
            None => return,
        };
        if checked && set.is_some() && let Some(group) = group {
            // Choosing a radio button clears the others of its group.
            uncheck_radios(&mut root, &group);
        }
        if let Some(element) = find_node_mut(&mut root, node) {
            if checked {
                element.set_attribute("checked", "");
            } else {
                element.remove_attribute("checked");
            }
        }
    }

    /// The pointer moved to `(x, y)` in page coordinates: the elements it enters and
    /// leaves get mouseover, mouseout, mouseenter and mouseleave, the element under it
    /// gets pointermove and mousemove, and `:hover` follows it on the next reflow.
    pub fn pointer_move(&mut self, x: f32, y: f32) {
        let scroll = self.scroll_offset();
        self.held_at = (x - scroll.0, y - scroll.1);
        // The frame a press began in hears the whole drag; else the one under the pointer does.
        let frame = self.press_frame.or_else(|| if self.pressing.is_some() { None } else { self.frame_under((x, y)) });
        if let Some(left) = self.over_frame.filter(|left| Some(*left) != frame) {
            self.in_frame(left, (0.0, 0.0), |child, _, _| child.pointer_move(-1.0, -1.0));
        }
        self.over_frame = frame;
        if let Some(frame) = frame {
            self.in_frame(frame, (x, y), |child, x, y| child.pointer_move(x, y));
            if self.press_frame.is_some() {
                return;
            }
        }
        let out = self.pressing.is_some() && self.out_of_view((x, y));
        let node = self.page.as_ref().filter(|_| !out).and_then(|page| page.layout.painted_hit((x, y))).unwrap_or(0);
        self.script.run_host_call(&format!("__celeris_pointer_move({node}, {x}, {y});"));
        let Some((from_x, from_y)) = self.pressing else { return };
        if !self.dragging && (x - from_x).hypot(y - from_y) < DRAG_START {
            return;
        }
        self.dragging = true;
        self.extend_selection((x, y));
    }

    /// A drag from a press in text extends the selection to the text nearest the pointer.
    fn extend_selection(&mut self, point: (f32, f32)) {
        if !self.selecting || self.script.host_flag("__celeris_pointer_holds") {
            return;
        }
        let nearest = self.page.as_ref().and_then(|page| page.layout.nearest_text(point));
        if let Some((text, offset)) = self.hit_text(point.0, point.1).or(nearest) {
            self.script.run_host_call(&format!("__celeris_extend_selection({text}, {offset});"));
        }
    }

    /// Whether a point of the page is outside the window.
    fn out_of_view(&self, (x, y): (f32, f32)) -> bool {
        let scroll = self.scroll_offset();
        let (x, y) = (x - scroll.0, y - scroll.1);
        x < 0.0 || y < 0.0 || x >= self.viewport.0 as f32 || y >= self.viewport.1 as f32
    }

    /// While a selection is dragged past the top or bottom of the window the page scrolls that
    /// way, faster the further out the pointer is.
    fn scroll_with_drag(&mut self) -> bool {
        if !self.is_dragging() {
            return false;
        }
        let y = self.held_at.1;
        let past = if y < 0.0 { y } else { (y - self.viewport.1 as f32).max(0.0) };
        if past == 0.0 {
            return false;
        }
        let before = self.scroll_offset();
        self.scroll_to(before.0, before.1 + (past * 0.3).clamp(-40.0, 40.0));
        let after = self.scroll_offset();
        if after == before {
            return false;
        }
        self.extend_selection((self.held_at.0 + after.0, y + after.1));
        true
    }

    /// Whether a held press is being dragged, so the selection may have changed with the last move.
    pub fn is_dragging(&self) -> bool {
        self.dragging && self.selecting
    }

    /// The modifier keys that are down, for the mouse events that follow.
    pub fn set_pointer_modifiers(&mut self, modifiers: Modifiers) {
        let call = format!("__celeris_modifiers({});", modifiers.bits());
        self.script.run_host_call(&call);
        if let Some(page) = self.page.as_mut() {
            for child in page.child_frames.values_mut() {
                child.script.run_host_call(&call);
            }
        }
    }

    /// A wheel turn of `(dx, dy)` at `(x, y)`: the element under it gets a wheel event,
    /// and unless a listener prevents it the document scrolls by that amount.
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> WheelOutcome {
        // A frame scrolls first; the page does once the frame is at its end.
        if let Some(frame) = self.frame_under((x, y))
            && let Some(outcome) = self.in_frame(frame, (x, y), |child, x, y| child.wheel(x, y, dx, dy))
            && (outcome.prevented || outcome.scrolled)
        {
            return outcome;
        }
        let node = self.page.as_ref().and_then(|page| page.layout.painted_hit((x, y))).unwrap_or(0);
        self.script.run_host_call(&format!("__celeris_wheel({node}, {x}, {y}, {dx}, {dy});"));
        if self.script.host_flag("__celeris_wheel_prevented") {
            return WheelOutcome { prevented: true, scrolled: false };
        }
        // The innermost overflow container under the pointer scrolls first; the page scrolls
        // only once it reaches its end.
        if let Some(page) = self.page.as_ref() {
            if let Some(container) = page.layout.scroll_container_at((x, y)) {
                let before = page.layout.container_scroll(container.node);
                let reach = (container.content_height - container.height).max(0.0);
                let after = (before + dy / page.layout.zoom()).clamp(0.0, reach);
                if after != before {
                    page.layout.set_container_scroll(container.node, after);
                    return WheelOutcome { prevented: false, scrolled: true };
                }
            }
        }
        let before = self.scroll_offset();
        self.scroll_to(before.0 + dx, before.1 + dy);
        WheelOutcome { prevented: false, scrolled: self.scroll_offset() != before }
    }

    /// The button went down at `(x, y)`: `:active` applies to the element under it,
    /// pointerdown and mousedown fire, and focus moves unless mousedown is prevented.
    /// Pair it with [`Browser::pointer_up`], which sends the click. [`Browser::click`] is the
    /// same press and release at one point.
    pub fn pointer_down(&mut self, x: f32, y: f32) -> PressOutcome {
        self.pointer_down_button(x, y, 0)
    }

    /// The text position under the window point `(x, y)`: the DOM text node (or text field) and
    /// the character offset in its text, the boundary nearest the point. `None` over no text.
    pub fn hit_text(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        self.sync_field_caret();
        self.page.as_ref()?.layout.text_offset_at((x, y))
    }

    /// Gives the layout the focused field's caret, so the field scrolls to keep it in view.
    fn sync_field_caret(&self) {
        if let Some(page) = self.page.as_ref() {
            page.layout.set_field_caret(self.caret_position());
        }
    }

    /// [`Browser::pointer_down`] for the given button: 0 primary, 1 middle, 2 secondary.
    /// Its mousedown and pointerdown carry `button` and `buttons`.
    pub fn pointer_down_button(&mut self, x: f32, y: f32, button: u8) -> PressOutcome {
        self.pointer_down_clicks(x, y, button, 1)
    }

    /// [`Browser::pointer_down_button`] with the click count (1 for a single click, 2 for a double
    /// click). After the page's handlers, a primary press places the caret (or selects the word
    /// for a double click) at the text under the point, unless the press was prevented.
    pub fn pointer_down_clicks(&mut self, x: f32, y: f32, button: u8, clicks: u32) -> PressOutcome {
        self.acted = true;
        let node = self.page.as_ref().and_then(|page| page.layout.hit_test((x, y))).unwrap_or(0);
        self.focus_frame = None;
        if button == 0 {
            self.dragging = false;
            self.selecting = false;
        }
        if let Some(frame) = self.frame_under((x, y)) {
            // The page's own focus ends: the keyboard is the frame's now.
            self.script.run_host_call("if (document.activeElement && document.activeElement !== document.body) document.activeElement.blur();");
            self.press_frame = Some(frame);
            self.focus_frame = Some(frame);
            let outcome = self.in_frame(frame, (x, y), |child, x, y| child.pointer_down_clicks(x, y, button, clicks));
            return outcome.unwrap_or(PressOutcome { prevented: false });
        }
        let prevented = self.script.dispatch_pointer_down(node as u32, x, y, button, clicks);
        if !prevented && button == 0 {
            // Text that cannot be selected keeps the selection as it is.
            let hit = self.hit_text(x, y);
            let (text, offset) = hit.unwrap_or((0, 0));
            let kept = self.page.as_ref().is_some_and(|page| page.layout.is_unselectable(text) || page.layout.is_unselectable(node));
            if !kept {
                self.script.run_host_call(&format!("__celeris_place_caret({text}, {offset}, {clicks});"));
                // A drag from beside the text selects from the text nearest the press.
                if hit.is_none() && let Some((text, offset)) = self.page.as_ref().and_then(|page| page.layout.nearest_text((x, y))) {
                    self.script.run_host_call(&format!("__celeris_anchor({text}, {offset});"));
                }
                self.selecting = true;
            }
        }
        if button == 0 {
            self.pressing = Some((x, y));
        }
        PressOutcome { prevented }
    }

    /// Opens the context menu at `(x, y)`: fires a cancelable contextmenu event at the element
    /// there. The page draws no menu itself; `link` is the absolute address of the nearest
    /// link, for the embedder's menu.
    pub fn context_menu(&mut self, x: f32, y: f32) -> ContextMenuOutcome {
        if let Some(frame) = self.frame_under((x, y))
            && let Some(outcome) = self.in_frame(frame, (x, y), |child, x, y| child.context_menu(x, y))
        {
            return outcome;
        }
        let node = self.page.as_ref().and_then(|page| page.layout.hit_test((x, y))).unwrap_or(0);
        let (prevented, link) = self.script.dispatch_context_menu(node as u32, x, y);
        ContextMenuOutcome { prevented, link }
    }

    /// The button went up at `(x, y)`: `:active` ends, pointerup and mouseup fire on the element
    /// under it, and a click fires when the press began on the same element or a related one
    /// (on their nearest common ancestor). The click's default action runs unless prevented.
    /// Reports the click's outcome like [`Browser::click`] does.
    pub fn pointer_up(&mut self, x: f32, y: f32) -> ClickOutcome {
        self.pointer_up_button(x, y, 0)
    }

    /// [`Browser::pointer_up`] for the given button. Only the primary button clicks; another
    /// button's release sends auxclick instead, and its outcome has no navigation or target.
    pub fn pointer_up_button(&mut self, x: f32, y: f32, button: u8) -> ClickOutcome {
        if let Some(frame) = self.press_frame.take()
            && let Some(outcome) = self.in_frame(frame, (x, y), |child, x, y| child.pointer_up_button(x, y, button))
        {
            return ClickOutcome { node: Some(frame), default_prevented: outcome.default_prevented, navigate: None };
        }
        let pressed = if button == 0 { self.pressing.take() } else { None };
        // Let go outside the window, over nothing: what the page has further down is not under it.
        let out = self.out_of_view((x, y));
        if button == 0 {
            self.dragging = false;
        }
        let node = self.page.as_ref().filter(|_| !out).and_then(|page| page.layout.hit_test((x, y))).unwrap_or(0);
        let mut result = self.script.dispatch_pointer_up(node as u32, x, y, button);
        // A page whose scripts were stopped still has working links.
        if result.refused
            && let Some(at) = pressed
            && let Some(page) = self.page.as_ref()
            && let Some((link, url)) = page.link_at(node)
            && page.layout.hit_test(at).and_then(|from| page.link_at(from)).is_some_and(|(from, _)| from == link)
        {
            result.navigate = Some(url);
        }
        if !result.prevented && result.target != 0 {
            self.control_default(result.target);
        }
        let navigate = if result.prevented { None } else { result.navigate };
        let open_tab = if result.prevented { None } else { result.open_tab };
        self.queue_link_navigation(navigate.clone(), open_tab);
        ClickOutcome { node: Some(node), default_prevented: result.prevented, navigate }
    }

    /// Where the input method's candidate window should sit: the focused element's border
    /// box in page coordinates, as `[x, y, width, height]`. Until the engine tracks the caret
    /// inside a field this is the whole field. `None` when nothing is focused or the element
    /// is not laid out.
    pub fn caret_rect(&self) -> Option<[f32; 4]> {
        if let Some(child) = self.focused_frame() {
            let [x, y, width, height] = child.caret_rect()?;
            let region = self.page.as_ref()?.layout.painted_region(self.focus_frame?)?;
            let scroll = child.scroll_offset();
            return Some([x + region.x - scroll.0, y + region.y - scroll.1, width, height]);
        }
        self.sync_field_caret();
        let page = self.page.as_ref()?;
        let node = self.script.host_number("__celeris_focused");
        if node == 0 {
            return None;
        }
        // The caret at its text position when the page has one; the whole field otherwise.
        let (text, offset) = self.caret_position()?;
        let list = page.layout.current_list();
        for run in list.text_runs() {
            if run.node != text || offset < run.start || offset > run.start + run.boundaries.len().saturating_sub(1) {
                continue;
            }
            let x = run.boundaries[offset - run.start];
            return Some([x, run.y, 1.0, run.height]);
        }
        page.layout.element_box(node)
    }

    /// Whether a text field or text area holds the caret: keys typed then go to the field,
    /// and the arrows and Space do not scroll the page.
    pub fn text_field_focused(&self) -> bool {
        self.focused_frame().map_or_else(|| self.caret_position().is_some(), Browser::text_field_focused)
    }

    /// The caret position (text node or field, and character offset) when the selection is collapsed.
    pub fn caret_position(&self) -> Option<(usize, usize)> {
        let text = self.script.host_number("__celeris_caret_node");
        if text == 0 {
            return None;
        }
        Some((text as usize, self.script.host_number("__celeris_caret_offset") as usize))
    }

    /// The clipboard request the page made with its last key (copy, cut or paste), taken once. A copy
    /// or cut carries the text to put on the clipboard (the page may have changed it through its copy
    /// event). A paste asks the embedder to read the clipboard and call `text_input`.
    pub fn take_clipboard_request(&mut self) -> Option<ClipboardRequest> {
        if let Some(request) = self.in_focused_frame(Browser::take_clipboard_request) {
            return request;
        }
        let kind = self.script.host_text("__celeris_clipboard_kind");
        if kind.is_empty() {
            return None;
        }
        let text = self.script.host_text("__celeris_clipboard_text");
        self.script.run_host_call("__celeris_clipboard_kind = ''; __celeris_clipboard_text = '';");
        Some(match kind.as_str() {
            "copy" => ClipboardRequest::Copy(text),
            "cut" => ClipboardRequest::Cut(text),
            _ => ClipboardRequest::Paste,
        })
    }

    /// The text the selection covers, for copy and cut (empty when nothing is selected).
    pub fn selected_text(&self) -> String {
        if let Some(child) = self.focused_frame() {
            return child.selected_text();
        }
        self.script.host_text("__celeris_selected_text")
    }

    /// The CSS `cursor` of the element under the page point `(x, y)`. `cursor` inherits,
    /// so this is the value of the nearest element at or above it that sets one; "auto"
    /// when none does.
    pub fn cursor_at(&self, x: f32, y: f32) -> String {
        let Some(page) = self.page.as_ref() else { return "auto".to_string() };
        let Some(mut node) = page.layout.painted_hit((x, y)) else { return "auto".to_string() };
        if let (Some(child), Some(region)) = (page.child_frames.get(&node), page.layout.painted_region(node)) {
            let scroll = child.scroll_offset();
            return child.cursor_at(x - region.x + scroll.0, y - region.y + scroll.1);
        }
        loop {
            if let Some(cursor) = page.layout.computed_text(node, "cursor") {
                return cursor;
            }
            let (parent, default) = {
                let root = page.root.borrow();
                (parent_of(&root, node), default_cursor(&root, node))
            };
            // The browser's own cursors: a link, button or select shows a hand, a text field a bar.
            if let Some(default) = default {
                return default.to_string();
            }
            match parent {
                Some(parent) => node = parent,
                None => return "auto".to_string(),
            }
        }
    }

    /// The document's scroll offset (x, y) in page pixels.
    pub fn scroll_offset(&self) -> (f32, f32) {
        self.page.as_ref().map(|page| page.layout.scroll()).unwrap_or((0.0, 0.0))
    }

    /// Scrolls the document to (x, y) in page pixels, kept within the page.
    pub fn scroll_to(&mut self, x: f32, y: f32) {
        if let Some(page) = self.page.as_mut() {
            page.layout.set_scroll(x, y);
            page.images.scan_due = true;
        }
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The colour that fits around the page: its `<meta name="theme-color">` for the
    /// current colour scheme, else the background it paints. `None` when it sets neither.
    pub fn page_colour(&self) -> Option<(u8, u8, u8)> {
        let page = self.page.as_ref()?;
        theme_colour(&page.root.borrow(), &page.layout.media())
            .or_else(|| page.layout.painted_canvas().and_then(opaque))
    }

    /// Forwards `console.*` calls from page scripts as `(level, message)`.
    /// Whether the page's scripts were stopped for memory since this was last asked. The embedder can then
    /// offer a reload; the other pages are unaffected.
    pub fn take_memory_stop(&mut self) -> bool {
        self.script.take_memory_stop()
    }

    pub fn set_console_log_sender(&mut self, sender: std::sync::mpsc::Sender<(String, String)>) {
        self.console = Some(sender.clone());
        self.script.set_console_sender(sender);
    }
    
    pub async fn load_url(&mut self, url: &str) -> Result<(crate::rendering::DisplayList, String), Box<dyn Error>> {
        self.load_from(url, None).await
    }

    /// Loads what the server answers to a form, or to a plain request without one.
    async fn load_from(&mut self, url: &str, post: Option<&FormPost>) -> Result<(crate::rendering::DisplayList, String), Box<dyn Error>> {
        info!(target: "browser", "Starting request for URL: {}", url);

        let fetched = self.networking.manager.fetch_document(url, post).await?;
        debug!(target: "browser", "Status {} for {}", fetched.response.status.code, fetched.url);
        let raw_content = networking::document_text(&fetched.response, &fetched.url);
        self.load_html(&raw_content, &fetched.url).await
    }

    /// Loads supplied HTML through the normal script, style and layout pipeline.
    /// Relative resources resolve against `base_url`. Useful for deterministic
    /// embedders and fixtures without fetching the main document.
    pub async fn load_html(&mut self, source: &str, base_url: &str) -> Result<(rendering::DisplayList, String), Box<dyn Error>> {
        let mut loading = self.begin(source, base_url).await?;
        let shared_dom_root = std::rc::Rc::clone(&loading.root);
        let base_uri = loading.base_uri.clone();
        let layout = std::rc::Rc::clone(&loading.layout);
        if self.config.enable_javascript {
            self.import_map = base_uri.as_ref().map(|base| import_map::ImportMap::of(&shared_dom_root.borrow(), base)).unwrap_or_default();
            while let Some(script) = loading.scripts.pop_front() {
                self.run_page_script(script, base_uri.as_ref(), &mut loading.prefetch).await;
                for script in self.written_scripts(&shared_dom_root).into_iter().rev() {
                    loading.scripts.push_front(script);
                }
            }
            if let Err(e) = self.script.dom_content_loaded() {
                log::warn!(target: "javascript", "Error firing DOMContentLoaded: {}", e);
            }
            self.run_inserted_scripts(&shared_dom_root, base_uri.as_ref(), &mut loading.prefetch).await;
            self.script.run_tasks();
        }
        self.scroll_to_fragment(&loading);

        // The sheets that scripts added or changed.
        let sheets = self.load_stylesheets(&shared_dom_root.borrow(), base_uri.as_ref(), &mut loading.prefetch, &layout.sheets()).await;
        log::info!(target: "browser", "Loaded stylesheets with {} rules", sheets.iter().map(|s| s.rules.len()).sum::<usize>());
        layout.set_sheets(sheets);
        layout.mark_dirty();
        self.show_page(&loading);
        drop(loading);
        self.queue_favicon();
        self.load_frames().await;
        let display_list = self.reflow().ok_or("No loaded document")?;
        self.renderer.paint(&display_list)?;
        let root = shared_dom_root.borrow();
        Ok((display_list, self.extract_text_content(&root)))
    }

    /// Parses a document, loads its style sheets and lays it out, with none of its scripts run.
    async fn begin(&mut self, source: &str, base_url: &str) -> Result<loading::Loading, Box<dyn Error>> {
        let url = base_url;
        // Use the full HTML content as-is - the parser should handle DOCTYPE, comments, etc.
        let html_content = source.to_string();

        log::trace!(target: "browser", "Parsed HTML content (first 500 chars): {}",
            html_content.chars().take(500).collect::<String>());
        if html_content.len() > 500 {
            log::trace!(target: "browser", "HTML content truncated (total length: {} chars)", html_content.len());
        }

        debug!(target: "browser", "Starting HTML parsing");
        let mut parser = html::parser::Parser::new(html_content);
        parser.set_scripting(cfg!(any(feature = "liora", feature = "legacy-js")));
        let mut dom = parser.parse();
        if let Some(root) = dom.root_mut() {
            rendering::shadow::declare_roots(root);
        }
        let quirks = parser.quirks() && url != "about:srcdoc";

        let dom_root = dom.root().ok_or("No root node found")?;
        self.title = self
            .find_first_element(dom_root, "title")
            .map(|t| {
                let text: String = t
                    .children()
                    .iter()
                    .filter_map(|c| match c.node_type() {
                        dom::NodeType::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            })
            .filter(|t| !t.is_empty());
        let root_node = self
            .find_first_element(dom_root, "html")
            .unwrap_or(dom_root);
        
        // Wrap DOM root in Rc<RefCell<>> for shared mutable access
        use std::rc::Rc;
        use std::cell::RefCell;
        let shared_dom_root = Rc::new(RefCell::new(root_node.clone()));

        // Everything the parsed document names starts downloading now.
        let base_url = document_base(&shared_dom_root.borrow(), url);
        let base_uri = crate::networking::Uri::parse(&base_url).ok();
        let mut prefetch = prefetch::Prefetch::new(self.networking.clone());
        if let Some(base) = &base_uri {
            let root = shared_dom_root.borrow();
            let mut sources = Vec::new();
            self.collect_css_sources(&root, &mut sources);
            let scripts = if self.config.enable_javascript { page_scripts(&root) } else { Vec::new() };
            let script_urls = scripts.iter().filter_map(|script| match script {
                PageScript::External { src, .. } => Some(src.as_str()),
                PageScript::Module { src, .. } => src.as_deref(),
                PageScript::Inline { .. } => None,
            });
            let style_urls = sources.iter().filter_map(|source| match source {
                CssSource::External(href, _, _) => Some(href.as_str()),
                CssSource::Inline(..) => None,
            });
            for reference in script_urls.chain(style_urls) {
                if let Ok(resolved) = base.resolve_reference(reference) {
                    prefetch.start(&resolved);
                }
            }
        }

        // The layout is shared with the script host from the start, so a script
        // that measures while the page loads gets geometry. Its styles are set
        // once the page's stylesheets have loaded.
        let layout = rendering::LayoutService::new(
            std::rc::Rc::clone(&shared_dom_root),
            css::style::StyleEngine::new(Default::default()),
            rendering::flow::ImageSizes::new(),
            rendering::flow::Frames::new(),
            self.renderer.measure_handle(),
            self.viewport,
        );
        layout.set_zoom(self.zoom);
        layout.set_quirks(quirks);
        layout.set_dark(self.dark);
        self.script.set_layout_service(std::rc::Rc::clone(&layout));
        // Scripts see the styled page, as they wait for the sheets before them in a browser.
        let sheets = self.load_stylesheets(&shared_dom_root.borrow(), base_uri.as_ref(), &mut prefetch, &[]).await;
        layout.set_sheets(sheets);
        if self.config.enable_javascript {
            self.script.begin_page();
            self.script.set_page(url, self.css_viewport());
            self.script.run_host_call(&format!("window.__celeris_prefers_dark = {};", self.dark));
            self.script.bind_document(Rc::clone(&shared_dom_root));
            if let Some(doctype) = parser.doctype() {
                let quoted = |text: Option<&str>| format!("'{}'", text.unwrap_or("").replace('\\', "\\\\").replace('\'', "\\'").replace(['\n', '\r', '\u{2028}', '\u{2029}'], " "));
                self.script.run_host_call(&format!("__celeris_set_doctype({}, {}, {});", quoted(Some(&doctype.name)), quoted(doctype.public.as_deref()), quoted(doctype.system.as_deref())));
            }
            if quirks {
                self.script.run_host_call("document.compatMode = 'BackCompat';");
            }
            let failed: Vec<String> = layout.sheets().iter().filter(|sheet| sheet.failed).map(|sheet| sheet.owner.to_string()).collect();
            self.script.run_host_call(&format!("__celeris_markup_links([{}]);", failed.join(",")));
        }
        Ok(loading::Loading::new(shared_dom_root, layout, url.to_string(), base_url, base_uri, prefetch, self.config.enable_javascript))
    }
    
    /// Execute a classic script against the retained page. Call `reflow` after
    /// execution (including errors, which can follow partial DOM mutations).
    /// This does not dispatch events or run an asynchronous browser event loop.
    pub fn evaluate_script(&mut self, source: &str, origin: &str) -> Result<(), String> {
        if self.page.is_none() { return Err("No loaded document".into()); }
        if !self.config.enable_javascript { return Err("JavaScript is disabled".into()); }
        self.script.run_script(source, origin)
    }

    pub fn extract_text_content(&self, node: &dom::Node) -> String {
        let mut text = String::new();
        self.extract_text_content_recursive(node, &mut text);
        text
    }
    
    fn extract_text_content_recursive(&self, node: &dom::Node, text: &mut String) {
        match node.node_type() {
            dom::NodeType::Element { tag_name, .. } => {
                // Skip non-content elements
                if matches!(tag_name.as_str(), "script" | "style" | "meta" | "link" | "head") {
                    return;
                }
                
                // Process children
                for child in node.children() {
                    self.extract_text_content_recursive(child, text);
                }
                
                // Add newlines after block elements
                if matches!(
                    tag_name.as_str(),
                    "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" |
                    "article" | "section" | "header" | "footer" | "br" |
                    "ul" | "ol" | "li" | "table" | "tr" | "form"
                ) {
                    text.push('\n');
                }
            }
            dom::NodeType::Text(content) => {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    // Text nodes hold decoded text already.
                    let decoded = trimmed;
                    if !decoded.trim().is_empty() {
                        if !text.is_empty() && !text.ends_with('\n') && !text.ends_with(' ') {
                            text.push(' ');
                        }
                        text.push_str(&decoded);
                    }
                }
            }
            _ => {}
        }
    }

    fn find_first_element<'a>(&self, node: &'a dom::Node, tag_name: &str) -> Option<&'a dom::Node> {
        match node.node_type() {
            dom::NodeType::Element { tag_name: t, .. } if t.eq_ignore_ascii_case(tag_name) => {
                return Some(node);
            }
            _ => {}
        }

        for child in node.children() {
            if let Some(found) = self.find_first_element(child, tag_name) {
                return Some(found);
            }
        }

        None
    }

    fn extract_content(&self, node: &dom::Node) {
        match node.node_type() {
            dom::NodeType::Element {
                tag_name,
                attributes,
                ..
            } => {
                trace!(target: "browser", "Processing element: {} with {} children", 
                    tag_name, node.children().len());

                // Skip non-content elements
                if matches!(tag_name.as_str(), "script" | "style" | "meta" | "link") {
                    debug!(target: "browser", "Skipping non-content element: {}", tag_name);
                    return;
                }


                // Process children
                for child in node.children().iter() {
                    self.extract_content(child);
                }

                // Add newlines after block elements
                if matches!(
                    tag_name.as_str(),
                    "div"
                        | "p"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "article"
                        | "section"
                        | "header"
                        | "footer"
                        | "br"
                        | "ul"
                        | "ol"
                        | "li"
                        | "table"
                        | "tr"
                        | "form"
                ) {
                    log::trace!(target: "browser", "Block element: {}", tag_name);
                }
            }
            dom::NodeType::Text(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    log::trace!(target: "browser", "Processing text node: {}", text);
                }
            }
            dom::NodeType::Comment(_) => {
                debug!(target: "browser", "Skipping comment node");
            }
        }
    }

    fn print_dom_structure(&self, node: &dom::Node, indent: usize) {
        let indent_str = " ".repeat(indent);

        match node.node_type() {
            dom::NodeType::Element {
                tag_name,
                attributes,
                ..
            } => {
                log::trace!(target: "browser", "{}Element: <{}>", indent_str, tag_name);
                if !attributes.is_empty() {
                    log::trace!(target: "browser", "{}Attributes: {:?}", indent_str + "  ", attributes);
                }

                // Process all children
                for child in node.children().iter() {
                    self.print_dom_structure(child, indent + 2);
                }
            }
            dom::NodeType::Text(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    log::trace!(target: "browser", "{}Text: \"{}\"", indent_str, text);
                }
            }
            dom::NodeType::Comment(comment) => {
                log::trace!(target: "browser", "{}Comment: \"{}\"", indent_str, comment);
            }
        }
    }

    /// Runs one of the document's scripts.
    async fn run_page_script(&mut self, script: PageScript, base_uri: Option<&crate::networking::Uri>, prefetch: &mut prefetch::Prefetch) {
        debug!(target: "browser", "Script start: {}", match &script {
            PageScript::Inline { label, .. } => label.clone(),
            PageScript::External { src, deferred, .. } => format!("external {src} (deferred: {deferred})"),
            PageScript::Module { label, src, .. } => format!("{label} {}", src.as_deref().unwrap_or("inline")),
        });
        match script {
            PageScript::Inline { source, node, label } => {
                debug!(target: "browser", "Executing {label}");
                self.script.set_current_script(Some(node));
                if let Err(e) = self.script.run_script(&source, &label) {
                    log::warn!(target: "javascript", "Inline script error: {}", e);
                    self.report_script_error(&e);
                }
            }
            PageScript::External { src, node, .. } => {
                let Some(base_uri) = base_uri else { return };
                self.script.set_current_script(Some(node));
                let ran = self.run_external_script(&src, base_uri, prefetch).await;
                // `load` (or `error`) follows the script's execution, before the next script runs.
                self.script.set_current_script(None);
                self.script.fire_event(node, if ran { "load" } else { "error" });
            }
            PageScript::Module { src, source, label, .. } => {
                let Some(base_uri) = base_uri else { return };
                // `document.currentScript` is null in module code.
                self.run_module_script(src.as_deref(), source, &label, base_uri, prefetch).await;
            }
        }
        self.script.set_current_script(None);
    }

    /// Loads each `<iframe src>` of the page as a document of its own, sized
    /// to the frame, sharing this browser's network and cookies. Frames do
    /// not nest further, and a page gets at most a few.
    async fn load_frames(&mut self) {
        for (node, child, url) in self.new_frames() {
            let (node, Some((child, list))) = loading::load_frame(node, child, url, None).await else { continue };
            if let Some(page) = self.page.as_mut() {
                page.layout.frames.borrow_mut().insert(node, std::sync::Arc::new(list));
                page.layout.mark_dirty();
                page.child_frames.insert(node, child);
            }
        }
    }

    /// A browser for each `<iframe src>` of the page: its element, the browser and the address.
    fn new_frames(&self) -> Vec<(usize, Browser, String)> {
        const MAX_FRAMES: usize = 8;
        const MAX_DEPTH: u32 = 1;
        if self.frame_depth >= MAX_DEPTH || !self.config.enable_javascript {
            return Vec::new();
        }
        let Some(page) = self.page.as_ref() else { return Vec::new() };
        let Ok(base) = crate::networking::Uri::parse(&page.base_url) else { return Vec::new() };
        let mut wanted = Vec::new();
        collect_frames(&page.root.borrow(), &mut wanted);
        let mut frames = Vec::new();
        for (node, src, width, height) in wanted.into_iter().take(MAX_FRAMES) {
            let Ok(url) = base.resolve_reference(&src) else { continue };
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                continue;
            }
            let Ok(mut child) = Browser::over(self.config.clone(), self.networking.clone()) else { continue };
            child.frame_depth = self.frame_depth + 1;
            child.script.set_in_frame(true);
            if let Some(measure) = &self.measure {
                child.set_text_measure(std::sync::Arc::clone(measure));
            }
            if let Some(media) = &self.media {
                child.set_media_backend(std::sync::Arc::clone(media));
            }
            if let Some(canvas) = &self.canvas {
                child.set_canvas_backend(std::sync::Arc::clone(canvas));
            }
            if let Some(console) = &self.console {
                child.set_console_log_sender(console.clone());
            }
            child.set_viewport_size(width, height);
            frames.push((node, child, url));
        }
        frames
    }

    /// Runs the `<script>` elements page scripts created and inserted (loaders
    /// such as analytics and reCAPTCHA add their real code this way), in
    /// document order, firing `load` or `error` at each. Scripts those add
    /// run too, up to a limit.
    async fn run_inserted_scripts(
        &mut self,
        root: &std::rc::Rc<std::cell::RefCell<dom::Node>>,
        base_uri: Option<&crate::networking::Uri>,
        prefetch: &mut prefetch::Prefetch,
    ) {
        const MAX_INSERTED_SCRIPTS: usize = 64;
        self.import_map = base_uri.map(|base| import_map::ImportMap::of(&root.borrow(), base)).unwrap_or_default();
        let mut done = std::collections::HashSet::new();
        for _ in 0..MAX_INSERTED_SCRIPTS {
            let created = self.script.created_scripts();
            let next = page_scripts(&root.borrow()).into_iter().find(|script| {
                let node = script.node();
                created.contains(&node) && !done.contains(&node)
            });
            let Some(script) = next else { break };
            let node = script.node();
            done.insert(node);
            let ran = match script {
                PageScript::Inline { source, label, .. } => {
                    self.script.set_current_script(Some(node));
                    if let Err(e) = self.script.run_script(&source, &format!("inserted {label}")) {
                        self.report_script_error(&e);
                    }
                    true
                }
                PageScript::External { src, .. } => match base_uri {
                    Some(base_uri) => {
                        self.script.set_current_script(Some(node));
                        self.run_external_script(&src, base_uri, prefetch).await
                    }
                    None => false,
                },
                PageScript::Module { src, source, label, .. } => match base_uri {
                    Some(base_uri) => {
                        self.run_module_script(src.as_deref(), source, &label, base_uri, prefetch).await;
                        true
                    }
                    None => false,
                },
            };
            self.script.set_current_script(None);
            self.script.fire_event(node, if ran { "load" } else { "error" });
        }
    }

    /// Fetches a module script's graph and runs it. An inline module is
    /// named after the page, so its relative imports resolve against it.
    async fn run_module_script(
        &mut self,
        src: Option<&str>,
        inline: Option<String>,
        label: &str,
        base_uri: &crate::networking::Uri,
        prefetch: &mut prefetch::Prefetch,
    ) {
        let page = base_uri.to_string();
        debug!(target: "browser", "Loading {label} ({})", src.unwrap_or("inline"));
        let (entry, entry_source) = match (src, inline) {
            (Some(src), _) => match base_uri.resolve_reference(src) {
                Ok(url) => (url, None),
                Err(e) => {
                    self.report_script_error(&format!("{label}: cannot resolve '{src}': {e}"));
                    return;
                }
            },
            (None, Some(source)) => (format!("{page}#{}", label.replace(' ', "-")), Some(source)),
            (None, None) => return,
        };
        if self.script.has_module(&entry) {
            return;
        }
        let map = self.import_map.clone();
        let mut modules: Vec<script::ModuleSource> = Vec::new();
        let mut queue: std::collections::VecDeque<(String, Option<String>)> = std::collections::VecDeque::from([(entry.clone(), entry_source)]);
        let mut seen = std::collections::HashSet::from([entry.clone()]);
        while let Some((url, known)) = queue.pop_front() {
            if modules.len() >= MAX_MODULES {
                self.report_script_error(&format!("{entry}: more than {MAX_MODULES} modules"));
                return;
            }
            let source = match known {
                Some(source) => source,
                None => match self.fetch_module(&url, prefetch).await {
                    Ok(source) => source,
                    Err(reason) => {
                        self.report_script_error(&format!("{url}: {reason}"));
                        return;
                    }
                },
            };
            let requests = match prefetch.module_requests(&url, &source) {
                Ok(requests) => requests,
                Err(e) => {
                    self.report_script_error(&format!("{url}: {e}"));
                    return;
                }
            };
            let mut resolved = std::collections::HashMap::new();
            for specifier in requests {
                let Some(target) = map.resolve(&specifier, &url) else {
                    self.report_script_error(&format!("{url}: cannot resolve module specifier '{specifier}'"));
                    return;
                };
                if !self.script.has_module(&target) && seen.insert(target.clone()) {
                    prefetch.start(&target);
                    queue.push_back((target.clone(), None));
                }
                resolved.insert(specifier, target);
            }
            modules.push(script::ModuleSource { url, source, resolved });
        }
        log::info!(target: "browser", "Running module graph {} ({} modules)", entry, modules.len());
        if let Err(e) = self.script.run_modules(&entry, modules) {
            log::warn!(target: "javascript", "Module error: {}", e);
            self.report_script_error(&e);
        }
    }

    async fn fetch_module(&mut self, url: &str, prefetch: &mut prefetch::Prefetch) -> Result<String, String> {
        let response = crate::script::profile::timed(crate::script::profile::NETWORK, prefetch.take(url)).await?;
        if let Some(reason) = unusable(&response, "javascript") {
            return Err(reason);
        }
        if response.body.len() > MAX_EXTERNAL_SCRIPT_BYTES {
            return Err(format!("module too large ({} bytes)", response.body.len()));
        }
        Ok(patch_script(url, networking::body_text(&response.body)).into_owned())
    }

    async fn run_external_script(
        &mut self,
        src: &str,
        base_uri: &crate::networking::Uri,
        prefetch: &mut prefetch::Prefetch,
    ) -> bool {
        let resolved = match base_uri.resolve_reference(src) {
            Ok(u) => u,
            Err(e) => {
                log::warn!(
                    target: "browser",
                    "Failed to resolve script src '{}' against '{}': {}",
                    src,
                    base_uri,
                    e
                );
                return false;
            }
        };
        debug!(target: "browser", "Loading external JavaScript from {}", resolved);
        let response = match crate::script::profile::timed(crate::script::profile::NETWORK, prefetch.take(&resolved)).await {
            Ok(response) => response,
            Err(e) => {
                log::warn!(target: "browser", "Failed to load external script {}: {}", resolved, e);
                return false;
            }
        };
        if let Some(reason) = unusable(&response, "javascript") {
            log::warn!(target: "browser", "Not running script {}: {}", resolved, reason);
            self.report_script_error(&format!("{resolved}: {reason}"));
            return false;
        }
        if response.body.len() > MAX_EXTERNAL_SCRIPT_BYTES {
            log::warn!(
                target: "javascript",
                "Skipping large external script ({} bytes): {}",
                response.body.len(),
                resolved
            );
            return false;
        }
        let script = patch_script(&resolved, networking::body_text(&response.body));
        log::info!(target: "browser", "Executing external script from {} ({} bytes)", resolved, script.len());
        if let Err(e) = self.script.run_script(&script, &resolved) {
            log::warn!(target: "javascript", "External script error: {}", e);
            self.report_script_error(&e);
        }
        true
    }
}

/// Why a fetched script or stylesheet must not be used: an error status,
/// or an HTML page (an error or login page) where `kind` was expected.
fn unusable(response: &networking::http::Response, kind: &str) -> Option<String> {
    let status = response.status.code;
    if !(200..300).contains(&status) {
        return Some(format!("status {status}"));
    }
    let content_type = response.headers.get("content-type").map(|t| t.to_ascii_lowercase()).unwrap_or_default();
    if content_type.starts_with("text/html") || (kind == "css" && content_type.contains("javascript")) {
        return Some(format!("served as {content_type}"));
    }
    None
}

/// The red, green, blue and alpha of a CSS colour name or hex value.
pub fn css_color(text: &str) -> Option<(u8, u8, u8, u8)> {
    let text = text.trim();
    let color = if text.starts_with('#') { css::Color::from_hex(text) } else { css::Color::from_named(text) }?;
    Some((color.r, color.g, color.b, color.a))
}

/// The bytes of a `data:` URL.
fn data_url(url: &str) -> Option<Vec<u8>> {
    let (meta, payload) = url.strip_prefix("data:")?.split_once(',')?;
    if meta.ends_with(";base64") {
        base64(payload)
    } else {
        Some(percent_decode(payload))
    }
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b' ' | b'\n' | b'\r' | b'\t' => continue,
            b'%' => return base64(&String::from_utf8_lossy(&percent_decode(text))),
            _ => return None,
        };
        buffer = (buffer << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(value) = u8::from_str_radix(&text[i + 1..i + 3], 16)
        {
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// Largest external script run; bigger ones are skipped.
const MAX_EXTERNAL_SCRIPT_BYTES: usize = 16 * 1024 * 1024;

/// Most modules one module script's graph may load.
const MAX_MODULES: usize = 2000;

/// A classic script found in the page.
#[derive(Debug, PartialEq)]
/// A script element to run; `node` is its element, `document.currentScript`
/// while it runs.
enum PageScript {
    /// `label` names it in errors: its `id`, or its place among inline scripts.
    Inline { source: String, node: usize, label: String },
    /// `defer` and `async` scripts run after the parser-blocking ones.
    External { src: String, deferred: bool, node: usize },
    /// `<script type="module">`, external (`src`) or inline (`source`);
    /// modules are deferred.
    Module { src: Option<String>, source: Option<String>, node: usize, label: String },
}

impl PageScript {
    /// The `<script>` element's node ID.
    fn node(&self) -> usize {
        match self {
            Self::External { node, .. } | Self::Inline { node, .. } | Self::Module { node, .. } => *node,
        }
    }

    fn deferred(&self) -> bool {
        matches!(self, Self::External { deferred: true, .. } | Self::Module { .. })
    }
}

fn opaque(colour: rendering::Color) -> Option<(u8, u8, u8)> {
    let (r, g, b, a) = colour.rgba();
    (a == 255).then_some((r, g, b))
}

/// The first `theme-color` whose `media` matches and whose colour is valid and opaque.
fn theme_colour(node: &dom::Node, media: &css::style::Media) -> Option<(u8, u8, u8)> {
    if node.is_element("body") {
        return None;
    }
    if node.is_element("meta")
        && node.get_attribute("name").is_some_and(|name| name.trim().eq_ignore_ascii_case("theme-color"))
        && node.get_attribute("media").is_none_or(|condition| css::style::media_matches(condition, media))
        && let Some(colour) = node.get_attribute("content").and_then(rendering::computed::parse_colour)
        && let Some(rgb) = opaque(colour)
    {
        return Some(rgb);
    }
    node.children().iter().find_map(|child| theme_colour(child, media))
}

/// The page's `<iframe>` elements with a `src`: (node ID, src, width, height),
/// the size from the `width`/`height` attributes or the 300 x 150 default.
fn collect_frames(node: &dom::Node, out: &mut Vec<(usize, String, u32, u32)>) {
    if node.is_element("iframe")
        && let Some(src) = node.get_attribute("src").map(str::trim).filter(|s| !s.is_empty())
    {
        let size = |name: &str, default: u32| {
            node.get_attribute(name)
                .and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok())
                .filter(|v| *v > 0.0)
                .map_or(default, |v| v as u32)
        };
        out.push((node.id(), src.to_string(), size("width", 300), size("height", 150)));
    }
    for child in node.children() {
        collect_frames(child, out);
    }
}

/// The page's classic scripts in document order.
fn page_scripts(node: &dom::Node) -> Vec<PageScript> {
    let mut scripts = Vec::new();
    collect_scripts(node, &mut scripts);
    scripts
}

fn collect_scripts(node: &dom::Node, out: &mut Vec<PageScript>) {
    let dom::NodeType::Element { tag_name, attributes, .. } = node.node_type() else {
        return;
    };
    if tag_name == "script" {
        let has = |name: &str| attributes.iter().any(|a| a.name.eq_ignore_ascii_case(name));
        let is_module = attributes
            .iter()
            .any(|a| a.name.eq_ignore_ascii_case("type") && a.value.trim().eq_ignore_ascii_case("module"));
        if is_module {
            let src = attributes.iter().find(|a| a.name.eq_ignore_ascii_case("src")).map(|a| a.value.clone());
            let source = if src.is_some() { None } else { Some(script_text(node)) };
            let position = out.iter().filter(|s| matches!(s, PageScript::Module { .. })).count() + 1;
            out.push(PageScript::Module { src, source, node: node.id(), label: format!("module script {position}") });
            return;
        }
        // Browsers that run modules skip the fallbacks marked `nomodule`.
        if !is_javascript_script_tag(attributes) || has("nomodule") {
            return;
        }
        if let Some(src) = attributes.iter().find(|a| a.name.eq_ignore_ascii_case("src")) {
            out.push(PageScript::External {
                src: src.value.clone(),
                deferred: has("defer") || has("async"),
                node: node.id(),
            });
        } else {
            let source: String = node
                .children()
                .iter()
                .filter_map(|child| match child.node_type() {
                    dom::NodeType::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            if !source.trim().is_empty() {
                let label = match attributes.iter().find(|a| a.name.eq_ignore_ascii_case("id")) {
                    Some(id) if !id.value.is_empty() => format!("inline script #{}", id.value),
                    _ => {
                        let position = out.iter().filter(|s| matches!(s, PageScript::Inline { .. })).count() + 1;
                        format!("inline script {position}")
                    }
                };
                out.push(PageScript::Inline { source, node: node.id(), label });
            }
        }
        return;
    }
    for child in node.children() {
        collect_scripts(child, out);
    }
}

fn script_text(node: &dom::Node) -> String {
    node.children()
        .iter()
        .filter_map(|child| match child.node_type() {
            dom::NodeType::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn is_javascript_script_tag(attributes: &[dom::Attribute]) -> bool {
    // Default is JavaScript if type is omitted.
    let Some(t) = attributes.iter().find(|a| a.name.eq_ignore_ascii_case("type")) else {
        return true;
    };

    // The MIME type is matched case-insensitively and without parameters (`text/JavaScript; charset=utf-8`).
    let v = t.value.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if v.is_empty() {
        return true;
    }

    // Keep it strict for now: treat anything non-JS (like application/ld+json) as not executable.
    matches!(
        v.as_str(),
        "text/javascript"
            | "application/javascript"
            | "text/ecmascript"
            | "application/ecmascript"
    )
}

impl Browser {
    /// Load all stylesheets from inline <style> tags and external <link rel="stylesheet"> tags.
    async fn load_stylesheets(
        &self,
        root: &dom::Node,
        base_uri: Option<&crate::networking::Uri>,
        prefetch: &mut prefetch::Prefetch,
        known: &[rendering::SheetEntry],
    ) -> Vec<rendering::SheetEntry> {
        const CSS_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

        let mut entries: Vec<rendering::SheetEntry> = Vec::new();
        let mut css_sources = Vec::new();

        // Collect inline styles and external stylesheet URLs
        self.collect_css_sources(root, &mut css_sources);
        log::info!(target: "browser", "Found {} CSS sources", css_sources.len());

        for source in css_sources {
            // Rules read before stay as they are.
            let (CssSource::Inline(key, _, owner) | CssSource::External(key, _, owner)) = &source;
            let same = |entry: &&rendering::SheetEntry| entry.owner == *owner && entry.key == *key && !entry.rules.is_empty();
            if let Some(entry) = known.iter().find(same) {
                entries.push(entry.clone());
                continue;
            }
            match source {
                CssSource::Inline(css, scope, owner) => {
                    entries.push(rendering::SheetEntry { owner, key: css.clone(), rules: Vec::new(), scope, edited: false, failed: false });
                    log::debug!(target: "browser", "Parsing inline CSS ({} chars)", css.len());
                    let mut parser = css::parser::CssParser::new(css.clone());
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parser.parse())) {
                        Ok(parsed) => {
                            log::debug!(target: "browser", "Parsed {} CSS rules from inline styles", parsed.rules().len());
                            if let Some(entry) = entries.last_mut() { entry.rules = parsed.rules().to_vec(); }
                        }
                        Err(e) => {
                            log::error!(target: "browser", "CSS parsing panic in inline styles: {:?}", e);
                            log::error!(target: "browser", "CSS content preview: {}", &css[..css.len().min(200)]);
                        }
                    }
                }
                CssSource::External(href, scope, owner) => {
                    entries.push(rendering::SheetEntry { owner, key: href.clone(), rules: Vec::new(), scope, edited: false, failed: true });
                    let Some(base) = base_uri else { continue };
                    let resolved = match base.resolve_reference(&href) {
                        Ok(r) => r,
                        Err(_) => continue,
                    };
                    
                    // Fetch with timeout to avoid hanging on slow/broken CSS resources
                    let fetch_result = tokio::time::timeout(
                        CSS_FETCH_TIMEOUT,
                        prefetch.take(&resolved)
                    ).await;
                    
                    let response = match fetch_result {
                        Ok(Ok(r)) => r,
                        Ok(Err(e)) => {
                            log::warn!(target: "browser", "Failed to fetch CSS {}: {}", resolved, e);
                            continue;
                        }
                        Err(_) => {
                            log::warn!(target: "browser", "CSS fetch timed out: {}", resolved);
                            continue;
                        }
                    };
                    
                    if let Some(reason) = unusable(&response, "css") {
                        log::warn!(target: "browser", "Not using stylesheet {}: {}", resolved, reason);
                        continue;
                    }
                    if let Some(entry) = entries.last_mut() { entry.failed = false; }
                    let css = css::rebase_urls(&networking::body_text(&response.body), &resolved.to_string());
                    log::debug!(target: "browser", "Parsing external CSS from {} ({} chars)", resolved, css.len());
                    let mut parser = css::parser::CssParser::new(css.clone());
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parser.parse())) {
                        Ok(parsed) => {
                            log::debug!(target: "browser", "Parsed {} CSS rules from {}", parsed.rules().len(), resolved);
                            if let Some(entry) = entries.last_mut() { entry.rules = parsed.rules().to_vec(); }
                        }
                        Err(e) => {
                            log::error!(target: "browser", "CSS parsing panic in {}: {:?}", resolved, e);
                            log::error!(target: "browser", "CSS content preview: {}", &css[..css.len().min(200)]);
                        }
                    }
                }
            }
        }

        entries
    }

    fn collect_css_sources(&self, node: &dom::Node, sources: &mut Vec<CssSource>) {
        self.collect_css_sources_in(node, None, sources);
    }

    /// `scope` is the shadow root `node` lies in, if any: its styles apply
    /// only inside that tree.
    fn collect_css_sources_in(&self, node: &dom::Node, scope: Option<usize>, sources: &mut Vec<CssSource>) {
        if node.is_element("template") {
            return;
        }
        let scope = if node.is_element(rendering::shadow::SHADOW_ROOT_TAG) { Some(node.id()) } else { scope };
        match node.node_type() {
            dom::NodeType::Element { tag_name, attributes, .. } => {
                // Inline <style> tags
                if tag_name.eq_ignore_ascii_case("style") {
                    if let Some(text_node) = node.children().first() {
                        if let dom::NodeType::Text(css) = text_node.node_type() {
                            sources.push(CssSource::Inline(css.clone(), scope, node.id()));
                        }
                    }
                }
                // External <link rel="stylesheet" href="...">
                else if tag_name.eq_ignore_ascii_case("link") {
                    // `rel` is a token list; an alternate stylesheet is not applied by default.
                    let is_stylesheet = attributes
                        .iter()
                        .find(|a| a.name.eq_ignore_ascii_case("rel"))
                        .is_some_and(|rel| {
                            let has = |token: &str| rel.value.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case(token));
                            has("stylesheet") && !has("alternate")
                        });
                    if is_stylesheet {
                        if let Some(href) = attributes.iter().find(|a| a.name.eq_ignore_ascii_case("href")) {
                            sources.push(CssSource::External(href.value.clone(), scope, node.id()));
                        }
                    }
                }

                // Recurse into children
                for child in node.children() {
                    self.collect_css_sources_in(child, scope, sources);
                }
            }
            _ => {}
        }
    }
}

/// Debug hook: `RUNE_SCRIPT_PATCH=<file>` names a file of lines
/// `url-substring<TAB>find<TAB>replace`. Every external script whose URL
/// contains the substring has each `find` replaced by `replace` before it runs.
/// Unset (the default), scripts run unchanged.
fn patch_script<'a>(url: &str, source: std::borrow::Cow<'a, str>) -> std::borrow::Cow<'a, str> {
    // Debug: `RUNE_SCRIPT_DUMP=<dir>` writes each external script as it arrived, named after its URL.
    if let Some(dir) = std::env::var_os("RUNE_SCRIPT_DUMP") {
        let name: String = url.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).take(180).collect();
        let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{name}")), source.as_bytes());
        if let Ok(mut index) = std::fs::OpenOptions::new().create(true).append(true).open(std::path::Path::new(&dir).join("index.txt")) {
            use std::io::Write;
            let _ = writeln!(index, "{name}	{url}");
        }
    }
    let Some(path) = std::env::var_os("RUNE_SCRIPT_PATCH") else { return source };
    let Ok(rules) = std::fs::read_to_string(path) else { return source };
    let mut patched = source.into_owned();
    for line in rules.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(scope), Some(find), Some(replace)) = (parts.next(), parts.next(), parts.next()) else { continue };
        if !scope.is_empty() && url.contains(scope) && !find.is_empty() {
            let hits = patched.matches(find).count();
            log::info!(target: "browser", "script patch: {hits} match(es) of {:?} in {url}", find.chars().take(60).collect::<String>());
            patched = patched.replace(find, replace);
        }
    }
    std::borrow::Cow::Owned(patched)
}

enum CssSource {
    /// Inline CSS, and the shadow root it is scoped to, if any.
    Inline(String, Option<usize>, usize),
    External(String, Option<usize>, usize),
}

#[cfg(test)]
mod tests {
    /// Serves `/<n>.js` after `delay`, as `console.log('<n>')`, one thread
    /// per connection.
    fn serve_slow_scripts(delay: std::time::Duration) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut stream = stream;
                    stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                    loop {
                        let mut head = Vec::new();
                        let mut byte = [0; 1];
                        while !head.ends_with(b"\r\n\r\n") {
                            if stream.read(&mut byte).unwrap_or(0) != 1 {
                                return;
                            }
                            head.push(byte[0]);
                        }
                        let head = String::from_utf8_lossy(&head).to_string();
                        let name = head.split_whitespace().nth(1).unwrap_or("/").trim_start_matches('/').trim_end_matches(".js").to_string();
                        std::thread::sleep(delay);
                        let body = format!("console.log('{name}');");
                        if write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        base
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn iframes_show_their_own_document_inside_the_frame() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buffer = [0; 2048];
                let _ = stream.read(&mut buffer);
                let body = "<html><body style='margin:0'><p style='margin:0'>inner</p></body></html>";
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let html = "<html><body style='margin:0'><p style='margin:0;height:40px'>top</p><iframe src='/inner' width='200' height='50'></iframe></body></html>";
        let (list, _) = browser.load_html(html, &format!("{base}/page")).await.unwrap();
        let items = list.items();
        let clip = items.iter().position(|i| matches!(i, crate::rendering::DisplayItem::Clip { width, height, .. } if *width == 200.0 && *height == 50.0));
        let text = items.iter().position(|i| matches!(i, crate::rendering::DisplayItem::Text { content, y, .. } if content == "inner" && *y >= 40.0));
        assert!(clip.is_some() && text.is_some() && clip < text, "{items:?}");
    }

    /// A server that hands each request it got to the test and answers with `answer(request)`.
    fn telling_server(answer: impl Fn(&str) -> String + Send + 'static) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                loop {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    request.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&request);
                    let length = text.lines().find_map(|line| line.strip_prefix("content-length: ")?.parse::<usize>().ok()).unwrap_or(0);
                    if read == 0 || text.split_once("\r\n\r\n").is_some_and(|(_, body)| body.len() >= length) {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                let _ = stream.write_all(answer(&request).as_bytes());
                let _ = tell.send(request);
            }
        });
        (base, told)
    }

    fn submitted(browser: &mut super::Browser) -> (String, super::FormPost, bool) {
        let requests = browser.take_page_requests();
        requests
            .iter()
            .find_map(|r| if let super::PageRequest::Submit { url, post, new_tab } = r { Some((url.clone(), post.clone(), *new_tab)) } else { None })
            .unwrap_or_else(|| panic!("no form was sent: {requests:?}"))
    }

    #[tokio::test]
    async fn a_login_form_is_posted_and_its_redirect_followed() {
        let (base, told) = telling_server(|request| {
            let (head, body) = if request.starts_with("POST /session") {
                ("302 Found\r\nLocation: /home\r\nSet-Cookie: user=ann; HttpOnly; Path=/", "")
            } else {
                ("200 OK\r\nContent-Type: text/html", "<html><body>welcome</body></html>")
            };
            format!("HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        });
        let (mut browser, _rx) = page_with_log("<html></html>").await;
        let html = "<html><body><form id=f action='/session?a=1' method=post><input type=hidden name=token value='a+b/c='><input id=l name=login><input name=password type=password value='p&amp;ss w\u{f6}rd'>\
<input type=checkbox name=stay checked><input name=off value=1 disabled><fieldset disabled><input name=off2 value=1></fieldset><button name=commit value='Sign in' id=b>Go</button><button name=other>No</button></form><input form=f name=apart value=2></body></html>";
        browser.load_html(html, &format!("{base}/login?next=1#x")).await.unwrap();
        browser.script.run_host_call("document.getElementById('l').value = 'ann'; document.getElementById('b').click();");
        browser.pump();
        let (url, post, new_tab) = submitted(&mut browser);
        assert_eq!((url.as_str(), new_tab), (format!("{base}/session?a=1").as_str(), false));
        assert!(!format!("{post:?}").contains("ss"), "a password is never logged");
        let loading = browser.begin_from(&url, Some(&post)).await.unwrap();
        assert_eq!(loading.url(), format!("{base}/home"));
        let sent = told.recv().unwrap();
        assert!(sent.ends_with("\r\n\r\ntoken=a%2Bb%2Fc%3D&login=ann&password=p%26ss+w%C3%B6rd&stay=on&commit=Sign+in&apart=2"), "{sent}");
        for line in ["POST /session?a=1 HTTP/1.1".to_string(), "content-type: application/x-www-form-urlencoded".into(), format!("origin: {base}"), format!("referer: {base}/login?next=1")] {
            assert!(sent.lines().any(|l| l == line), "{line} in {sent}");
        }
        let followed = told.recv().unwrap();
        assert!(followed.starts_with("GET /home") && followed.contains("cookie: user=ann"), "{followed}");
        assert!(!followed.contains("content-") && !followed.contains("origin"), "{followed}");
    }

    #[tokio::test]
    async fn a_button_says_where_and_how_its_form_is_sent() {
        let (mut browser, rx) = page_with_log("<html><head><meta name=referrer content=no-referrer></head><body><form action='/a' id=f><input name='a\"b' value='1'><textarea name=t>x\ny</textarea><input type=file name=doc>\
<select name=s><option disabled selected>none<option value=2>two</select><select name=m multiple><option selected>one  a<option selected>b</select>\
<button id=b formmethod=POST formaction='/up' formenctype='multipart/form-data' formtarget=_blank>go</button><input type=image id=i name=p formmethod=post formenctype='text/plain'></form></body></html>").await;
        browser.script.run_host_call("document.getElementById('b').click();");
        browser.pump();
        let (url, post, new_tab) = submitted(&mut browser);
        assert!(url.ends_with("/up") && new_tab);
        assert_eq!((post.origin.as_str(), &post.referrer), ("null", &None));
        let boundary = post.content_type.strip_prefix("multipart/form-data; boundary=").unwrap();
        let part = |name: &str, more: &str, value: &str| format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"{more}\r\n\r\n{value}\r\n");
        let expected = [
            part("a%22b", "", "1"),
            part("t", "", "x\r\ny"),
            part("doc", "; filename=\"\"\r\nContent-Type: application/octet-stream", ""),
            part("m", "", "one a"),
            part("m", "", "b"),
            format!("--{boundary}--\r\n"),
        ];
        assert_eq!(String::from_utf8(post.body).unwrap(), expected.concat());
        browser.script.run_host_call("document.getElementById('i').click();");
        browser.pump();
        let (_, post, _) = submitted(&mut browser);
        assert!(String::from_utf8(post.body).unwrap().ends_with("m=b\r\np.x=0\r\np.y=0\r\n"));
        logged(&rx);
        let entries = page_log(&mut browser, &rx, "var d = new FormData(document.getElementById('f'), document.getElementById('b')); console.log(d.getAll('m').join(), d.get('t').length, d.get('doc').name === '', d.has('s'), d.get('a\"b'));");
        assert_eq!(entries, ["one a,b 3 true false 1"]);
    }

    #[tokio::test]
    async fn the_pointer_keys_and_links_work_inside_a_frame() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buffer = [0; 2048];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let next = String::from_utf8_lossy(&buffer[..read]).starts_with("GET /next");
                let body = if next {
                    "<html><body style='margin:0'><p style='margin:0'>arrived</p></body></html>"
                } else {
                    "<html><body style='margin:0'><input id=c type=checkbox style='margin:0;display:block;width:20px;height:20px'><input id=t style='display:block;margin:0;width:100px;height:20px;box-sizing:border-box'><a href='/next' style='display:block;height:20px'>go</a><div style='height:300px'></div>\
<script>var c = document.getElementById('c'), t = document.getElementById('t'); c.onchange = function () { console.log('checked', c.checked); }; document.onmousemove = function (e) { console.log('at', e.clientX, e.clientY); }; t.oninput = function () { console.log('typed', t.value); };</script></body></html>"
                };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let (mut browser, rx) = page_with_log("<html></html>").await;
        let html = "<html><body style='margin:0'><p style='margin:0;height:40px'>top</p><iframe src='/inner' width='200' height='80' style='border:0;display:block'></iframe></body></html>";
        browser.load_html(html, &format!("{base}/page")).await.unwrap();
        browser.pointer_move(10.0, 50.0);
        browser.pointer_down(10.0, 50.0);
        browser.pointer_up(10.0, 50.0);
        assert_eq!(logged(&rx), ["at 10 10", "checked true"]);
        browser.pointer_down(10.0, 70.0);
        browser.pointer_up(10.0, 70.0);
        assert!(browser.text_field_focused());
        browser.key_down("k", "KeyK", Default::default());
        assert_eq!(logged(&rx), ["typed k"]);
        assert!(texts(browser.reflow().unwrap().items()).contains(&"k".to_string()), "the page paints the frame again");
        assert!(browser.wheel(10.0, 50.0, 0.0, 30.0).scrolled);
        assert_eq!(browser.scroll_offset(), (0.0, 0.0), "the frame scrolled, not the page");
        // The link was at 80..100 of the page and is 30 px higher now.
        browser.pointer_down(10.0, 60.0);
        browser.pointer_up(10.0, 60.0);
        browser.follow_frame_links().await;
        assert!(texts(browser.reflow().unwrap().items()).contains(&"arrived".to_string()));
    }

    fn texts(items: &[crate::rendering::DisplayItem]) -> Vec<String> {
        items.iter().filter_map(|i| if let crate::rendering::DisplayItem::Text { content, .. } = i { Some(content.clone()) } else { None }).collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_frames_timers_repaint_the_parent_page() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buffer = [0; 2048];
                let _ = stream.read(&mut buffer);
                let body = "<html><body style='margin:0'><p id='t' style='margin:0'>inner</p><script>setTimeout(function () { document.getElementById('t').textContent = 'later'; }, 5500);</script></body></html>";
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let html = "<html><body style='margin:0'><iframe src='/inner' width='200' height='50'></iframe></body></html>";
        browser.load_html(html, &format!("{base}/page")).await.unwrap();
        let has = |list: &crate::rendering::DisplayList, text: &str| list.items().iter().any(|i| matches!(i, crate::rendering::DisplayItem::Text { content, .. } if content == text));
        let first = browser.reflow().unwrap();
        assert!(has(&first, "inner"), "the first paint shows the frame before its timer");
        let mut repainted = false;
        // Load runs timers up to 5 s away; this one is due after load.
        for _ in 0..1000 {
            if browser.pump() {
                let list = browser.reflow().unwrap();
                if has(&list, "later") {
                    repainted = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(repainted, "the frame's timer did not repaint the parent");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn frames_and_their_page_exchange_messages() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buffer = [0; 2048];
                let _ = stream.read(&mut buffer);
                let body = "<html><body><script>window.addEventListener('message', function (e) { console.log('child got ' + e.data + ' from parent ' + (e.source === window.parent)); if (e.ports[0]) { e.ports[0].onmessage = function (m) { console.log('child port ' + m.data); }; e.ports[0].postMessage('up'); } }); window.parent.postMessage('ping', '*'); window.parent.postMessage('lost', 'https://elsewhere.test');</script></body></html>";
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><body><iframe id='f' src='/inner' width='200' height='50'></iframe><script>
            window.addEventListener('message', function (e) { console.log('parent got ' + e.data + ' from frame ' + (e.source === document.getElementById('f').contentWindow)); });
            var channel = new MessageChannel();
            channel.port1.onmessage = function (m) { console.log('parent port ' + m.data); channel.port1.postMessage('down'); };
            document.getElementById('f').contentWindow.postMessage('pong', location.origin, [channel.port2]);
        </script></body></html>";
        browser.load_html(html, &format!("{base}/page")).await.unwrap();
        let mut logs: Vec<String> = Vec::new();
        for _ in 0..50 {
            browser.pump();
            logs.extend(rx.try_iter().map(|(_, message)| message));
            if logs.iter().any(|line| line.starts_with("child port")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(logs.contains(&"parent got ping from frame true".to_string()), "{logs:?}");
        assert!(logs.contains(&"child got pong from parent true".to_string()), "{logs:?}");
        assert!(logs.contains(&"parent port up".to_string()) && logs.contains(&"child port down".to_string()), "a port works across the frame: {logs:?}");
        assert!(!logs.iter().any(|line| line.contains("lost")), "a message for another origin is not delivered: {logs:?}");
    }

    /// What DuckDuckGo does with a click on a result: a hidden frame moves the page.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_frame_sends_the_page_around_it_to_another_address() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buffer = [0; 2048];
                let _ = stream.read(&mut buffer);
                let body = "<html><body><script>window.addEventListener('message', function (e) { if (e.source === parent) parent.window.location.href = e.data; });</script></body></html>";
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        for (sandbox, moves) in [("", true), ("sandbox='allow-scripts'", false)] {
            let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
            let html = format!("<html><body><iframe id='f' src='/inner' {sandbox}></iframe><script>document.getElementById('f').contentWindow.postMessage('https://example.test/result', location.origin);</script></body></html>");
            browser.load_html(&html, &format!("{base}/page")).await.unwrap();
            let mut asked = None;
            for _ in 0..30 {
                browser.pump();
                asked = asked.or(browser.take_page_requests().into_iter().find_map(|request| match request {
                    super::PageRequest::Navigate { url, .. } => Some(url),
                    _ => None,
                }));
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(asked.as_deref(), moves.then_some("https://example.test/result"), "{sandbox}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clicks_fire_pointer_events_and_follow_links() {
        let html = "<html><body style='margin:0'>\
            <p style='margin:0'><a id='a' href='/a'>inline</a></p>\
            <a id='b' href='/b' style='display:block;height:30px'>block</a>\
            <a id='logo' href='/logo' style='display:block;width:50px;height:30px'><img id='i' width='40' height='20' alt=''></a>\
            <div id='d' style='height:30px'>div</div>\
            <a id='p' href='/p' style='display:block;height:30px'>prevented</a>\
            <script>\
              ['mousedown', 'mouseup', 'click'].forEach(function (t) { document.addEventListener(t, function (e) { console.log('doc ' + t + ' ' + e.target.id); }); });\
              document.getElementById('d').addEventListener('click', function (e) { console.log('div click ' + e.target.id); });\
              document.getElementById('p').addEventListener('click', function (e) { e.preventDefault(); console.log('p prevented'); });\
              ['a', 'b', 'logo', 'i', 'd', 'p'].forEach(function (id) { console.log('node ' + id + ' ' + document.getElementById(id).__celeris_node()); });\
            </script></body></html>";
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let (list, _) = browser.load_html(html, "https://example.test/page").await.unwrap();
        let logs = |rx: &std::sync::mpsc::Receiver<(String, String)>| -> Vec<String> { rx.try_iter().map(|(_, m)| m).collect() };
        let mut ids = std::collections::HashMap::new();
        for line in logs(&rx) {
            if let Some(rest) = line.strip_prefix("node ") {
                let (name, node) = rest.split_once(' ').unwrap();
                ids.insert(name.to_string(), node.parse::<usize>().unwrap());
            }
        }
        let centre = |list: &crate::rendering::DisplayList, node: usize| {
            let h = list.hits().iter().find(|h| h.node == node).unwrap_or_else(|| panic!("no region for node {node}"));
            (h.x + h.width / 2.0, h.y + h.height / 2.0)
        };
        let _ = list;
        let list = browser.reflow().unwrap();

        let (x, y) = centre(&list, ids["a"]);
        let outcome = browser.click(x, y).await;
        assert_eq!(outcome.navigate.as_deref(), Some("https://example.test/a"), "inline link");
        assert!(matches!(without_favicon(browser.take_page_requests()).as_slice(), [super::PageRequest::Navigate { url, .. }] if url == "https://example.test/a"));
        let events = logs(&rx);
        assert_eq!(events, ["doc mousedown a", "doc mouseup a", "doc click a"]);

        let (x, y) = centre(&list, ids["b"]);
        assert_eq!(browser.click(x, y).await.navigate.as_deref(), Some("https://example.test/b"), "block link");
        browser.take_page_requests();

        // An image in a link: the click lands on the image and reaches the link.
        let (x, y) = centre(&list, ids["i"]);
        assert_eq!(browser.click(x, y).await.navigate.as_deref(), Some("https://example.test/logo"), "logo link");
        browser.take_page_requests();
        logs(&rx);

        let (x, y) = centre(&list, ids["d"]);
        let outcome = browser.click(x, y).await;
        assert_eq!(outcome.navigate, None);
        assert_eq!(logs(&rx), ["doc mousedown d", "doc mouseup d", "div click d", "doc click d"]);

        let (x, y) = centre(&list, ids["p"]);
        let outcome = browser.click(x, y).await;
        assert!(outcome.default_prevented);
        assert_eq!(outcome.navigate, None, "a prevented click does not follow the link");
        assert!(without_favicon(browser.take_page_requests()).is_empty());
        assert!(logs(&rx).contains(&"p prevented".to_string()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clicking_a_label_toggles_its_checkbox() {
        let html = "<html><body><label id='l' for='c'>check</label><input id='c' type='checkbox'>            <script>document.getElementById('c').addEventListener('change', function (e) { console.log('changed ' + this.checked); });            console.log('label ' + document.getElementById('l').__celeris_node());</script></body></html>";
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/page").await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        let label: usize = logs.iter().find_map(|l| l.strip_prefix("label ")?.parse().ok()).expect("label node");
        let list = browser.reflow().unwrap();
        let region = list.hits().iter().find(|h| h.node == label).copied().expect("label region");
        browser.click(region.x + 1.0, region.y + 1.0).await;
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(logs.contains(&"changed true".to_string()), "{logs:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_click_between_the_words_of_a_link_is_on_the_link() {
        let html = "<html><body style='margin:0'><p style='margin:0'>see <a id='a' href='/a'>main page</a> here</p>            <script>console.log('node ' + document.getElementById('a').__celeris_node());</script></body></html>";
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let (list, _) = browser.load_html(html, "https://example.test/page").await.unwrap();
        let _ = list;
        let node: usize = rx.try_iter().find_map(|(_, m)| m.strip_prefix("node ")?.parse().ok()).expect("link node");
        let list = browser.reflow().unwrap();
        // The gap between "main" and "page" lies inside the link.
        let link = list.items().iter().find_map(|i| match i {
            crate::rendering::DisplayItem::Link { x, y, width, height, .. } => Some((x + width / 2.0, y + height / 2.0)),
            _ => None,
        }).expect("link item");
        assert_eq!(list.node_at(link), Some(node));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_link_in_a_frame_navigates_the_frame_against_its_own_url() {
        let _ = crate::logger::init(log::LevelFilter::Debug);
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buffer = [0; 2048];
                let _ = stream.read(&mut buffer);
                let body = "<html><body style='margin:0'><a id='l' href='next' style='display:block;height:40px'>go</a><script>console.log('frame at ' + location.href);</script></body></html>";
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><body style='margin:0'><iframe src='/dir/inner' width='200' height='50'></iframe></body></html>";
        browser.load_html(html, &format!("{base}/page")).await.unwrap();
        for _ in 0..5 { browser.pump(); }
        let first: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(first.contains(&format!("frame at {base}/dir/inner")), "{first:?}");
        let list = browser.reflow().unwrap();
        let frame = list.hits().iter().find(|h| h.width == 200.0 && h.height == 50.0).copied().expect("frame region");
        let outcome = browser.click(frame.x + 5.0, frame.y + 5.0).await;
        assert_eq!(outcome.navigate, None, "the page itself does not navigate");
        let after: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(after.contains(&format!("frame at {base}/dir/next")), "{after:?}");
        assert!(without_favicon(browser.take_page_requests()).is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_pump_spends_a_tick_budget_and_the_rest_waits() {
        let html = "<html><body><script>var ran = 0; for (var i = 0; i < 30; i++) { setTimeout(function () { var t = Date.now(); while (Date.now() - t < 10) {} ran++; }, 6000); }</script></body></html>";
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/page").await.unwrap();
        // Due after the load's drain: the first pump runs only part of them.
        browser.evaluate_script("console.log('ran ' + ran);", "probe").unwrap();
        let first = rx.try_iter().last().map(|(_, m)| m).unwrap_or_default();
        let ran_first: usize = first.strip_prefix("ran ").and_then(|n| n.parse().ok()).unwrap_or(0);
        assert_eq!(ran_first, 0);
        let mut pumps = 0;
        for _ in 0..400 {
            browser.pump();
            pumps += 1;
            browser.evaluate_script("console.log('ran ' + ran);", "probe").unwrap();
            let done = rx.try_iter().last().map(|(_, m)| m).unwrap_or_default() == "ran 30";
            if done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(pumps > 1, "the tasks should not all fit in one pump: {pumps} pump(s)");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_runaway_task_is_cancelled_and_the_next_one_runs() {
        let html = "<html><body><script>setTimeout(function () { while (true) {} }, 5500); setTimeout(function () { console.log('next ran'); }, 6000);</script></body></html>";
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/page").await.unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut ran = false;
        while std::time::Instant::now() < end && !ran {
            browser.pump();
            ran = rx.try_iter().any(|(_, m)| m == "next ran");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(ran, "the runaway task was not cancelled, so the next task never ran");
    }

    #[tokio::test]
    async fn scripts_inserted_by_scripts_run_and_fire_load() {
        let base = serve_slow_scripts(std::time::Duration::ZERO);
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><head><script>
            var s = document.createElement('script');
            s.src = '/loader.js';
            s.onload = function () { console.log('loaded'); };
            document.head.appendChild(s);
            var detached = document.createElement('script');
            detached.src = '/never.js';
            var inline = document.createElement('script');
            inline.textContent = 'console.log(\"inline\")';
            document.head.appendChild(inline);
        </script></head><body><div id='x'></div></body></html>";
        browser.load_html(html, &format!("{base}/page")).await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, message)| message).collect();
        // Inserted inline scripts run after the parser's, not at insertion yet.
        assert_eq!(logs, ["loader", "loaded", "inline"]);
    }

    #[tokio::test]
    async fn custom_elements_upgrade_and_run_their_callbacks() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><body><x-old id='a' data-x='1'></x-old><script>
            class XOld extends HTMLElement {
              static get observedAttributes() { return ['data-x']; }
              constructor() { super(); console.log('ctor ' + this.id); }
              connectedCallback() { console.log('connected ' + this.id); }
              attributeChangedCallback(name, before, after) { console.log('attr ' + name + ' ' + before + ' ' + after); }
            }
            customElements.define('x-old', XOld);
            console.log(customElements.get('x-old') === XOld);
            var made = document.createElement('x-old');
            made.id = 'b';
            made.setAttribute('data-x', '2');
            document.body.appendChild(made);
        </script></body></html>";
        browser.load_html(html, "https://example.test/page").await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, message)| message).collect();
        assert_eq!(
            logs,
            ["ctor a", "attr data-x null 1", "connected a", "true", "ctor ", "attr data-x null 2", "connected b"]
        );
    }

    #[cfg(feature = "liora")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn images_a_script_sets_load_while_the_page_runs() {
        let gif = "data:image/gif;base64,R0lGODlhCgAFAIAAAP///wAAACH5BAEAAAAALAAAAAAKAAUAAAIEhI+pWAA7";
        let html = format!("<img id='j'><img id='bad' src='data:image/gif;base64,AAAA'><script>document.getElementById('bad').addEventListener('error', function () {{ console.log('error'); }}); var i = new Image(); i.onload = function () {{ console.log('load ' + i.naturalWidth + ' ' + i.complete); document.getElementById('j').src = i.src; }}; i.src = '{gif}';</script>");
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(&html, "https://example.test/images").await.unwrap();
        let mut shown = false;
        for _ in 0..100 {
            if browser.pump()
                && let Some(list) = browser.reflow()
            {
                shown |= list.items().iter().any(|i| matches!(i, crate::rendering::DisplayItem::Image { width, data: Some(_), .. } if *width == 10.0));
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let logs: Vec<String> = rx.try_iter().map(|(_, text)| text).collect();
        assert!(logs.contains(&"load 10 true".to_string()) && logs.contains(&"error".to_string()), "{logs:?}");
        assert!(shown, "the image the script set is drawn");
    }

    #[tokio::test]
    async fn images_load_after_the_page_with_their_sizes_and_bytes() {
        use std::io::{Read, Write};
        // A PNG header claiming 40 x 20 is all layout needs.
        let png: Vec<u8> = [&b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR"[..], &40u32.to_be_bytes(), &20u32.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let body = png.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buffer = [0; 2048];
                let _ = stream.read(&mut buffer);
                let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: false }).unwrap();
        let html = "<html><body><img src='/logo.png' alt='Logo'><img src='data:image/gif;base64,R0lGODlhCgAFAIAAAP///wAAACH5BAEAAAAALAAAAAAKAAUAAAIEhI+pWAA7'></body></html>";
        let (first, _) = browser.load_html(html, &format!("{base}/page")).await.unwrap();
        let sized = |list: &crate::rendering::DisplayList| -> Vec<(f32, f32, bool)> {
            list.items().iter().filter_map(|i| match i {
                crate::rendering::DisplayItem::Image { width, height, data, .. } => Some((*width, *height, data.is_some())),
                _ => None,
            }).collect()
        };
        assert!(sized(&first).is_empty(), "nothing to draw before images load");
        assert!(browser.load_images().await);
        let after = browser.reflow().unwrap();
        assert_eq!(sized(&after), [(40.0, 20.0, true), (10.0, 5.0, true)]);
        assert!(!browser.load_images().await, "loaded images are not fetched again");
    }

    #[cfg(feature = "liora")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn external_scripts_download_together_and_run_in_order() {
        let delay = std::time::Duration::from_millis(300);
        let base = serve_slow_scripts(delay);
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><head><script src='/1.js'></script><script src='/2.js'></script><script defer src='/3.js'></script></head><body><script src='/4.js'></script><p>x</p></body></html>";
        let started = std::time::Instant::now();
        browser.load_html(html, &format!("{base}/page")).await.unwrap();
        let took = started.elapsed();
        let order: Vec<String> = rx.try_iter().map(|(_, message)| message).collect();
        assert_eq!(order, ["1", "2", "4", "3"]);
        assert!(took < delay * 3, "four scripts took {took:?}, as if fetched one by one");
    }

    #[cfg(feature = "liora")]
    #[tokio::test]
    async fn the_load_of_an_element_does_not_reach_the_window() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<body><img id='i'></body>", "https://fixture.invalid/").await.unwrap();
        browser.evaluate_script("var seen = []; window.addEventListener('load', function () { seen.push('window'); }, true); document.addEventListener('load', function () { seen.push('document'); }, true); document.getElementById('i').dispatchEvent(new Event('load')); window.dispatchEvent(new Event('load')); console.log(seen.join());", "t.js").unwrap();
        assert_eq!(rx.try_iter().last().unwrap().1, "document,window");
        browser.evaluate_script("var count = 0; function many(e) { count++; } for (var i = 0; i < 40; i++) window.addEventListener('q', function () { count++; }); window.addEventListener('q', many); window.addEventListener('q', many); window.dispatchEvent(new Event('q')); window.removeEventListener('q', many); window.dispatchEvent(new Event('q')); window.addEventListener('q', many); window.dispatchEvent(new Event('q')); console.log(count);", "t.js").unwrap();
        assert_eq!(rx.try_iter().last().unwrap().1, "122");
    }

    #[tokio::test]
    async fn a_load_ends_though_each_wait_for_it_is_cut_short() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let mut loading = browser.begin_html("<body>plain</body>", "https://fixture.invalid/").await.unwrap();
        let done = async {
            loop {
                if tokio::time::timeout(std::time::Duration::from_millis(5), loading.ready()).await.is_ok() && browser.load_step(&mut loading).await.is_none() {
                    return;
                }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), done).await.expect("the load ends");
    }

    #[tokio::test]
    async fn a_refresh_meta_goes_to_its_address() {
        for (content, to) in [("0; URL='/next?a=1'", "https://fixture.invalid/next?a=1"), ("0;url=b.html", "https://fixture.invalid/b.html"), ("0", "https://fixture.invalid/")] {
            let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
            browser.load_html(&format!("<html><head><meta http-equiv=\"Refresh\" content=\"{content}\"></head><body>x</body></html>"), "https://fixture.invalid/").await.unwrap();
            std::thread::sleep(std::time::Duration::from_millis(10));
            browser.pump();
            let went = browser.take_page_requests().into_iter().find_map(|request| match request {
                super::PageRequest::Navigate { url, .. } => Some(url),
                _ => None,
            });
            assert_eq!(went.as_deref(), Some(to), "{content}");
        }
    }

    #[tokio::test]
    async fn a_percent_width_inside_a_margin_does_not_blow_up_the_content_width() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<body style='margin:0'><div style='display:flex;width:800px'><div style='display:flex'><div style='display:flex;margin-left:10px'><a style='display:flex;width:100%'><span style='display:block;width:97px;height:33px'></span></a></div></div><div id='s' style='flex:1 1 auto'>s</div></div></body>", "https://fixture.invalid/").await.unwrap();
        browser.evaluate_script("console.log(document.getElementById('s').getBoundingClientRect().left)", "t.js").unwrap();
        assert_eq!(rx.try_iter().last().unwrap().1, "107");
    }

    #[tokio::test]
    async fn links_work_after_the_page_scripts_were_stopped() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<body style='margin:0'><a href='next.html' style='display:block;height:50px'><b>go</b></a></body>", "https://fixture.invalid/a/").await.unwrap();
        browser.set_interrupt_flag(Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true))));
        browser.pointer_down_clicks(5.0, 5.0, 0, 1);
        assert_eq!(browser.pointer_up(5.0, 5.0).navigate.as_deref(), Some("https://fixture.invalid/a/next.html"));
        browser.pointer_down_clicks(5.0, 300.0, 0, 1);
        assert_eq!(browser.pointer_up(5.0, 5.0).navigate, None, "the press began elsewhere");
    }

    #[tokio::test]
    async fn pump_runs_scheduled_work_and_reports_whether_anything_ran() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        assert!(!browser.pump(), "no page, nothing to run");
        browser.load_html("<html><body><p id='p'>x</p></body></html>", "https://fixture.invalid/").await.unwrap();
        assert!(!browser.pump(), "nothing scheduled after load");
        browser.evaluate_script("setTimeout(function () { console.log('timer'); }, 0); new MessageChannel().port2.postMessage(1); var ch = new MessageChannel(); ch.port1.onmessage = function () { console.log('message'); }; ch.port2.postMessage(2);", "schedule.js").unwrap();
        assert!(browser.pump());
        let mut logs = Vec::new();
        while let Ok((_, message)) = rx.try_recv() { logs.push(message); }
        assert_eq!(logs, ["timer", "message"], "tasks run in the order they were queued");
        assert!(!browser.pump(), "the queue is empty again");
        browser.evaluate_script("setTimeout(function () { console.log('later'); }, 150);", "later.js").unwrap();
        assert!(!browser.pump(), "a timer is not run before its time");
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(browser.pump(), "the timer is due by the clock");
        assert_eq!(rx.try_recv().unwrap().1, "later");
        browser.evaluate_script("var ticks = 0; var clock = setInterval(function () { ticks++; }, 50);", "clock.js").unwrap();
        let mut ran = 0;
        for _ in 0..46 {
            if browser.pump() { ran += 1; }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(ran >= 3, "an interval repeats while due: {ran}");
        browser.evaluate_script("clearInterval(clock); ticks = 0;", "stop.js").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert!(!browser.pump(), "a cleared interval does not run again");
    }

    #[tokio::test]
    async fn webpack_jsonp_bootstrap_installs_pre_pushed_chunks() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(r#"<html><body><script>
            self.webpackChunkddg = self.webpackChunkddg || [];
            self.webpackChunkddg.push([[8096], {8096: function () {}}, null]);
        </script><script>
            (function () {
                var installed = {8792: 0};
                var cb = function (parentPush, data) {
                    var ids = data[0], mods = data[1];
                    for (var i = 0; i < ids.length; i++) installed[ids[i]] = 0;
                    if (parentPush) parentPush(data);
                    console.log('cb', ids.join(','));
                };
                var g = self.webpackChunkddg = self.webpackChunkddg || [];
                console.log('before', g.length, self === window);
                g.forEach(cb.bind(null, 0));
                g.push = cb.bind(null, g.push.bind(g));
                console.log('installed', installed[8096], g.length);
                g.push([[7777], {7777: function () {}}, null]);
                console.log('after', installed[7777], g.length);
            })();
        </script></body></html>"#, "https://fixture.invalid/").await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(logs, ["before 1 true", "cb 8096", "installed 0 1", "cb 7777", "after 0 2"], "{logs:?}");
    }

    #[tokio::test]
    async fn globals_are_shared_across_classic_deferred_async_and_module_scripts() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            loop {
                let Ok((mut stream, _)) = listener.accept() else { break };
                stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                let mut request = [0; 4096];
                let count = stream.read(&mut request).unwrap();
                let line = String::from_utf8_lossy(&request[..count]).to_string();
                let body = if line.starts_with("GET /defer.js") {
                    "console.log('deferred', self.q === window.q, self.q.length, self.webpackChunkddg.length);"
                } else {
                    "console.log('async', self.q === window.q, self.q.length);"
                };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let page = format!(r#"<html><body>
            <script>self.q = [1]; window.q2 = {{}}; console.log('classic', self === window, globalThis === window);</script>
            <script type="module">
                self.webpackChunkddg = self.webpackChunkddg || [];
                console.log('module', self.q === window.q, globalThis.q === self.q, self.q.length, window.q2 !== undefined);
                self.q.push(2);
                self.webpackChunkddg.push([[1], {{}}, null]);
            </script>
            <script defer src="/defer.js"></script>
            <script async src="/async.js"></script>
            <script>null.broken;</script>
            <script>console.log('late', self.q.length, typeof self.webpackChunkddg);</script>
        </body></html>"#);
        browser.load_html(&page, &format!("http://{address}/")).await.unwrap();
        drop(server);
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        // The throwing script is reported, and the scripts after it still run.
        assert_eq!(logs.iter().filter(|m| m.contains("uncaught exception")).count(), 1, "{logs:?}");
        let logs: Vec<String> = logs.into_iter().filter(|m| !m.contains("uncaught exception")).collect();
        assert_eq!(logs, [
            "classic true true",
            "late 1 undefined",
            "module true true 1 true",
            "deferred true 2 1",
            "async true 2",
        ], "{logs:?}");
    }

    #[tokio::test]
    async fn cached_array_length_survives_every_mutation_path() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(r#"<html><body><script>
            function cached(a) { var n = a.length; return n; }
            var a1 = [1]; cached(a1); a1.length = 3; console.log('length-assign', a1.length);
            var a2 = [1]; cached(a2); a2.push(2, 3); console.log('push', a2.length);
            var a3 = [1, 2, 3]; cached(a3); a3.pop(); console.log('pop', a3.length);
            var a4 = [1, 2, 3]; cached(a4); a4.splice(1, 0, 9, 9); console.log('splice-insert', a4.length);
            var a5 = [1]; cached(a5); a5.unshift(0, 0); console.log('unshift', a5.length);
            var a6 = [1, 2]; cached(a6); a6.shift(); console.log('shift', a6.length);
            var a7 = [1]; cached(a7); Array.prototype.push.call(a7, 5); console.log('call-push', a7.length);
            var a8 = [1, 2]; cached(a8); Array.prototype.pop.call(a8); console.log('call-pop', a8.length);
            var a9 = [1]; cached(a9); a9[4] = 'z'; console.log('sparse-index', a9.length);
            var b1 = []; cached(b1); b1.length = 0; b1[0] = 'q'; console.log('empty-then-index', b1.length);
            var b2 = [1, 2, 3]; cached(b2); b2.length = 1; console.log('truncate', b2.length, b2.join('|'));
        </script></body></html>"#, "https://fixture.invalid/").await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(logs, [
            "length-assign 3", "push 3", "pop 2", "splice-insert 5", "unshift 3", "shift 1",
            "call-push 2", "call-pop 1", "sparse-index 5", "empty-then-index 1", "truncate 1 1",
        ], "{logs:?}");
    }

    #[tokio::test]
    async fn array_index_assignment_at_length_grows_the_array() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(r#"<html><body><script>
            var a = ['x']; var n = a.length; a[1] = 'y'; console.log('p1', a.length);
            var b = ['x']; b[1] = 'y'; console.log('p2', b.length);
            var c = ['x']; var m = c.length; c[1] = 'y'; console.log('p3', c.length, c.join('|'));
        </script></body></html>"#, "https://fixture.invalid/").await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(logs, ["p1 2", "p2 2", "p3 2 x|y"], "{logs:?}");
    }

    #[tokio::test]
    async fn exact_webpack_deferred_queue_runs_the_entry() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let runtime = include_str!("script/webpack_queue_fixture.js");
        let page = format!(r#"<html><body><script>
            self.webpackChunkddg = self.webpackChunkddg || [];
            self.webpackChunkddg.push([[8096], {{8096: function () {{}}}}, null]);
        </script><script>
            {runtime}
            var g = self.webpackChunkddg = self.webpackChunkddg || [];
            g.forEach(installChunk.bind(null, 0));
            g.push = installChunk.bind(null, g.push.bind(g));
            var f1ran = false, f2ran = false;
            l.O(0, [8792], function () {{ f1ran = true; }}, 5);
            var c = l.O(void 0, [8096], function () {{ f2ran = true; }});
            console.log('before-flush', f1ran, f2ran);
            c = l.O(c);
            console.log('after-flush', f1ran, f2ran, e[8096]);
        </script></body></html>"#);
        browser.load_html(&page, "https://fixture.invalid/").await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(logs, ["before-flush false false", "after-flush true true 0"], "{logs:?}");
    }

    #[tokio::test]
    async fn resize_observer_validates_and_delivers_its_initial_entry() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><body><p id='p'>x</p></body></html>", "https://fixture.invalid/").await.unwrap();
        browser.evaluate_script(r#"
            try { new ResizeObserver(); } catch (e) { console.log('ctor', e.name); }
            var p = document.getElementById('p');
            try { new ResizeObserver(function () {}).observe({}); } catch (e) { console.log('observe', e.name); }
            var ro = new ResizeObserver(function (entries, obs) {
                var e = entries[0];
                console.log('entry', entries.length, e.target === p, typeof e.contentRect.width, e.borderBoxSize[0].inlineSize, obs === ro);
            });
            console.log('observe-returns', ro.observe(p));
        "#, "ro.js").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        browser.pump();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(logs, ["ctor TypeError", "observe TypeError", "observe-returns undefined", "entry 1 true number 1904 true"], "{logs:?}");
    }

    #[tokio::test]
    async fn scripts_measure_the_styled_page_while_it_loads() {
        let html = r##"<html><head><style>#a { width: 77px }</style></head><body><div id="a">a</div>
<script>console.log(document.getElementById('a').offsetWidth); var s = document.createElement('style'); s.textContent = '#a { width: 55px }'; document.head.appendChild(s);</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/page").await.unwrap();
        browser.evaluate_script("console.log(document.getElementById('a').offsetWidth)", "p").unwrap();
        assert_eq!(rx.try_iter().map(|(_, m)| m).collect::<Vec<_>>(), ["77", "55"]);
    }

    #[tokio::test]
    async fn a_base_element_sets_what_relative_urls_resolve_against() {
        let html = r##"<html><head><base href="/dir/"></head><body><a id="link" href="x"><b>bold</b> <i>it</i></a><p>text</p></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test:81/page").await.unwrap();
        browser.evaluate_script("var link = document.getElementById('link'); console.log(link.href, document.baseURI, location.href); console.log(link.offsetWidth, link.offsetWidth > link.children[0].offsetWidth + link.children[1].offsetWidth);", "p").unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(lines[0], "https://example.test:81/dir/x https://example.test:81/dir/ https://example.test:81/page");
        assert!(lines[1].ends_with("true"), "an inline element around others has their box: {lines:?}");
        assert_eq!(browser.page.as_ref().unwrap().base_url, "https://example.test:81/dir/");
    }

    #[tokio::test]
    async fn the_page_follows_scrolling_and_sizes() {
        let html = r##"<html><head><style>
body { margin: 0 }
#top { position: sticky; top: 0; height: 40px; z-index: 1 }
#pinned { position: fixed; bottom: 0; left: 0; width: 100px; height: 20px }
#list { height: 100px; overflow: auto } #far { height: 20px }
</style></head><body><div id="top">head</div><div style="height:1000px"></div>
<div id="list"><div id="in" style="height:500px"></div><div id="far">far</div></div>
<div id="wide" style="width:100px;padding:5px;border:1px solid red;height:30px">w</div>
<div style="height:2000px"></div><div id="pinned">p</div>
<script>
function id(name) { return document.getElementById(name); }
var seen = new IntersectionObserver(function (entries) { entries.forEach(function (e) { console.log('see ' + e.target.id + ' ' + e.isIntersecting + ' ' + e.boundingClientRect.top); }); });
seen.observe(id('list')); seen.observe(id('far'));
new ResizeObserver(function (entries) { console.log('size ' + entries[0].contentRect.width + ' ' + entries[0].borderBoxSize[0].inlineSize); }).observe(id('wide'));
window.addEventListener('scroll', function () { console.log('scroll ' + scrollY + ' ' + id('top').getBoundingClientRect().top + ' ' + id('pinned').getBoundingClientRect().top); });
id('list').addEventListener('scroll', function () { console.log('list ' + this.scrollTop + ' ' + this.scrollHeight + ' ' + this.clientHeight); });
window.addEventListener('resize', function () { console.log('resize ' + innerHeight + ' ' + document.documentElement.clientHeight); });
window.addEventListener('mousemove', function (e) { console.log('mouse ' + e.clientY + ' ' + e.pageY + ' ' + e.target.id); });
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.set_viewport_size(800, 600);
        browser.load_html(html, "https://example.test/page").await.unwrap();
        let mut after = |browser: &mut super::Browser| {
            browser.reflow();
            std::thread::sleep(std::time::Duration::from_millis(5));
            browser.pump();
            browser.pump();
            rx.try_iter().map(|(_, m)| m).collect::<Vec<_>>()
        };
        assert_eq!(after(&mut browser), ["size 100 112", "see list false 1040", "see far false 1540"]);
        assert_eq!(after(&mut browser), [""; 0], "nothing changed");

        browser.scroll_to(0.0, 600.0);
        assert_eq!(after(&mut browser), ["scroll 600 0 580", "see list true 440"], "sticky and fixed boxes keep their place");
        browser.pointer_move(10.0, 610.0);
        assert_eq!(after(&mut browser), ["mouse 10 610 top"]);

        browser.wheel(10.0, 1100.0, 0.0, 9999.0);
        assert_eq!(after(&mut browser), ["list 420 520 100", "see far true 520"]);

        browser.evaluate_script("id('wide').style.width = '60px';", "probe").unwrap();
        assert_eq!(after(&mut browser), ["size 60 72"]);
        browser.set_viewport_size(800, 700);
        assert_eq!(after(&mut browser), ["resize 700 700"]);
        browser.evaluate_script("id('wide').scrollIntoView(); console.log(id('wide').offsetTop, scrollY);", "probe").unwrap();
        assert_eq!(after(&mut browser)[0], "1140 1140");
    }

    #[tokio::test]
    async fn uncaught_reports_name_message_and_a_frame() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><body></body></html>", "https://fixture.invalid/").await.unwrap();
        browser.evaluate_script("setTimeout(function () { throw new TypeError('boom'); }, 0); setTimeout(function () { throw 'plain'; }, 0);", "throw.js").unwrap();
        browser.pump();
        browser.pump();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(logs.iter().any(|m| m.starts_with("Uncaught TypeError: boom [") && m.contains(":3:")), "{logs:?}");
        assert!(logs.iter().any(|m| m == "Uncaught string plain [no stack]"), "{logs:?}");
    }

    #[tokio::test]
    async fn page_websocket_echoes_through_pump() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") { stream.read_exact(&mut byte).unwrap(); head.push(byte[0]); }
            let text = String::from_utf8_lossy(&head).to_string();
            let key = text.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")).unwrap().trim().to_string();
            let accept = crate::networking::websocket::accept_key(&key);
            write!(stream, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").unwrap();
            let mut decoder = crate::networking::websocket::Decoder::default();
            let mut buf = [0u8; 1024];
            loop {
                let n = match stream.read(&mut buf) { Ok(0) | Err(_) => return, Ok(n) => n };
                decoder.push(&buf[..n]);
                while let Ok(Some(message)) = decoder.next_message() {
                    match message {
                        crate::networking::websocket::Message::Text(t) => { let mut f = vec![0x81, t.len() as u8]; f.extend(t.bytes()); stream.write_all(&f).unwrap(); }
                        crate::networking::websocket::Message::Close { code, .. } => {
                            let mut f = vec![0x88, 2]; f.extend_from_slice(&code.to_be_bytes()); stream.write_all(&f).unwrap(); return;
                        }
                        _ => {}
                    }
                }
            }
        });
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let page = concat!("<html><body><script>var ws = new WebSocket('ws://127.0.0.1:", "PORT", "/echo');",
            "ws.onopen = function () { console.log('open', ws.readyState, JSON.stringify(ws.protocol)); ws.send('hi'); };",
            "ws.onmessage = function (e) { console.log('msg', e.data); ws.close(1000, 'bye'); };",
            "ws.onclose = function (e) { console.log('close', e.code, e.wasClean, ws.readyState); };",
            "</script></body></html>").replace("PORT", &port.to_string());
        browser.load_html(&page, "https://fixture.invalid/").await.unwrap();
        let mut logs: Vec<String> = Vec::new();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while logs.len() < 3 && std::time::Instant::now() < end {
            browser.pump();
            logs.extend(rx.try_iter().map(|(_, m)| m));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        server.join().unwrap();
        assert_eq!(logs, ["open 1 \"\"", "msg hi", "close 1000 true 3"], "{logs:?}");
    }

    #[tokio::test]
    async fn module_scripts_run_before_domcontentloaded_listeners() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(r#"<html><body>
            <script>console.log('classic-start', typeof window.modRan);</script>
            <script type="module">window.modRan = true; console.log('module');</script>
            <script>
                document.addEventListener('DOMContentLoaded', function () { console.log('dcl', window.modRan); });
                window.addEventListener('load', function () { console.log('load'); });
            </script>
        </body></html>"#, "https://fixture.invalid/").await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(logs, ["classic-start undefined", "module", "dcl true", "load"], "{logs:?}");
    }

    #[tokio::test]
    async fn a_page_loading_in_steps_shows_and_takes_input_before_its_scripts() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let mut loading = browser.begin_html(r#"<html><body style="margin:0"><input id="q" style="width:200px;height:30px">
            <script>document.addEventListener('DOMContentLoaded', function () { console.log('dcl', document.readyState); });
                window.addEventListener('load', function () { console.log('load', typeof late, document.getElementById('q').value); });
                var script = document.createElement('script');
                script.src = 'data:text/javascript,var late = 1; console.log("late")';
                document.head.appendChild(script); console.log('first');</script>
            <script type="module">console.log('module');</script></body></html>"#, "https://fixture.invalid/").await.unwrap();
        assert!(browser.reflow().is_some());
        browser.pointer_down(20.0, 10.0);
        browser.pointer_up_button(20.0, 10.0, 0);
        browser.key_down("a", "KeyA", Default::default());
        assert!(rx.try_iter().next().is_none(), "no script ran yet");
        for _ in 0..200 {
            loading.ready().await;
            if browser.load_step(&mut loading).await.is_none() {
                break;
            }
            browser.pump();
        }
        let mut logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        // The inserted script is async: it runs whenever it comes, before `load`.
        let late = logs.iter().position(|m| m == "late").expect("the inserted script ran");
        logs.remove(late);
        assert!(late < logs.len(), "{logs:?}");
        assert_eq!(logs, ["first", "module", "dcl interactive", "load number a"], "{logs:?}");
    }

    #[tokio::test]
    async fn import_maps_name_modules() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(r#"<html><body>
            <script type="importmap">{"imports": {"six": "data:text/javascript,export const n = 6"}}</script>
            <script type="module">import { n } from 'six'; console.log('parsed', n);</script>
            <script>
                var script = document.createElement('script');
                script.type = 'module';
                script.textContent = "import { n } from 'six'; console.log('inserted', n);";
                document.body.appendChild(script);
            </script>
        </body></html>"#, "https://fixture.invalid/").await.unwrap();
        for _ in 0..50 {
            browser.pump();
        }
        let mut logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        logs.sort();
        assert_eq!(logs, ["inserted 6", "parsed 6"], "{logs:?}");
    }

    #[tokio::test]
    async fn host_accessors_are_reflected_on_prototypes() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><body><p id='p'>x</p></body></html>", "https://fixture.invalid/").await.unwrap();
        browser.evaluate_script("var d = Object.getOwnPropertyDescriptor(Node.prototype, 'firstChild'); console.log('desc', typeof d, d && typeof d.get, 'firstChild' in Node.prototype, Object.getOwnPropertyNames(Node.prototype).indexOf('firstChild') >= 0);", "reflect.js").unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(logs, ["desc object function true true"], "{logs:?}");
    }

    #[tokio::test]
    async fn module_script_errors_are_reported() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(r#"<html><body><script type="module">
            console.log('before');
            throw new Error('module boom');
        </script></body></html>"#, "https://fixture.invalid/").await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(logs.iter().any(|m| m.contains("module boom")), "{logs:?}");
    }

    #[tokio::test]
    async fn live_script_mutations_reach_initial_and_subsequent_frames() {
        use crate::rendering::DisplayItem;
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        assert!(browser.evaluate_script("console.log('no page');", "test").is_err());
        let (initial, text) = browser.load_html(r#"
            <html><head><style>.active{color:red;font-size:32px} .later{color:blue;font-size:24px}</style></head>
            <body><p id="target">Original</p><script>
                var target = document.getElementById('target');
                target.setAttribute('class', 'active');
                target.insertAdjacentText('beforeend', 'added');
                console.log('once');
            </script></body></html>
        "#, "https://fixture.invalid/").await.unwrap();
        assert!(text.contains("added"));
        assert_eq!(rx.try_recv().unwrap().1, "once");
        assert!(initial.items().iter().any(|item| matches!(item,
            DisplayItem::Text { content, color, style, .. } if content == "added" && color.rgba() == (255,0,0,255) && style.size == 32.0)));
        browser.evaluate_script("target.setAttribute('class', 'later'); target.insertAdjacentText('afterbegin', 'updated');", "later.js").unwrap();
        let updated = browser.reflow().unwrap();
        assert!(updated.items().iter().any(|item| matches!(item,
            DisplayItem::Text { content, color, style, .. } if content == "updated" && color.rgba() == (0,0,255,255) && style.size == 24.0)));
        // Errors do not roll back successful preceding DOM changes.
        assert!(browser.evaluate_script("target.setAttribute('style', 'color:green'); missingCall();", "partial.js").is_err());
        let partial = browser.reflow().unwrap();
        assert!(partial.items().iter().any(|item| matches!(item,
            DisplayItem::Text { content, color, .. } if content == "updated" && color.rgba() == (0,128,0,255))));
        browser.set_viewport_size(200, 600);
        assert!(browser.reflow().unwrap().items().iter().any(|item| matches!(item,
            DisplayItem::Text { content, .. } if content == "updated")));
        assert!(rx.try_recv().is_err(), "reflow must not replay scripts");
    }

    #[tokio::test]
    async fn supplied_html_uses_the_document_pipeline_without_a_main_request() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: cfg!(feature = "liora"),
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let (frame, text) = browser.load_html("<html><head><title>Fixture</title><style>p{color:red}</style></head><body><script>console.log('fixture');</script><p>Visible</p></body></html>", "https://fixture.invalid/page").await.unwrap();
        assert_eq!(browser.title(), Some("Fixture"));
        assert!(text.contains("Visible"));
        assert!(frame.items().iter().any(|item| matches!(item, crate::rendering::DisplayItem::Text {content, color, ..} if content == "Visible" && color.rgba() == (255,0,0,255))));
        #[cfg(feature = "liora")]
        assert_eq!(rx.try_recv().unwrap().1, "fixture");
        #[cfg(not(feature = "liora"))]
        drop(rx);
        assert!(browser.reflow().is_some());
    }

    #[tokio::test]
    async fn form_controls_take_input_and_submit_as_a_get_query() {
        use crate::rendering::{ControlKind, DisplayItem};
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: cfg!(feature = "liora"),
        }).unwrap();
        let html = "<html><body><form action='/search'><input name='q'><input type='checkbox' name='safe' value='1'>\
            <select name='lang'><option value='en'>English</option><option value='ko' selected>한국어</option></select>\
            <input type='submit' name='go' value='Find'></form></body></html>";
        let (frame, _) = browser.load_html(html, "https://fixture.invalid/page").await.unwrap();
        let control = |kind: ControlKind| frame.items().iter().find_map(|item| match item {
            DisplayItem::Control { node, kind: k, .. } if *k == kind => Some(*node),
            _ => None,
        }).expect("control");
        let (field, checkbox, submit) = (control(ControlKind::Text), control(ControlKind::Checkbox), control(ControlKind::Submit));
        assert!(browser.set_control_value(field, "rust 브라우저"));
        assert!(browser.activate(checkbox));
        let frame = browser.reflow().unwrap();
        assert!(frame.items().iter().any(|item| matches!(item, DisplayItem::Control { value, .. } if value == "rust 브라우저")));
        assert!(browser.activate(submit));
        let requests = without_favicon(browser.take_page_requests());
        assert!(matches!(requests.as_slice(), [super::PageRequest::Navigate { url, replace: false }]
            if url == "https://fixture.invalid/search?q=rust+%EB%B8%8C%EB%9D%BC%EC%9A%B0%EC%A0%80&safe=1&lang=ko&go=Find"), "{requests:?}");
    }

    #[cfg(feature = "liora")]
    #[tokio::test]
    async fn a_typed_value_outlives_what_the_page_writes_in_the_attribute() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = "<html><body><form><input id='f' value='first'></form><script>window.f = document.getElementById('f');\
            function say() { console.log(f.value + '|' + f.defaultValue + '|' + f.getAttribute('value')); }\
            f.defaultValue = 'second'; say(); f.addEventListener('input', function () { say(); f.defaultValue = ''; say(); f.form.reset(); say(); });</script></body></html>";
        let (frame, _) = browser.load_html(html, "https://fixture.invalid/page").await.unwrap();
        let field = frame.items().iter().find_map(|item| match item {
            crate::rendering::DisplayItem::Control { node, .. } => Some(*node),
            _ => None,
        }).expect("field");
        browser.set_control_value(field, "typed");
        let said: Vec<String> = rx.try_iter().map(|(_, text)| text).collect();
        assert_eq!(said, ["second|second|second", "typed|second|second", "typed||", "||"]);
    }

    #[tokio::test]
    async fn label_click_activates_its_control() {
        use crate::rendering::{ControlKind, DisplayItem};
        fn tags(node: &dom::Node, tag: &str, out: &mut Vec<usize>) {
            if node.is_element(tag) {
                out.push(node.id());
            }
            for child in node.children() {
                tags(child, tag, out);
            }
        }
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: cfg!(feature = "liora"),
        }).unwrap();
        let html = "<html><body><label for='a'>First</label><input type='checkbox' id='a'>            <label><input type='checkbox' id='b'>Second</label></body></html>";
        let (frame, _) = browser.load_html(html, "https://fixture.invalid/labels").await.unwrap();
        let checkboxes: Vec<usize> = frame.items().iter().filter_map(|item| match item {
            DisplayItem::Control { node, kind: ControlKind::Checkbox, .. } => Some(*node),
            _ => None,
        }).collect();
        assert_eq!(checkboxes.len(), 2);
        let mut labels = Vec::new();
        let checked = |browser: &super::Browser, node: usize| {
            let page = browser.page.as_ref().unwrap();
            let root = page.root.borrow();
            find_node(&root, node).unwrap().get_attribute("checked").is_some()
        };
        {
            let page = browser.page.as_ref().unwrap();
            tags(&page.root.borrow(), "label", &mut labels);
        }
        assert_eq!(labels.len(), 2);
        assert!(browser.activate(labels[0]));
        assert!(checked(&browser, checkboxes[0]) && !checked(&browser, checkboxes[1]));
        assert!(browser.activate(labels[1]));
        assert!(checked(&browser, checkboxes[1]));
    }

    #[cfg(feature = "liora")]
    #[tokio::test]
    async fn a_ten_megabyte_network_body_reaches_the_page_as_bytes() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request);
            let body = vec![b'a'; 10 * 1024 * 1024];
            write!(stream, "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(&body).unwrap();
        });
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let page = format!(
            "<html><body><script>fetch('http://{address}/big').then(function (r) {{ return r.arrayBuffer(); }}).then(function (b) {{ var v = new Uint8Array(b); console.log('bytes ' + b.byteLength + ' ' + v[0] + ' ' + v[v.length - 1]); }}, function (e) {{ console.log('fetch failed ' + e); }});</script></body></html>"
        );
        browser.load_html(&page, &format!("http://{address}/")).await.unwrap();
        let mut line = String::new();
        for _ in 0..2000 {
            browser.pump();
            if let Ok((level, message)) = rx.try_recv() {
                if level == "log" && (message.starts_with("bytes") || message.starts_with("fetch failed")) {
                    line = message;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        server.join().unwrap();
        assert_eq!(line, "bytes 10485760 97 97");
    }

    #[tokio::test]
    async fn layout_metrics_read_the_last_layout_and_hit_test_elements() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><body style='margin:0'><div id='box' style='width:120px;height:40px'>x</div></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "var b = document.getElementById('box'); var r = b.getBoundingClientRect(); \
             console.log('metrics ' + b.offsetWidth + ' ' + b.offsetHeight + ' ' + b.clientWidth + ' ' + r.width + ' ' + r.height); \
             console.log('hit ' + document.elementFromPoint(r.left + 5, r.top + 5).id); \
             console.log('miss ' + document.elementFromPoint(-5, -5));",
            "metrics.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"metrics 120 40 120 120 40".to_string()), "{lines:?}");
        assert!(lines.contains(&"hit box".to_string()), "{lines:?}");
        assert!(lines.contains(&"miss null".to_string()), "{lines:?}");
    }

    #[tokio::test]
    async fn adopted_sheets_apply_inserted_rules_to_the_page() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><head><style>p { color: blue }</style></head><body><p id='p'>x</p></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "console.log('before ' + getComputedStyle(document.getElementById('p')).color + ' ' + document.styleSheets.length);\
             var sheet = new CSSStyleSheet(); sheet.insertRule('#p { color: green }', 0); document.adoptedStyleSheets = [sheet];\
             console.log('after ' + getComputedStyle(document.getElementById('p')).color + ' ' + sheet.cssRules.length + ' ' + sheet.cssRules[0].cssText);",
            "cssom.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"before rgb(0, 0, 255) 1".to_string()), "{lines:?}");
        assert!(lines.contains(&"after rgb(0, 128, 0) 1 #p { color: green }".to_string()), "{lines:?}");
    }

    #[tokio::test]
    async fn detached_writes_lay_out_once_inserted() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><body><div id='host'></div></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "var d = document.createElement('div'); d.setAttribute('style', 'width: 50px; height: 20px');\
             d.setAttribute('style', 'width: 50px; height: 20px');\
             var host = document.getElementById('host');\
             host.appendChild(d);\
             console.log(d.getBoundingClientRect().width);",
            "detached.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"50".to_string()), "{lines:?}");
    }

    #[tokio::test]
    async fn declared_styles_follow_class_changes_without_a_layout() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><head></head><body><p id='p'>x</p></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "var st = document.createElement('style'); st.textContent = '.hot { color: rgb(4, 5, 6); }'; document.body.appendChild(st);\
             var p = document.getElementById('p');\
             var before = getComputedStyle(p).color; p.className = 'hot';\
             var after = getComputedStyle(p).color; p.className = '';\
             console.log(before + ' ' + after + ' ' + getComputedStyle(p).color + ' ' + (p.getBoundingClientRect().width >= 0));",
            "restyle.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"rgb(0, 0, 0) rgb(4, 5, 6) rgb(0, 0, 0) true".to_string()), "{lines:?}");
    }

    #[tokio::test]
    async fn style_element_rules_edit_through_the_cssom_and_the_page_follows() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><head><style id='s'>p { color: blue }</style></head><body><p id='p'>x</p></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "var sheet = document.styleSheets[0]; var rule = sheet.cssRules[0];\
             console.log('rules ' + sheet.cssRules.length + ' ' + rule.selectorText + ' ' + rule.style.getPropertyValue('color'));\
             rule.style.setProperty('color', 'red');\
             console.log('after ' + getComputedStyle(document.getElementById('p')).color + ' ' + document.getElementById('s').textContent);\
             sheet.deleteRule(0);\
             console.log('deleted ' + sheet.cssRules.length + ' ' + getComputedStyle(document.getElementById('p')).color);",
            "cssom-model.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"rules 1 p blue".to_string()), "{lines:?}");
        assert!(lines.contains(&"after rgb(255, 0, 0) p { color: blue }".to_string()), "{lines:?}");
        assert!(lines.contains(&"deleted 0 rgb(0, 0, 0)".to_string()), "{lines:?}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn names_of_any_letters_are_escaped_and_found() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><body><p>x</p></body></html>", "https://example.test/").await.unwrap();
        browser.evaluate_script(
            "var p = document.querySelector('p'); console.log(['2xl', '-2', '-', 'a:b', '\\u66a01', 'a b', '', '\\x01'].map(function (name) { return CSS.escape(name); }).join('|'));\
             console.log(['2xl', '-2', 'a:b', '\\u66a01', ':r1:'].map(function (name) { p.id = name; return document.querySelector('#' + CSS.escape(name)) === p; }).join());\
             var sheet = new CSSStyleSheet(); sheet.insertRule('.\\u66a01.x { color: red }'); document.adoptedStyleSheets = [sheet]; p.className = '\\u66a01 x'; console.log(getComputedStyle(p).color);",
            "escape.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(lines, [r"\32 xl|-\32 |\-|a\:b|暠1|a\ b||\1 ", "true,true,true,true,true", "rgb(255, 0, 0)"]);
    }

    #[tokio::test]
    async fn rules_inserted_into_a_style_element_apply_in_place() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><body><p id='p'>x</p></body></html>", "https://example.test/").await.unwrap();
        browser.evaluate_script(
            "var color = function () { return getComputedStyle(document.getElementById('p')).color; };\
             var style = document.createElement('style'); document.head.appendChild(style);\
             var sheet = document.styleSheets[0]; console.log('same ' + (style.sheet === sheet) + ' ' + (document.styleSheets === document.styleSheets));\
             sheet.insertRule('@keyframes k { from { opacity: 0 } }', 0);\
             sheet.insertRule('#p { color: red }', 1); console.log('one ' + color());\
             sheet.insertRule('#p { color: lime }', 1); console.log('two ' + color());\
             sheet.cssRules[1].style.color === undefined; sheet.cssRules[2].selectorText = '#q'; console.log('three ' + color());\
             sheet.deleteRule(1); console.log('four ' + color() + ' ' + sheet.cssRules.length + ' ' + JSON.stringify(style.textContent));",
            "insert-rule.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(lines, ["same true true", "one rgb(255, 0, 0)", "two rgb(255, 0, 0)", "three rgb(0, 255, 0)", "four rgb(0, 0, 0) 2 \"\""]);
    }

    #[tokio::test]
    async fn inserted_module_scripts_run_their_graph_and_fire_load() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><body></body></html>", "https://example.test/").await.unwrap();
        browser.evaluate_script(
            r#"function add(id, src, text) {
                var s = document.createElement('script'); s.type = 'module'; s.id = id;
                if (src) s.src = src; else s.textContent = text;
                s.onload = function () { console.log('load ' + s.id); };
                s.onerror = function () { console.log('error ' + s.id); };
                document.body.appendChild(s);
            }
            add('one', 'data:application/javascript,import { n } from "data:application/javascript,export const n = 6"; console.log("ran " + (n + 1)); if (n > 9) import("data:application/javascript,console.log(1)");');
            add('two', '', 'import { n } from "data:application/javascript,export const n = 7"; console.log("inline " + n);');
            add('bad', 'data:application/javascript,var = 1');"#,
            "modules.js",
        ).unwrap();
        let mut seen: Vec<String> = Vec::new();
        for _ in 0..200 {
            browser.pump();
            seen.extend(rx.try_iter().map(|(_, m)| m));
            if seen.iter().filter(|m| m.starts_with("load ") || m.starts_with("error ")).count() == 3 { break; }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        for line in ["ran 7", "load one", "inline 7", "load two", "error bad"] {
            assert!(seen.iter().any(|m| m == line), "{line}: {seen:?}");
        }
        assert!(!seen.iter().any(|m| m == "1"), "{seen:?}");
    }

    #[tokio::test]
    async fn dataset_and_layer_rules_have_their_interfaces() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><head><style>@layer base { p { color: red } }</style></head><body data-a='1'></body></html>", "https://example.test/").await.unwrap();
        browser.evaluate_script(
            "var d = document.body.dataset; console.log([d instanceof DOMStringMap, d.a, d.b === undefined, Object.keys(d).join()].join(' '));\
             var r = document.styleSheets[0].cssRules[0];\
             console.log([r instanceof CSSLayerBlockRule, r.name, r.type, r.cssRules.length, MediaSource.isTypeSupported('video/mp4')].join(' '));",
            "interfaces.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(lines, ["true 1 true a", "true base 0 1 false"]);
    }

    #[tokio::test]
    async fn node_interfaces_construct() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><body></body></html>", "https://example.test/").await.unwrap();
        browser.evaluate_script(
            "var f = new DocumentFragment(); f.replaceChildren(new Text('a'), new Comment('b'));\
             console.log([f instanceof DocumentFragment, f.childNodes.length, f.firstChild instanceof Text, f.constructor === DocumentFragment, document.createTextNode('q') instanceof Text].join(' '));\
             console.log(['isIntersecting' in IntersectionObserverEntry.prototype, 'intersectionRatio' in IntersectionObserverEntry.prototype, document.createElement('style').sheet].join(' '));",
            "construct.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(lines, ["true 2 true true true", "true true "]);
    }

    #[tokio::test]
    async fn style_elements_added_and_removed_at_runtime_change_the_page() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><body><p id='p'>x</p></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "var style = document.createElement('style'); style.textContent = '#p { color: red }'; document.body.appendChild(style);\
             console.log('added ' + getComputedStyle(document.getElementById('p')).color);\
             style.parentNode.removeChild(style);\
             console.log('removed ' + getComputedStyle(document.getElementById('p')).color);",
            "runtime-style.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"added rgb(255, 0, 0)".to_string()), "{lines:?}");
        assert!(lines.contains(&"removed rgb(0, 0, 0)".to_string()), "{lines:?}");
    }

    #[tokio::test]
    async fn deleting_an_adopted_rule_restores_the_page_style() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><head><style>p { color: blue }</style></head><body><p id='p'>x</p></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "var sheet = new CSSStyleSheet(); sheet.replaceSync('#p { color: green }'); document.adoptedStyleSheets = [sheet];\
             console.log('one ' + getComputedStyle(document.getElementById('p')).color);\
             sheet.insertRule('#p { color: red }', 1); console.log('two ' + getComputedStyle(document.getElementById('p')).color);\
             sheet.deleteRule(1); sheet.deleteRule(0); console.log('three ' + getComputedStyle(document.getElementById('p')).color + ' ' + sheet.cssRules.length);",
            "rebuild.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"one rgb(0, 128, 0)".to_string()), "{lines:?}");
        assert!(lines.contains(&"two rgb(255, 0, 0)".to_string()), "{lines:?}");
        assert!(lines.contains(&"three rgb(0, 0, 255) 0".to_string()), "{lines:?}");
    }

    #[tokio::test]
    async fn computed_style_resolves_colors_lengths_and_inheritance() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><head><style>#a { color: red; font-size: 2em; width: 3em }</style></head><body><div id='a'><span id='b'>x</span></div></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "var a = getComputedStyle(document.getElementById('a')); var b = getComputedStyle(document.getElementById('b'));\
             console.log('resolved ' + a.color + ' ' + a.fontSize + ' ' + a.width + ' ' + b.color + ' ' + b.fontSize);",
            "resolved.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"resolved rgb(255, 0, 0) 32px 96px rgb(255, 0, 0) 32px".to_string()), "{lines:?}");
    }

    #[tokio::test]
    async fn computed_style_gives_what_the_layout_uses() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<!DOCTYPE html><html><head><style>html{font-size:62.5%;--gap:4px} body{margin:0} #f{display:flex;width:300px;padding:1rem;gap:var(--gap)}\
             #a{flex:1;margin:2px 4px;border:1px solid red;border-radius:50%;transform:translateX(10px) scale(2);transition:opacity .3s ease 20ms, color 1s;white-space:nowrap;overflow-x:hidden}\
             #a.wide{line-height:1.5;font-size:2rem;background:blue;color:var(--none, green)}</style></head>\
             <body><div id='f'><span id='a' class='wide'><b id='b'>x</b></span></div><p id='n' style='display:none;width:50%'>n</p></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "var s = function (id, names) { var c = getComputedStyle(document.getElementById(id)); console.log(id + ' ' + names.split(' ').map(function (n) { return c[n]; }).join('|')); };\
             s('f', 'display width padding paddingLeft gap flexGrow');\
             s('a', 'display margin marginTop borderTopWidth borderLeftColor borderRadius transform transitionDuration transitionDelay lineHeight backgroundColor color overflowX overflowY');\
             s('b', 'fontSize whiteSpace fontWeight width backgroundColor'); s('n', 'display width position zIndex');\
             console.log('var ' + getComputedStyle(document.getElementById('b')).getPropertyValue('--gap') + ' ' + (getComputedStyle(document.createElement('i')).display === ''));",
            "used.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(lines, [
            "f flex|300px|10px|10px|4px|0",
            "a block|2px 4px|2px|1px|rgb(255, 0, 0)|50%|matrix(2, 0, 0, 2, 10, 0)|0.3s, 1s|0.02s, 0s|30px|rgb(0, 0, 255)|rgb(0, 128, 0)|hidden|auto",
            "b 20px|nowrap|700|auto|rgba(0, 0, 0, 0)",
            "n none|50%|static|auto",
            "var 4px true",
        ]);
    }

    #[tokio::test]
    async fn links_of_the_markup_tell_when_they_loaded_and_media_limits_sheets() {
        let sheet = |id: &str| format!("data:text/css,%23{id}%20%7B%20color%3A%20red%20%7D");
        let html = format!(
            "<html><head><style media=print>#p {{ color: blue }}</style><link rel=stylesheet media=print href='{}' onload=\"this.media='all'\"><link rel=preload as=style href='{}' onload=\"this.rel='stylesheet'\"><link id=k rel=preload as=style href='{}'><link id=n rel=stylesheet media=print href='{}'><script>var k = document.getElementById('k'); k.addEventListener('load', function () {{ k.rel = 'stylesheet'; }}, {{ once: true }});</script></head><body><p id=a>a</p><p id=b>b</p><p id=c>c</p><p id=d>d</p><p id=p>p</p></body></html>",
            sheet("a"), sheet("b"), sheet("c"), sheet("d"),
        );
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(&html, "https://example.test/").await.unwrap();
        let mut last = String::new();
        for _ in 0..200 {
            browser.pump();
            browser.evaluate_script("console.log('abcdp'.split('').map(function (i) { return getComputedStyle(document.getElementById(i)).color === 'rgb(255, 0, 0)' ? i : '-'; }).join(''), getComputedStyle(document.getElementById('p')).color);", "t.js").unwrap();
            last = rx.try_iter().last().map(|line| line.1).unwrap_or_default();
            if last.starts_with("abc") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(last, "abc-- rgb(0, 0, 0)");
    }

    #[tokio::test]
    async fn stylesheet_links_inserted_after_load_apply_to_the_page() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><body></body></html>", "https://example.test/").await.unwrap();
        browser.evaluate_script(
            "setTimeout(function () { var p = document.createElement('p'); p.id = 'lk'; document.body.appendChild(p); var link = document.createElement('link'); link.rel = 'stylesheet'; link.href = 'data:text/css,%23lk%20%7B%20color%3A%20red%20%7D'; link.onload = function () { console.log('link load ' + getComputedStyle(document.getElementById('lk')).color); }; document.body.appendChild(link); }, 30);",
            "link.js",
        ).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(4);
        let mut seen: Vec<String> = Vec::new();
        while std::time::Instant::now() < end && !seen.iter().any(|m| m.starts_with("link load")) {
            browser.pump();
            for (_, m) in rx.try_iter() {
                seen.push(m);
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(seen.contains(&"link load rgb(255, 0, 0)".to_string()), "{seen:?}");
    }

    #[tokio::test]
    async fn links_and_scripts_load_however_they_are_inserted() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><head></head><body><p id='a'>a</p><p id='b'>b</p><p id='c'>c</p><p id='d'>d</p><p id='e'>e</p><div id='box'></div></body></html>", "https://example.test/").await.unwrap();
        browser.evaluate_script(
            r#"function sheet(id) { return '<link rel="stylesheet" href="data:text/css,%23' + id + '%20%7B%20color%3A%20red%20%7D">'; }
            setTimeout(function () {
                var other = new DOMParser().parseFromString(sheet('a') + '<script>console.log("parsed ran")<\/script>', 'text/html');
                document.head.append(...Array.from(other.head.children, function (node) { return document.importNode(node, true); }).filter(function (node) { return node.tagName === 'LINK'; }));
                document.getElementById('box').innerHTML = '<section>' + sheet('b') + '<script>console.log("markup ran")<\/script></section>';
                var holder = document.createElement('div'), inner = document.createElement('script');
                inner.textContent = 'console.log("nested ran")';
                holder.innerHTML = sheet('c');
                holder.appendChild(inner);
                console.log('not in the page yet');
                document.body.appendChild(holder);
                document.head.appendChild(holder);
                var late = document.createElement('link');
                late.rel = 'stylesheet';
                document.head.appendChild(late);
                late.href = 'data:text/css,%23d%20%7B%20color%3A%20red%20%7D';
                var template = document.createElement('template');
                template.innerHTML = sheet('e');
                document.body.appendChild(template);
            }, 10);"#,
            "inserted.js",
        ).unwrap();
        for _ in 0..120 {
            browser.pump();
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        browser.evaluate_script("console.log(['a', 'b', 'c', 'd', 'e'].map(function (id) { return getComputedStyle(document.getElementById(id)).color === 'rgb(255, 0, 0)'; }).join())", "colours.js").unwrap();
        let seen: Vec<String> = rx.try_iter().map(|(_, message)| message).collect();
        assert_eq!(seen, ["not in the page yet", "nested ran", "true,true,true,true,false"]);
    }

    /// Clicks the center of the first box of the element `id`, as a user would.
    async fn click_element(browser: &mut super::Browser, id: &str) -> super::ClickOutcome {
        let list = browser.reflow().unwrap();
        let node = {
            let page = browser.page.as_ref().unwrap();
            let root = page.root.borrow();
            super::element_with_id(&root, id).map(|n| n.id()).unwrap_or_else(|| panic!("no element {id}"))
        };
        let region = list.hits().iter().find(|h| h.node == node).copied().unwrap_or_else(|| panic!("no box for {id}"));
        browser.click(region.x + region.width / 2.0, region.y + region.height / 2.0).await
    }

    #[tokio::test]
    async fn pointer_clicks_run_the_event_sequence_and_control_defaults() {
        let html = r##"<html><body>
<div id="d1" role="button" tabindex="0" style="width:120px;height:30px">Div</div>
<input type="checkbox" id="c1" style="width:20px;height:20px">
<input type="radio" id="r1" name="g" style="width:20px;height:20px">
<form id="f1" action="/search"><input id="q" name="q" value="x" style="width:100px;height:20px"><input type="submit" id="s1" value="Send" style="width:60px;height:20px"></form>
<button id="dis" disabled style="width:60px;height:20px">No</button>
<div id="pd" style="width:120px;height:30px">Prevent</div>
<script>
var d1 = document.getElementById('d1');
['pointerdown', 'mousedown', 'focus', 'pointerup', 'mouseup', 'click'].forEach(function (t) {
  d1.addEventListener(t, function (e) { console.log(t + ' ' + e.target.id + ' b' + e.button + ' bs' + e.buttons + ' d' + e.detail + ' x' + typeof e.clientX); });
});
document.getElementById('c1').addEventListener('change', function (e) { console.log('c1 change ' + e.target.checked); });
document.getElementById('r1').addEventListener('change', function (e) { console.log('r1 change ' + e.target.checked); });
document.getElementById('f1').addEventListener('submit', function () { console.log('f1 submit'); });
document.getElementById('dis').addEventListener('click', function () { console.log('dis clicked'); });
document.getElementById('pd').addEventListener('mousedown', function (e) { e.preventDefault(); });
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/controls").await.unwrap();
        let messages = |rx: &std::sync::mpsc::Receiver<(String, String)>| rx.try_iter().map(|(_, m)| m).collect::<Vec<_>>();
        messages(&rx);

        click_element(&mut browser, "d1").await;
        let sequence: Vec<String> = messages(&rx).into_iter().filter(|m| m.split(' ').nth(1) == Some("d1")).collect();
        let names: Vec<&str> = sequence.iter().map(|m| m.split(' ').next().unwrap()).collect();
        assert_eq!(names, ["pointerdown", "mousedown", "focus", "pointerup", "mouseup", "click"], "{sequence:?}");
        assert!(sequence.contains(&"pointerdown d1 b0 bs1 d0 xnumber".to_string()), "{sequence:?}");

        click_element(&mut browser, "c1").await;
        click_element(&mut browser, "c1").await;
        click_element(&mut browser, "r1").await;
        let controls = messages(&rx);
        assert!(controls.contains(&"c1 change true".to_string()), "{controls:?}");
        assert!(controls.contains(&"c1 change false".to_string()), "{controls:?}");
        assert!(controls.contains(&"r1 change true".to_string()), "{controls:?}");

        click_element(&mut browser, "dis").await;
        assert!(!messages(&rx).iter().any(|m| m.starts_with("dis clicked")));

        click_element(&mut browser, "s1").await;
        assert!(messages(&rx).contains(&"f1 submit".to_string()));
        let requests = browser.take_page_requests();
        assert!(
            requests.iter().any(|r| matches!(r, super::PageRequest::Navigate { url, .. } if url.contains("/search?q=x"))),
            "{requests:?}"
        );

        browser.evaluate_script("console.log('active ' + document.activeElement.id);", "probe").unwrap();
        let before = messages(&rx);
        click_element(&mut browser, "pd").await;
        browser.evaluate_script("console.log('active ' + document.activeElement.id);", "probe").unwrap();
        let after = messages(&rx);
        assert_eq!(before.last(), after.last(), "a prevented mousedown must not move focus");
    }

    #[tokio::test]
    async fn the_hovered_elements_cursor_inherits_from_its_ancestors() {
        let html = r##"<html><body style="margin:0">
<div id="p" style="cursor:pointer;width:100px;height:30px"><span id="s" style="display:inline-block;width:50px;height:20px">x</span></div>
<div id="n" style="width:100px;height:30px;margin-top:40px">n</div>
<div id="g" style="cursor:grab;width:100px;height:30px;margin-top:40px"><span id="gs" style="display:inline-block;width:50px;height:20px;cursor:text">y</span></div>
</body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/cursor").await.unwrap();
        let center = |browser: &mut super::Browser, id: &str| {
            let list = browser.reflow().unwrap();
            let node = {
                let page = browser.page.as_ref().unwrap();
                let root = page.root.borrow();
                super::element_with_id(&root, id).map(|n| n.id()).unwrap()
            };
            let region = list.hits().iter().find(|h| h.node == node).copied().unwrap();
            (region.x + region.width / 2.0, region.y + region.height / 2.0)
        };
        let (x, y) = center(&mut browser, "s");
        assert_eq!(browser.cursor_at(x, y), "pointer", "cursor inherits from the parent");
        let (x, y) = center(&mut browser, "n");
        assert_eq!(browser.cursor_at(x, y), "auto", "no ancestor sets a cursor");
        let (x, y) = center(&mut browser, "gs");
        assert_eq!(browser.cursor_at(x, y), "text", "the nearest declared cursor wins");
    }

    #[tokio::test]
    async fn pointer_events_none_lets_the_click_fall_through() {
        let html = r##"<html><body style="margin:0">
<div id="under" style="width:100px;height:30px"></div>
<div id="over" style="width:100px;height:30px;margin-top:-30px;pointer-events:none"></div>
<div id="pn" style="width:100px;height:30px;margin-top:-30px;pointer-events:none"><span id="pa" style="pointer-events:auto;display:inline-block;width:20px;height:20px">p</span></div>
</body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/pointer-events").await.unwrap();
        let (under, pa) = {
            let page = browser.page.as_ref().unwrap();
            let root = page.root.borrow();
            (super::element_with_id(&root, "under").unwrap().id(), super::element_with_id(&root, "pa").unwrap().id())
        };
        let page_layout = browser.page.as_ref().unwrap().layout.clone();
        page_layout.relayout();
        assert_eq!(page_layout.hit_test((50.0, 15.0)), Some(under), "pointer-events none does not take the hit");
        assert_eq!(page_layout.hit_test((5.0, 10.0)), Some(pa), "pointer-events auto under a none parent does");
    }

    #[tokio::test]
    async fn common_web_interfaces_are_globals() {
        let names = [
            "Node", "Element", "Document", "DocumentFragment", "ShadowRoot", "DocumentType", "Text", "Comment", "CharacterData", "Attr",
            "NamedNodeMap", "DOMTokenList", "NodeList", "HTMLCollection", "HTMLElement", "HTMLDivElement", "HTMLSpanElement",
            "HTMLInputElement", "HTMLButtonElement", "HTMLFormElement", "HTMLAnchorElement", "HTMLImageElement", "HTMLScriptElement",
            "HTMLStyleElement", "HTMLLinkElement", "HTMLIFrameElement", "HTMLTextAreaElement", "HTMLSelectElement", "HTMLOptionElement",
            "HTMLLabelElement", "HTMLCanvasElement", "HTMLMediaElement", "HTMLVideoElement", "HTMLAudioElement", "HTMLTemplateElement",
            "HTMLDialogElement", "HTMLUnknownElement", "HTMLParagraphElement", "HTMLHeadingElement", "HTMLUListElement", "HTMLLIElement",
            "HTMLTableElement", "HTMLMetaElement", "HTMLBodyElement", "HTMLHtmlElement", "HTMLSlotElement", "HTMLProgressElement",
            "SVGElement", "SVGSVGElement", "CSSStyleSheet", "CSSStyleDeclaration", "CSSRule", "CSSStyleRule", "StyleSheet", "CSSRuleList",
            "CustomElementRegistry", "MutationObserver", "MutationRecord", "IntersectionObserver", "IntersectionObserverEntry",
            "ResizeObserver", "ResizeObserverEntry", "CustomEvent", "Event", "EventTarget", "AbortController", "AbortSignal",
            "DOMParser", "XMLSerializer", "Range", "Selection", "Blob", "File", "FileReader", "FormData", "Headers", "Request",
            "Response", "URL", "URLSearchParams", "TextEncoder", "TextDecoder", "Image", "Audio", "Performance", "PerformanceObserver",
            "BroadcastChannel", "MessageChannel", "MessagePort", "Worker", "WebSocket", "Crypto", "SubtleCrypto", "MediaQueryList",
            "Navigator", "Location", "DOMRect", "DOMRectReadOnly", "DOMMatrix", "WeakRef", "FinalizationRegistry", "ReadableStream",
            "WritableStream", "TransformStream", "EventSource", "ErrorEvent", "PromiseRejectionEvent", "DragEvent", "ClipboardEvent",
            "FocusEvent", "InputEvent", "PointerEvent", "KeyboardEvent", "MouseEvent", "WheelEvent", "CompositionEvent", "TouchEvent",
            "Touch", "AnimationEvent", "TransitionEvent", "Gamepad", "Notification", "Option", "StorageEvent", "MessageEvent",
            "PageTransitionEvent", "HashChangeEvent", "PopStateEvent", "ProgressEvent", "SubmitEvent", "TrustedHTML", "CSS",
            "ElementInternals", "Path2D", "CanvasRenderingContext2D", "ImageData", "OffscreenCanvas", "ImageBitmap", "AudioContext",
            "MediaSource", "MediaStream", "RTCPeerConnection", "PerformanceEntry", "PerformanceNavigationTiming", "Storage",
            "IDBDatabase", "IDBKeyRange", "IDBObjectStore", "CacheStorage", "Cache", "ServiceWorkerRegistration",
        ];
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html("<html><body></body></html>", "https://example.test/globals").await.unwrap();
        let checks: String = names.iter().map(|n| format!("if (typeof {n} === 'undefined') missing.push('{n}');")).collect::<Vec<_>>().join(" ");
        browser
            .evaluate_script(&format!("var missing = []; {checks} console.log('MISSING ' + missing.join(' '));"), "probe")
            .unwrap();
        let missing: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(missing, ["MISSING "], "interface globals missing");
    }

    #[tokio::test]
    async fn typed_text_paints_in_the_field_and_enter_submits_through_js_navigation() {
        let html = r##"<html><body style="margin:0">
<form id="f" action="/q"><input id="box" name="q" placeholder="Search here" style="width:300px;height:30px"><button id="go" type="button" style="width:60px;height:20px">Go</button></form>
<script>
document.getElementById('box').addEventListener('keydown', function (e) {
  if (e.key === 'Enter') { e.preventDefault(); location.href = '/js-nav?q=' + encodeURIComponent(document.getElementById('box').value); }
});
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/typed").await.unwrap();
        click_element(&mut browser, "box").await;
        browser.key_down("a", "KeyA", super::Modifiers::default());
        browser.key_down("b", "KeyB", super::Modifiers::default());
        let list = browser.reflow().unwrap();
        let texts: Vec<String> = list
            .items()
            .iter()
            .filter_map(|i| match i {
                crate::rendering::DisplayItem::Text { content, .. } => Some(content.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t.contains("ab")), "typed text paints in the field: {texts:?}");
        assert!(!texts.iter().any(|t| t.contains("Search here")), "placeholder hidden once the field has text: {texts:?}");

        browser.key_down("Enter", "Enter", super::Modifiers::default());
        let requests = browser.take_page_requests();
        assert!(
            requests.iter().any(|r| matches!(r, super::PageRequest::Navigate { url, .. } if url == "https://example.test/js-nav?q=ab")),
            "a script navigation after Enter reaches the requests: {requests:?}"
        );
    }

    #[tokio::test]
    async fn a_textarea_types_paints_and_request_submit_navigates() {
        let html = r##"<html><body style="margin:0">
<form id="f" action="/search"><textarea id="t" name="q" placeholder="Search here" style="width:300px;height:40px"></textarea></form>
<script>
document.getElementById('t').addEventListener('keydown', function (e) {
  if (e.key === 'Enter') { e.preventDefault(); document.getElementById('f').requestSubmit(); }
});
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/area").await.unwrap();
        click_element(&mut browser, "t").await;
        browser.key_down("h", "KeyH", super::Modifiers::default());
        browser.key_down("i", "KeyI", super::Modifiers::default());
        let list = browser.reflow().unwrap();
        let texts: Vec<String> = list
            .items()
            .iter()
            .filter_map(|i| match i {
                crate::rendering::DisplayItem::Text { content, .. } => Some(content.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "hi"), "typed text paints in the textarea: {texts:?}");
        assert!(!texts.iter().any(|t| t == "Search here"), "placeholder replaced: {texts:?}");

        browser.key_down("Enter", "Enter", super::Modifiers::default());
        let requests = browser.take_page_requests();
        assert!(
            requests.iter().any(|r| matches!(r, super::PageRequest::Navigate { url, .. } if url == "https://example.test/search?q=hi")),
            "requestSubmit navigates to the form action: {requests:?}"
        );
    }

    #[tokio::test]
    async fn pointer_down_reports_a_prevented_mousedown_and_the_caret_rect_follows_focus() {
        let html = r##"<html><body style="margin:0">
<input id="i" style="width:100px;height:20px;margin:0">
<div id="p" style="width:100px;height:20px">p</div>
<script>
document.getElementById('p').addEventListener('mousedown', function (e) { e.preventDefault(); });
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/caret").await.unwrap();
        assert_eq!(browser.caret_rect(), None, "nothing focused yet");
        let (x, y) = center_of(&mut browser, "i");
        let press = browser.pointer_down(x, y);
        browser.pointer_up(x, y);
        assert!(!press.prevented);
        let rect = browser.caret_rect().expect("the focused field has a rect");
        assert!(rect[2] > 0.0 && rect[3] > 0.0, "{rect:?}");

        let (x, y) = center_of(&mut browser, "p");
        assert!(browser.hit_text(x, y).is_some(), "text under the centre of the paragraph at {x},{y}");
        assert!(browser.pointer_down(x, y).prevented, "a prevented mousedown reports prevented");
        browser.pointer_up(x, y);
        assert_eq!(browser.caret_rect(), Some(rect), "a prevented mousedown does not move focus");
    }

    #[tokio::test]
    async fn the_click_follows_the_press_and_release_elements() {
        let html = r##"<html><body style="margin:0">
<a id="ln" href="/x" style="display:block;width:100px;height:20px">link</a>
<button id="b" style="display:block;width:100px;height:20px">B</button>
<script>
document.getElementById('b').addEventListener('click', function () { console.log('b click'); });
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/press").await.unwrap();
        let (x, y) = center_of(&mut browser, "ln");
        browser.pointer_down(x, y);
        let up = browser.pointer_up(x, y);
        assert_eq!(up.navigate.as_deref(), Some("https://example.test/x"), "press and release on a link navigate");

        let (bx, by) = center_of(&mut browser, "b");
        browser.pointer_down(bx, by);
        let up = browser.pointer_up(x, y);
        assert_eq!(up.navigate, None, "a release elsewhere shares only the body with the press");
        let clicks: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(!clicks.contains(&"b click".to_string()), "the button gets no click: {clicks:?}");
    }

    #[tokio::test]
    async fn new_tabs_and_favicons_reach_the_requests() {
        let html = r##"<html><head><link rel="shortcut icon" href="/icons/app.png"></head><body style="margin:0">
<a id="blank" href="/blank" target="_blank" style="display:block;width:100px;height:20px">blank</a>
<a id="same" href="/same" style="display:block;width:100px;height:20px">same</a>
<form id="f" action="/tab" target="_blank"><button id="go" type="submit" style="display:block;width:100px;height:20px">Go</button></form>
<script>
window.__opened = window.open('/popup', 'other');
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/tabs").await.unwrap();
        let requests = browser.take_page_requests();
        assert!(
            requests.iter().any(|r| matches!(r, super::PageRequest::Favicon { url } if url == "https://example.test/icons/app.png")),
            "the declared icon is requested: {requests:?}"
        );

        assert!(requests.iter().any(|r| matches!(r, super::PageRequest::OpenTab { url, .. } if url == "https://example.test/popup")), "window.open(url, name) opens a tab: {requests:?}");

        click_element(&mut browser, "blank").await;
        let requests = browser.take_page_requests();
        assert!(
            requests.iter().any(|r| matches!(r, super::PageRequest::OpenTab { url, .. } if url == "https://example.test/blank")),
            "a link with target=_blank opens a tab: {requests:?}"
        );

        click_element(&mut browser, "same").await;
        let requests = browser.take_page_requests();
        assert!(
            requests.iter().any(|r| matches!(r, super::PageRequest::Navigate { url, .. } if url == "https://example.test/same")),
            "a plain link navigates: {requests:?}"
        );

        click_element(&mut browser, "go").await;
        let requests = browser.take_page_requests();
        assert!(
            requests.iter().any(|r| matches!(r, super::PageRequest::OpenTab { url, .. } if url.starts_with("https://example.test/tab"))),
            "a form with target=_blank opens a tab: {requests:?}"
        );

        let opened = browser.evaluate_script("window.__opened && window.__opened.name", "probe");
        assert!(opened.is_ok(), "window.open returned a window-like object");
    }

    #[tokio::test]
    async fn a_page_without_an_icon_link_asks_for_favicon_ico() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body>x</body></html>", "https://example.test/plain").await.unwrap();
        let requests = browser.take_page_requests();
        assert!(
            requests.iter().any(|r| matches!(r, super::PageRequest::Favicon { url } if url == "https://example.test/favicon.ico")),
            "the default icon is requested: {requests:?}"
        );
    }

    fn without_favicon(requests: Vec<super::PageRequest>) -> Vec<super::PageRequest> {
        requests.into_iter().filter(|r| !matches!(r, super::PageRequest::Favicon { .. })).collect()
    }

    fn page_log(browser: &mut super::Browser, rx: &std::sync::mpsc::Receiver<(String, String)>, script: &str) -> Vec<String> {
        while rx.try_recv().is_ok() {}
        browser.evaluate_script(script, "probe").unwrap();
        rx.try_iter().map(|(_, m)| m).collect()
    }

    #[tokio::test]
    async fn keys_text_and_ime_reach_the_focused_field_and_its_defaults() {
        let html = r##"<html><body>
<form action="/go"><input id="q" name="q" style="width:100px;height:20px"><input type="submit" id="s" value="Go" style="width:60px;height:20px"></form>
<textarea id="t" style="width:100px;height:40px"></textarea>
<button id="b" style="width:60px;height:20px">B</button>
<a id="ln" href="/next" style="width:60px;height:20px">Next</a>
<input id="x" style="width:100px;height:20px">
<script>
['keydown', 'keyup', 'keypress', 'input', 'compositionstart', 'compositionupdate', 'compositionend'].forEach(function (t) {
  document.addEventListener(t, function (e) {
    console.log(t + ' ' + (e.target.id || e.target.tagName) + ' ' + (e.key || '') + ' comp' + e.isComposing + (e.data != null ? ' d=' + e.data : '') + (e.inputType ? ' it=' + e.inputType : ''));
  });
});
document.getElementById('b').addEventListener('click', function () { console.log('b click'); });
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/keys").await.unwrap();
        let value_of = |browser: &mut super::Browser, id: &str| -> String {
            page_log(browser, &rx, &format!("console.log('V ' + document.getElementById('{id}').value);")).pop().unwrap_or_default()
        };

        click_element(&mut browser, "q").await;
        let outcome = browser.key_down("a", "KeyA", super::Modifiers::default());
        browser.key_up("a", "KeyA", super::Modifiers::default());
        assert!(!outcome.prevented);
        assert_eq!(value_of(&mut browser, "q"), "V a", "a printable key types into the focused field");

        browser.ime_start();
        browser.ime_update("ㅎ");
        browser.ime_update("하");
        browser.ime_end("하");
        assert_eq!(value_of(&mut browser, "q"), "V a하", "IME end keeps the composed text");
        let composition = page_log(&mut browser, &rx, "console.log('done');");
        assert_eq!(composition, ["done"]);

        browser.key_down("Enter", "Enter", super::Modifiers::default());
        let requests = browser.take_page_requests();
        assert!(
            requests.iter().any(|r| matches!(r, super::PageRequest::Navigate { url, .. } if url.starts_with("https://example.test/go?q="))),
            "Enter submits the form: {requests:?}"
        );

        click_element(&mut browser, "q").await;
        browser.key_down("Tab", "Tab", super::Modifiers::default());
        let focused = page_log(&mut browser, &rx, "console.log('F ' + document.activeElement.id);");
        assert_eq!(focused, ["F s"], "Tab moves focus to the next focusable element");

        click_element(&mut browser, "t").await;
        browser.key_down("x", "KeyX", super::Modifiers::default());
        browser.key_down("Enter", "Enter", super::Modifiers::default());
        assert_eq!(value_of(&mut browser, "t"), "V x\n", "Enter in a textarea breaks the line");

        browser.evaluate_script("document.getElementById('ln').focus();", "probe").unwrap();
        browser.key_down("Enter", "Enter", super::Modifiers::default());
        let requests = browser.take_page_requests();
        assert!(
            requests.iter().any(|r| matches!(r, super::PageRequest::Navigate { url, .. } if url == "https://example.test/next")),
            "Enter follows a focused link: {requests:?}"
        );

        browser.evaluate_script("document.getElementById('b').focus();", "probe").unwrap();
        browser.key_up(" ", "Space", super::Modifiers::default());
        let clicks: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(clicks.contains(&"b click".to_string()), "Space clicks a focused button: {clicks:?}");

        browser.evaluate_script("document.getElementById('x').addEventListener('keydown', function (e) { e.preventDefault(); }); document.getElementById('x').focus();", "probe").unwrap();
        let outcome = browser.key_down("z", "KeyZ", super::Modifiers::default());
        assert!(outcome.prevented, "a prevented keydown reports prevented");
        assert_eq!(value_of(&mut browser, "x"), "V ", "a prevented keydown types nothing");
    }

    fn center_of(browser: &mut super::Browser, id: &str) -> (f32, f32) {
        let list = browser.reflow().unwrap();
        let node = {
            let page = browser.page.as_ref().unwrap();
            let root = page.root.borrow();
            super::element_with_id(&root, id).map(|n| n.id()).unwrap_or_else(|| panic!("no element {id}"))
        };
        let region = list.hits().iter().find(|h| h.node == node).copied().unwrap_or_else(|| panic!("no box for {id}"));
        (region.x + region.width / 2.0, region.y + region.height / 2.0)
    }

    #[tokio::test]
    async fn an_overflow_container_scrolls_before_the_page() {
        let html = r##"<html><head><style>
#box { width: 100px; height: 50px; overflow: auto }
#item { height: 200px }
#tall { height: 3000px }
</style></head><body style="margin:0">
<div id="box"><div id="item">a</div></div>
<div id="tall"></div>
</body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/overflow").await.unwrap();
        let (x, y) = center_of(&mut browser, "box");

        let outcome = browser.wheel(x, y, 0.0, 40.0);
        assert!(outcome.scrolled, "the box scrolls under the wheel");
        assert_eq!(browser.scroll_offset(), (0.0, 0.0), "the page stays put while the box can move");

        browser.wheel(x, y, 0.0, 400.0);
        let page = browser.page.as_ref().unwrap();
        let box_node = {
            let root = page.root.borrow();
            super::element_with_id(&root, "box").unwrap().id()
        };
        assert_eq!(page.layout.container_scroll(box_node), 150.0, "the box stops at the end of its content");
        assert_eq!(browser.scroll_offset(), (0.0, 0.0));

        let (x, y) = center_of(&mut browser, "tall");
        let outcome = browser.wheel(x, y, 0.0, 40.0);
        assert!(outcome.scrolled);
        assert_eq!(browser.scroll_offset(), (0.0, 40.0), "outside the box the page scrolls");
    }

    #[tokio::test]
    async fn toggle_attribute_adds_removes_and_honours_force() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body><div id=\"t\"></div></body></html>", "https://example.test/toggle").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "var t = document.getElementById('t'); var a = t.toggleAttribute('data-x'); var b = t.hasAttribute('data-x'); var c = t.toggleAttribute('data-x', true); var d = t.toggleAttribute('data-x'); console.log([a, b, c, d, t.hasAttribute('data-x')].join(' '));");
        assert_eq!(seen, ["true true true false false"]);
    }

    #[test]
    fn fetcher_is_send_clone_and_sync() {
        fn assert_send_sync_clone<T: Send + Sync + Clone>() {}
        assert_send_sync_clone::<super::Fetcher>();
    }

    #[tokio::test]
    async fn buttons_and_context_menus_reach_the_page() {
        let html = r##"<html><body style="margin:0"><a id="l" href="/menu" style="display:block;width:100px;height:20px">link</a>
<div id="d" style="width:100px;height:20px"></div>
<script>
var log = [];
document.addEventListener('mousedown', function (e) { log.push('down' + e.button + '/' + e.buttons); });
document.addEventListener('mouseup', function (e) { log.push('up' + e.button + '/' + e.buttons); });
document.addEventListener('click', function (e) { log.push('click' + e.button); });
document.addEventListener('auxclick', function (e) { log.push('aux' + e.button); });
document.addEventListener('contextmenu', function (e) { log.push('menu' + e.button + '/' + e.buttons); if (e.target.id === 'd') e.preventDefault(); });
window.__log = log;
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/buttons").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let (x, y) = center_of(&mut browser, "l");

        browser.pointer_down_button(x, y, 1);
        let up = browser.pointer_up_button(x, y, 1);
        assert!(up.navigate.is_none(), "a middle click does not follow the link");
        let seen = page_log(&mut browser, &rx, "console.log(window.__log.join(' '));");
        assert_eq!(seen, ["down1/4 up1/0 aux1"], "middle button: buttons bit 4, auxclick, no click");

        let (x, y) = center_of(&mut browser, "d");
        let menu = browser.context_menu(x, y);
        assert!(menu.prevented, "the page cancelled the menu on #d");
        assert_eq!(menu.link, None);
        let (x, y) = center_of(&mut browser, "l");
        let menu = browser.context_menu(x, y);
        assert!(!menu.prevented);
        assert_eq!(menu.link.as_deref(), Some("https://example.test/menu"));
        let seen = page_log(&mut browser, &rx, "console.log(window.__log.slice(-2).join(' '));");
        assert_eq!(seen, ["menu2/2 menu2/2"], "contextmenu carries button 2 and buttons 2");
    }

    #[tokio::test]
    async fn page_colour_is_the_theme_colour_or_the_background() {
        for (html, light, dark) in [
            ("<head><meta name='theme-color' content='#102030'></head><body style='background:red'></body>", Some((16, 32, 48)), Some((16, 32, 48))),
            ("<head><meta name='theme-color' media='(prefers-color-scheme: dark)' content='black'><meta name='Theme-Color' content='rgb(1,2,3)'></head><body></body>", Some((1, 2, 3)), Some((0, 0, 0))),
            ("<head><meta name='theme-color' content='nonsense'></head><body style='background:red'></body>", Some((255, 0, 0)), Some((255, 0, 0))),
            ("<head></head><body></body>", None, None),
        ] {
            let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
            browser.load_html(html, "https://example.test/").await.unwrap();
            browser.reflow();
            assert_eq!(browser.page_colour(), light, "{html}");
            browser.set_prefers_dark(true);
            browser.reflow();
            assert_eq!(browser.page_colour(), dark, "{html}");
        }
    }

    #[tokio::test]
    async fn document_base_uri_resolves_relative_urls() {
        let html = r##"<html><head><base href="/sub/"></head><body></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/page").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "console.log(document.baseURI + ' ' + new URL('x', document.baseURI).href);");
        assert_eq!(seen, ["https://example.test/sub/ https://example.test/sub/x"], "baseURI follows the <base> element");
        let mut plain = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        plain.load_html("<html><body></body></html>", "https://example.test/page").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        plain.set_console_log_sender(tx);
        let seen = page_log(&mut plain, &rx, "console.log(document.baseURI);");
        assert_eq!(seen, ["https://example.test/page"]);
    }

    #[tokio::test]
    async fn element_click_follows_links() {
        let html = r##"<html><body>
<a id="plain" href="/one">one</a><a id="tab" href="/two" target="_blank">two</a>
<a id="stopped" href="/three">three</a>
<script>document.getElementById('stopped').addEventListener('click', function (e) { e.preventDefault(); });</script>
</body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/clicks").await.unwrap();
        browser.take_page_requests();
        browser.evaluate_script("document.getElementById('plain').click();", "probe").unwrap();
        assert!(browser.take_page_requests().iter().any(|r| matches!(r, super::PageRequest::Navigate { url, .. } if url == "https://example.test/one")), "a link's click() navigates");
        browser.evaluate_script("document.getElementById('tab').click();", "probe").unwrap();
        assert!(browser.take_page_requests().iter().any(|r| matches!(r, super::PageRequest::OpenTab { url, .. } if url == "https://example.test/two")), "target=_blank opens a tab");
        browser.evaluate_script("document.getElementById('stopped').click();", "probe").unwrap();
        assert!(!browser.take_page_requests().iter().any(|r| matches!(r, super::PageRequest::Navigate { .. } | super::PageRequest::OpenTab { .. })), "a prevented click does not navigate");
    }

    #[tokio::test]
    async fn container_queries_apply_to_the_laid_out_container_size() {
        let html = r##"<html><head><style>
#wrap { width: 500px; container-type: inline-size }
#wrap.narrow { width: 200px }
#card { width: 100px }
@container (min-width: 400px) { #card { width: 200px } }
@container (max-width: 300px) { #card { width: 50px } }
#named { width: 500px; container-type: inline-size; container-name: side }
#inner { width: 10px }
@container side (400px <= width <= 800px) { #inner { width: 77px } }
@container other (min-width: 0px) { #inner { width: 1px } }
</style></head><body style="margin:0">
<div id="wrap"><div id="card"></div></div>
<div id="named"><div id="inner"></div></div>
</body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/containers").await.unwrap();
        let width_of = |browser: &super::Browser, id: &str| -> f32 {
            let page = browser.page.as_ref().unwrap();
            let root = page.root.borrow();
            let node = super::element_with_id(&root, id).unwrap().id();
            drop(root);
            page.layout.element_box(node).unwrap()[2]
        };
        assert_eq!(width_of(&browser, "card"), 200.0, "a 500px container matches min-width: 400px");
        assert_eq!(width_of(&browser, "inner"), 77.0, "the named query applies to the side container; the query for another name does not");
        browser.evaluate_script("document.getElementById('wrap').className = 'narrow';", "probe").unwrap();
        assert_eq!(width_of(&browser, "card"), 50.0, "a container that shrank matches its new size, not the last one");
    }

    #[tokio::test]
    async fn proto_accessor_sets_and_reads_the_prototype() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body></body></html>", "https://example.test/proto").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "var o = {}; o.__proto__ = { m: function () { return 1; } }; console.log('PROTO ' + o.m() + ' ' + (({}).__proto__ === Object.prototype));");
        assert_eq!(seen, ["PROTO 1 true"], "obj.__proto__ = proto sets the prototype and reads back");
    }

    #[tokio::test]
    async fn cloning_a_template_copies_its_content_at_any_depth() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body></body></html>", "https://example.test/template").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "var t = document.createElement('template'); t.innerHTML = '<template><b>deep</b></template><i>x</i>'; var c = t.cloneNode(true); var w = document.createElement('div'); w.innerHTML = '<template><span>s</span></template>'; var f = document.createDocumentFragment(); f.appendChild(w); var fc = f.cloneNode(true); console.log('TPL ' + c.content.childNodes.length + ' ' + c.content.firstChild.content.childNodes.length + ' ' + fc.firstChild.firstChild.content.childNodes.length);");
        assert_eq!(seen, ["TPL 2 1 1"], "template content survives cloneNode, including nested templates");
    }

    #[tokio::test]
    async fn document_collections_follow_the_live_tree() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body><img src='/a.png'><a href='/x'>x</a><a name='n'></a><form></form></body></html>", "https://example.test/coll").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "var before = document.images.length; var img = document.createElement('img'); document.body.appendChild(img); console.log('DOC ' + before + ' ' + document.images.length + ' ' + document.links.length + ' ' + document.anchors.length + ' ' + document.forms.length + ' ' + document.scripts.length + ' ' + document.images.namedItem('zz') + ' ' + (document.all.length > 5) + ' ' + (document.all === document.all && document.forms === document.forms && 0 in document.all && document.all.item(0) === document.documentElement && document.all[1] === document.head)); img.id = 'late'; console.log('LATE', document.images.late === img, document.all.late === img, document.images.namedItem('late') === img);");
        assert_eq!(seen, ["DOC 1 2 1 1 1 0 null true true", "LATE true true true"]);
    }

    #[tokio::test]
    async fn boxes_report_whole_pixel_measures() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let page = "<!DOCTYPE html><html><head><style>body{margin:0} #a{position:relative;width:100px;height:50px;border:3px solid;margin:10px} #b{position:absolute;left:20px;top:7px;width:200.6px;height:90px;padding:2px} #f{position:fixed;width:5px;height:5px} #n{display:none} #tall{height:2000px}</style></head><body><div id=a><p id=p style='margin:0'><b id=b><i id=i>x</i></b></p></div><div id=f></div><div id=n></div><div id=tall></div></body></html>";
        browser.load_html(page, "https://example.test/measure").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "function m(id) { var e = id ? document.getElementById(id) : document.documentElement; var p = e.offsetParent; return [p && (p.id || p.tagName), e.offsetLeft, e.offsetTop, e.offsetWidth, e.offsetHeight, e.clientLeft, e.clientTop, e.clientWidth, e.clientHeight, e.scrollWidth, e.scrollHeight].join(' '); } console.log(m('a')); console.log(m('b')); console.log(m('f').split(' ')[0] + '|' + m('n')); console.log(m('').split(' ').slice(7).join(' '), innerWidth, innerHeight, Object.keys(document.getElementById('a')).length);");
        assert_eq!(seen, ["BODY 10 10 106 56 3 3 100 50 225 101", "a 20 7 205 94 0 0 205 94 205 94", "| 0 0 0 0 0 0 0 0 0 0", "1920 1080 1920 2076 1920 1080 0"]);
    }

    #[tokio::test]
    async fn elements_report_their_attributes() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body></body></html>", "https://example.test/attrs").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "var a = document.createElement('div'); var b = document.createElement('div'); b.setAttribute('id', 'x'); console.log('ATTR ' + a.hasAttributes() + ' ' + b.hasAttributes());");
        assert_eq!(seen, ["ATTR false true"]);
    }

    #[tokio::test]
    async fn mutation_observers_hear_dom_changes_in_a_microtask() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body><div id='box'></div></body></html>", "https://example.test/mo").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "var box = document.getElementById('box'); var log = []; var mo = new MutationObserver(function (records) { for (var i = 0; i < records.length; i++) log.push(records[i].type + ':' + (records[i].attributeName || records[i].addedNodes.length + '/' + records[i].removedNodes.length)); }); mo.observe(box, { childList: true, attributes: true, attributeOldValue: true }); box.appendChild(document.createElement('i')); box.setAttribute('x', '1'); Promise.resolve().then(function () { console.log('MO ' + log.join(' ') + ' ' + document.createElement('div').localName + ' ' + box.localName); });");
        assert_eq!(seen, ["MO childList:1/0 attributes:x div div"]);
    }

    #[tokio::test]
    async fn common_dom_members_behave_as_in_a_browser() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body></body></html>", "https://example.test/gaps").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "var d = document.createElement('div'); d.innerHTML = '<b>1</b>'; var b = d.firstChild; b.after('x'); d.replaceChildren('y'); var t = document.createElement('button'); console.log('GAP ' + d.innerHTML + ' ' + t.tabIndex + ' ' + document.createElement('div').tabIndex + ' ' + document.createElement('p').namespaceURI);");
        assert_eq!(seen, ["GAP y 0 -1 http://www.w3.org/1999/xhtml"]);
    }

    #[tokio::test]
    async fn ranges_span_nodes_and_follow_removals() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body></body></html>", "https://example.test/range").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "var d = document.createElement('div'); d.innerHTML = '<p>hello</p><p>world</p>'; document.body.appendChild(d); var r = document.createRange(); r.setStart(d.firstChild.firstChild, 1); r.setEnd(d.lastChild.firstChild, 3); var text = r.toString(); var clone = r.cloneContents().textContent; var sel = window.getSelection(); sel.addRange(r); var selected = sel.toString(); var live = document.createRange(); live.selectNodeContents(d); d.removeChild(d.firstChild); console.log('RANGE ' + text + ' ' + clone + ' ' + selected + ' ' + sel.type + ' ' + live.endOffset + ' ' + live.toString());");
        assert_eq!(seen, ["RANGE ellowor ellowor ellowor Range 1 world"]);
    }

    #[tokio::test]
    async fn typing_follows_the_caret_in_fields_and_editable_hosts() {
        let html = r##"<html><body><input id="f" value="hello"><div id="e" contenteditable="true">abc</div></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/edit").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.evaluate_script("document.getElementById('f').focus(); document.getElementById('f').setSelectionRange(1, 1); window.__log = []; var f = document.getElementById('f'); f.addEventListener('beforeinput', function (e) { __log.push('before:' + e.inputType); }); f.addEventListener('input', function (e) { __log.push('input:' + e.inputType); });", "probe").unwrap();
        browser.text_input("X");
        let after_text = page_log(&mut browser, &rx, "console.log('F ' + document.getElementById('f').value + ' ' + document.getElementById('f').selectionStart + ' ' + __log.join(','));");
        assert_eq!(after_text, ["F hXello 2 before:insertText,input:insertText"]);
        browser.key_down("Backspace", "Backspace", super::Modifiers::default());
        let after_back = page_log(&mut browser, &rx, "console.log('B ' + document.getElementById('f').value + ' ' + document.getElementById('f').selectionStart);");
        assert_eq!(after_back, ["B hello 1"]);
        browser.evaluate_script("document.getElementById('e').focus();", "probe").unwrap();
        browser.text_input("d");
        let editable = page_log(&mut browser, &rx, "console.log('E ' + document.getElementById('e').textContent);");
        assert_eq!(editable, ["E abcd"]);
        browser.key_down("Backspace", "Backspace", super::Modifiers::default());
        browser.key_down("Backspace", "Backspace", super::Modifiers::default());
        let editable2 = page_log(&mut browser, &rx, "console.log('E2 ' + document.getElementById('e').textContent);");
        assert_eq!(editable2, ["E2 ab"]);
    }

    #[tokio::test]
    async fn a_checkbox_and_its_label_in_css_tables_sit_side_by_side() {
        // Places from Edge.
        let html = r##"<html><head><style>.w{height:74px;width:206px;display:inline-block;font:14px/17px sans-serif}.i{display:inline-block;height:100%}.t{display:table;height:100%}.c{display:table-cell;vertical-align:middle}.k{display:inline-block;position:relative;width:28px;height:28px;margin:0 12px 2px;vertical-align:middle}.b{border:2px solid #000;width:24px;height:24px;position:absolute}</style></head><body style="margin:0"><div class="w"><div class="i" id="i1"><div class="t"><div class="c"><span class="k" id="s"><div class="b"></div></span></div></div></div><div class="i" id="i2"><div class="t"><label class="c" id="l" style="width:152px">I'm not a robot</label></div></div></div></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/table").await.unwrap();
        let _ = center_of(&mut browser, "s");
        let lines = page_log(&mut browser, &rx, "console.log(['i1','s','i2','l'].map(function (id) { var r = document.getElementById(id).getBoundingClientRect(); return [r.left, r.top, r.width, r.height].join(','); }).join(' '));");
        assert_eq!(lines, ["0,0,52,74 12,22,28,28 52,0,152,74 52,0,152,74"]);
    }

    #[tokio::test]
    async fn text_positions_are_found_under_the_pointer() {
        let html = r##"<html><body style="margin:0"><p id="p" style="margin:0;font-size:20px">hello world</p></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/hit").await.unwrap();
        let (x, y) = center_of(&mut browser, "p");
        assert!(browser.hit_text(x, y).is_some(), "text under the centre of the paragraph at {x},{y}");
        let page = browser.page.as_ref().unwrap();
        let (node, offset) = page.layout.text_offset_at((x, y)).expect("text under the pointer");
        let root = page.root.borrow();
        let text = super::element_with_id(&root, "p").unwrap().children()[0].id();
        drop(root);
        assert_eq!(node, text, "the run belongs to the paragraph's text node");
        assert!(offset <= 11, "offset {offset} is within the text");
    }

    #[tokio::test]
    async fn controls_check_and_clean_their_values() {
        let html = r##"<body><form id="f"><fieldset id="s" disabled><legend><input id="l"></legend><input id="x" required></fieldset>
            <input id="n" type="number" min="10" max="20" step="5" value="15"><input id="own" type="number" value="1.5"><input id="t"></form></body>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/values").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let mut ask = |script: &str| page_log(&mut browser, &rx, &format!("(function () {{ {script} }})()")).join("|");
        assert_eq!(ask("console.log(f.checkValidity(), x.willValidate, l.matches(':disabled'), x.matches(':disabled'), own.validity.valid)"), "true false false true true");
        assert_eq!(ask("n.value = 12; var v = n.validity; console.log(v.stepMismatch, v.valid, n.matches(':in-range')); n.value = 25; console.log(v.rangeOverflow, n.matches(':out-of-range')); n.value = 'a'; console.log(n.value === '', v.valid)"),
            "true false true|true true|true true");
        assert_eq!(ask("t.setCustomValidity('안녕'); console.log(t.validity.customError, t.validationMessage, t.matches(':invalid'), f.matches(':invalid'), f.checkValidity()); t.setCustomValidity(''); console.log(t.checkValidity(), t.validationMessage === '')"),
            "true 안녕 true true false|true true");
        // A page's own reading of half-typed text is empty, and what was typed stays.
        assert_eq!(ask("n.required = true; n.__celerisTyped = '-'; console.log(n.value === '', n.__celerisTyped, n.validity.badInput)"), "true - true");
        assert_eq!(ask("var made = document.createElement('input'); made.type = 'url'; made.value = 'foo'; console.log(made.validity.typeMismatch); made.value = ' http://a.b '; console.log(made.validity.valid, made.value)"), "true|true http://a.b");
    }

    /// Runs `script` in a page of `html` and returns what it logged, tasks and all.
    async fn told(html: &str, script: &str) -> Vec<String> {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/page").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let mut out = page_log(&mut browser, &rx, script);
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            browser.pump();
        }
        out.extend(rx.try_iter().map(|(_, text)| text));
        out
    }

    #[tokio::test]
    async fn popovers_open_and_close() {
        let html = "<!DOCTYPE html><body style='margin:0'><button id=b popovertarget=p>o</button><div id=p popover><button id=c popovertarget=q>i</button><div id=q popover>한글</div></div><div id=m popover=manual>m</div></body>";
        let got = told(html, "var log = []; p.addEventListener('beforetoggle', function (e) { log.push(e.oldState + '>' + e.newState); }); p.addEventListener('toggle', function (e) { console.log('toggle ' + e.newState); });
            var r = [p.offsetHeight]; b.click(); r.push(p.offsetHeight > 0, p.matches(':popover-open')); c.click(); r.push(q.offsetHeight > 0, p.matches(':popover-open'));
            m.showPopover(); r.push(q.matches(':popover-open')); p.hidePopover(); r.push(q.matches(':popover-open'), p.offsetHeight, m.matches(':popover-open'), log.join());
            try { document.body.showPopover(); } catch (e) { r.push(e.name); } console.log(r.join(' '), document.doctype.name, document.doctype instanceof DocumentType);").await;
        assert_eq!(got, ["0 true true true true true false 0 true closed>open,open>closed NotSupportedError html true", "toggle closed"]);
    }

    #[tokio::test]
    async fn locks_and_tasks_take_their_turns() {
        let got = told("<body></body>", "var log = [], held = new Promise(function (r) { window.go = r; });
            navigator.locks.request('a', function (lock) { log.push(lock.mode); return held; }).then(function () { log.push('one'); });
            navigator.locks.request('a', { mode: 'shared' }, function () { log.push('two'); return 2; }).then(function (v) { log.push(v); });
            navigator.locks.request('a', { ifAvailable: true }, function (lock) { log.push(String(lock)); });
            scheduler.postTask(function () { log.push('low'); }, { priority: 'background' }); scheduler.postTask(function () { log.push('high'); go(); }, { priority: 'user-blocking' });
            setTimeout(function () { console.log(log.join()); }, 40);").await;
        assert_eq!(got, ["exclusive,null,high,one,two,2,low"]);
    }

    #[tokio::test]
    async fn custom_elements_take_part_in_forms() {
        let html = "<body><style>x-a:state(on){width:50px;display:block}</style><form id=f><input name=i value=1><x-a id=a name=n></x-a><input name=j value=2></form></body>";
        let got = told(html, "customElements.define('x-a', class extends HTMLElement { static formAssociated = true; constructor() { super(); this.own = this.attachInternals(); } });
            a.own.setFormValue('값'); a.own.states.add('on'); a.own.setValidity({ customError: true }, 'no');
            console.log(new URLSearchParams(new FormData(f)).toString(), a.offsetWidth, a.own.form === f, a.own.validity.customError, a.own.checkValidity(), a.matches(':state(on)'));").await;
        assert_eq!(got, ["i=1&n=%EA%B0%92&j=2 50 true true false true"]);
    }

    #[tokio::test]
    async fn inner_text_reads_as_shown() {
        let html = "<body><div id=a>  one <b>two</b>  three<br>four<script>x</script><style>y</style><p>para</p><span style='display:none'>gone</span>end<table><tr><td>1</td><td>2</td></tr><tr><td>3</td></tr></table><pre> a\n b</pre></div><div id=h hidden>kept  as is</div></body>";
        let got = told(html, "console.log(JSON.stringify([a.innerText, h.innerText]));").await;
        assert_eq!(got, [r#"["one two three\nfour\n\npara\n\nend\n1\t2\n3\n a\n b","kept  as is"]"#]);
    }

    #[tokio::test]
    async fn the_clipboard_takes_text_only_after_the_user_acted() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<body style='margin:0'><button id=b style='width:100px;height:50px'>copy</button><textarea id=t>abc</textarea></body>", "https://example.test/copy").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let early = page_log(&mut browser, &rx, "navigator.clipboard.writeText('early').catch(function (e) { console.log(e.name, document.execCommand('copy')); }); b.onclick = function () { navigator.clipboard.writeText('복사'); };");
        assert_eq!(early, ["NotAllowedError false"]);
        assert_eq!(browser.take_clipboard_request(), None);
        browser.pointer_down(10.0, 10.0);
        browser.pointer_up(10.0, 10.0);
        assert_eq!(browser.take_clipboard_request(), Some(super::ClipboardRequest::Copy("복사".to_string())));
        page_log(&mut browser, &rx, "t.focus(); t.select(); console.log(document.execCommand('copy'));");
        assert_eq!(browser.take_clipboard_request(), Some(super::ClipboardRequest::Copy("abc".to_string())));
    }

    #[tokio::test]
    async fn a_closed_details_shows_its_summary_only() {
        let html = "<body style='margin:0;font:16px/20px sans-serif'><details id='d' name='g'><summary>a</summary>text<p id='p'>more</p></details><details id='e' name='g' open><summary>b</summary>c</details></body>";
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/details").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let got = page_log(&mut browser, &rx, "console.log(d.offsetHeight, p.offsetHeight, e.offsetHeight); d.addEventListener('toggle', function (event) { console.log(event.oldState, event.newState); }); d.open = true; console.log(d.offsetHeight > 60, p.offsetHeight, e.open);");
        assert_eq!(got[..2], ["20 0 40", "true 20 false"]);
    }

    #[tokio::test]
    async fn invalid_controls_match_fire_events_and_block_submit() {
        let html = r##"<html><body><form id="f" action="/go"><input id="a" name="q" required><input id="b" type="email" value="nope"><input id="c" name="ok" value="x"><button id="s" type="submit">Go</button></form></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/validity").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let matches = page_log(&mut browser, &rx, "console.log([document.getElementById('a').matches(':invalid'), document.getElementById('b').matches(':invalid'), document.getElementById('c').matches(':valid'), document.getElementById('f').checkValidity()].join(' '));");
        assert_eq!(matches, vec!["true true true false"]);
        let events = page_log(&mut browser, &rx, "var n = 0; document.getElementById('a').addEventListener('invalid', function () { n++; }); document.getElementById('b').addEventListener('invalid', function () { n++; }); document.getElementById('f').checkValidity(); console.log('events ' + n + ' ' + document.getElementById('a').validity.valueMissing + ' ' + document.getElementById('c').validity.valid);");
        assert_eq!(events, vec!["events 2 true true"]);
        let _ = page_log(&mut browser, &rx, "document.getElementById('f').addEventListener('submit', function () { console.log('submitted'); });");
        let _ = browser.take_page_requests();
        let submit = page_log(&mut browser, &rx, "console.log('ID ' + document.getElementById('s').__celeris_node());");
        let id: usize = submit[0].trim_start_matches("ID ").parse().unwrap();
        assert!(browser.submit(id));
        let requests = browser.take_page_requests();
        assert!(!requests.iter().any(|r| matches!(r, super::PageRequest::Navigate { .. })), "{requests:?}");
        let by_script = page_log(&mut browser, &rx, "document.getElementById('f').requestSubmit(); console.log('after requestSubmit');");
        assert_eq!(by_script, vec!["after requestSubmit"], "requestSubmit does not fire submit while invalid");
        browser.evaluate_script("document.getElementById('a').value = 'filled'; document.getElementById('b').value = 'me@example.com';", "probe").unwrap();
        let _ = browser.take_page_requests();
        let fixed = page_log(&mut browser, &rx, "console.log(document.getElementById('f').checkValidity());");
        assert_eq!(fixed, vec!["true"]);
        assert!(browser.submit(id));
        let requests = browser.take_page_requests();
        assert!(requests.iter().any(|r| matches!(r, super::PageRequest::Navigate { .. })), "{requests:?}");
    }

    #[tokio::test]
    async fn a_select_click_asks_for_a_popup_and_choices_fire_change() {
        let html = r##"<html><body style="margin:0"><select id="s" style="width:120px;height:24px"><option>one</option><option selected>two</option><option>three</option></select></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/select").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        assert!(!browser.select_choose(0), "no popup is open yet");
        let _ = page_log(&mut browser, &rx, "document.getElementById('s').addEventListener('change', function () { console.log('change ' + this.value); });");
        let (x, y) = center_of(&mut browser, "s");
        browser.pointer_down_button(x, y, 0);
        browser.pointer_up_button(x, y, 0);
        let requests = browser.take_page_requests();
        let popup = requests.iter().find_map(|r| match r {
            super::PageRequest::SelectPopup { options, selected, rect } => Some((options.iter().map(|o| o.label.clone()).collect::<Vec<_>>(), *selected, *rect)),
            _ => None,
        });
        let (options, selected, rect) = popup.expect("a click on a select asks for its popup");
        assert_eq!(options, vec!["one", "two", "three"]);
        assert_eq!(selected, 1);
        assert!(rect[2] > 0.0 && rect[3] > 0.0, "{rect:?}");
        assert!(browser.select_choose(2));
        assert!(!browser.select_choose(2), "the popup closes after a choice");
        assert_eq!(page_log(&mut browser, &rx, "console.log('chosen ' + Array.prototype.map.call(document.getElementById('s').querySelectorAll('option'), function (o) { return o.selected ? 1 : 0; }).join(''));"), vec!["chosen 001"]);
        let _ = page_log(&mut browser, &rx, "document.getElementById('s').focus();");
        let shift_free = super::Modifiers::default();
        browser.key_down("ArrowUp", "ArrowUp", shift_free);
        assert_eq!(page_log(&mut browser, &rx, "console.log('arrow ' + Array.prototype.map.call(document.getElementById('s').querySelectorAll('option'), function (o) { return o.selected ? 1 : 0; }).join(''));"), vec!["arrow 010"]);
    }

    #[tokio::test]
    async fn typing_advances_the_caret_and_moves_its_rect() {
        let html = r##"<html><body style="margin:0"><input id="f" style="margin:0;width:200px;height:30px;font-size:20px"></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/caret").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let (x, y) = center_of(&mut browser, "f");
        browser.pointer_down_button(x, y, 0);
        browser.pointer_up_button(x, y, 0);
        let before = browser.caret_rect().expect("a focused field has a caret");
        browser.text_input("a");
        browser.text_input("b");
        assert_eq!(page_log(&mut browser, &rx, "console.log('SS ' + document.getElementById('f').selectionStart + ' ' + document.getElementById('f').value);"), vec!["SS 2 ab"]);
        assert_eq!(browser.caret_position().map(|(_, offset)| offset), Some(2));
        let after = browser.caret_rect().expect("the caret is still shown");
        assert!(after[0] > before[0], "the caret moved right: {before:?} -> {after:?}");
        browser.key_down("Backspace", "Backspace", super::Modifiers::default());
        assert_eq!(browser.caret_position().map(|(_, offset)| offset), Some(1));
        browser.ime_start();
        browser.ime_end("한");
        assert_eq!(browser.caret_position().map(|(_, offset)| offset), Some(2), "the committed composition leaves the caret after it");
    }

    #[tokio::test]
    async fn select_value_index_and_options_follow_the_selection() {
        let html = r##"<html><body><select id="s"><option value="a">  Apple  </option><optgroup label="g"><option id="o2" value="b">Banana</option></optgroup><option>Cherry</option></select></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/select-native").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let initial = page_log(&mut browser, &rx, "var s = document.getElementById('s'); console.log([s.value, s.selectedIndex, s.length, s.options.length, s.selectedOptions.length, s.options[0].text, document.getElementById('o2').label].join('|'));");
        assert_eq!(initial, vec!["a|0|3|3|1|Apple|Banana"]);
        let set = page_log(&mut browser, &rx, "var s = document.getElementById('s'); s.value = 'b'; console.log([s.selectedIndex, s.value, document.getElementById('o2').selected, s.options[0].selected].join('|'));");
        assert_eq!(set, vec!["1|b|true|false"]);
        let by_index = page_log(&mut browser, &rx, "var s = document.getElementById('s'); s.selectedIndex = 2; console.log([s.value, s.options[1].selected, s.selectedOptions[0].text].join('|'));");
        assert_eq!(by_index, vec!["Cherry|false|Cherry"]);
        let default_flag = page_log(&mut browser, &rx, "var o = document.getElementById('o2'); o.defaultSelected = true; console.log([o.defaultSelected, document.getElementById('s').value].join('|'));");
        assert_eq!(default_flag, vec!["true|b"]);
    }

    #[tokio::test]
    async fn default_control_parts_paint_unless_appearance_is_none() {
        let html = r##"<html><body style="margin:0"><input id="file" type="file" style="margin:0"><progress id="p" value="0.5" max="1" style="margin:0;width:100px;height:10px"></progress><input id="r" type="range" value="25" style="margin:0;width:200px;height:16px"><input id="n" type="range" style="margin:0;width:200px;height:16px;appearance:none"></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: false }).unwrap();
        browser.load_html(html, "https://example.test/parts").await.unwrap();
        let items = browser.reflow().unwrap();
        let texts: Vec<String> = items.items().iter().filter_map(|i| match i {
            rendering::DisplayItem::Text { content, .. } => Some(content.to_string()),
            _ => None,
        }).collect();
        assert!(texts.iter().any(|t| t == "No file chosen"), "{texts:?}");
        let blue: Vec<(f32, f32)> = items.items().iter().filter_map(|i| match i {
            rendering::DisplayItem::RoundedBox { width, height, fill: Some(fill), .. } if fill.rgba() == (0, 117, 255, 255) => Some((*width, *height)),
            _ => None,
        }).collect();
        assert!(blue.iter().any(|(w, h)| (*w - 50.0).abs() < 0.5 && (*h - 6.0).abs() < 0.5), "half-filled progress: {blue:?}");
        assert!(blue.iter().any(|(w, h)| (*w - 16.0).abs() < 0.5 && (*h - 16.0).abs() < 0.5), "range thumb: {blue:?}");
        let thumbs = blue.iter().filter(|(w, h)| (*w - 16.0).abs() < 0.5 && (*h - 16.0).abs() < 0.5).count();
        assert_eq!(thumbs, 1, "only the default range has a thumb");
    }

    #[tokio::test]
    async fn a_field_scrolls_to_keep_its_caret_in_view() {
        let html = r##"<html><body style="margin:0"><input id="f" style="margin:0;width:60px;height:30px;padding:0;border:0;font-size:20px"></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/scroll").await.unwrap();
        let (x, y) = center_of(&mut browser, "f");
        browser.pointer_down_button(x, y, 0);
        browser.pointer_up_button(x, y, 0);
        let field = browser.page.as_ref().unwrap().layout.element_box(browser.caret_position().unwrap().0).unwrap();
        browser.text_input("abcdefghijklmnopqrstuvwxyz");
        let caret = browser.caret_rect().expect("the caret is shown");
        assert!(caret[0] >= field[0] - 0.5 && caret[0] <= field[0] + field[2] + 0.5, "caret {caret:?} within field {field:?}");
        let painted = browser.reflow().unwrap();
        let shifted = painted.items().iter().any(|i| matches!(i, rendering::DisplayItem::Text { content, x, .. } if content.starts_with("abcdefgh") && *x < 0.0));
        assert!(shifted, "the value is painted from a negative x, scrolled to the caret");
        browser.key_down("Home", "Home", super::Modifiers::default());
        let home = browser.caret_rect().expect("caret after Home");
        assert!((home[0] - field[0]).abs() < 1.0, "Home brings the caret back to the start: {home:?}");
    }

    #[tokio::test]
    async fn a_textarea_wraps_and_scrolls_to_keep_the_caret_visible() {
        let html = r##"<html><body style="margin:0"><textarea id="t" style="margin:0;width:90px;height:40px;padding:0;border:0;font-size:16px;line-height:20px"></textarea></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/wrap").await.unwrap();
        let (x, y) = center_of(&mut browser, "t");
        browser.pointer_down_button(x, y, 0);
        browser.pointer_up_button(x, y, 0);
        browser.text_input("one two three four five six seven eight nine ten eleven twelve thirteen fourteen");
        let painted = browser.reflow().unwrap();
        let lines = painted.text_runs().len();
        assert!(lines > 3, "the value wraps onto several lines: {lines}");
        let caret = browser.caret_rect().expect("the caret is shown");
        assert!(caret[1] >= -0.5 && caret[1] + caret[3] <= 40.5, "the caret's line is in view: {caret:?}");
        assert!(caret[0] <= 90.5, "the caret stays inside the width: {caret:?}");
        browser.key_down("Home", "Home", super::Modifiers { ctrl: true, ..Default::default() });
        let top = browser.caret_rect().expect("caret at the start");
        assert!(top[1] >= -0.5 && top[1] <= 40.0, "{top:?}");
    }

    #[tokio::test]
    async fn validation_messages_follow_the_language_and_a_submit_focuses_the_first_invalid_control() {
        let html = r##"<html><body><form id="f" action="/go"><input id="a" name="q" required><input id="b" type="email" value="nope"><button id="s" type="submit">Go</button></form></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/messages").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.set_language("en-US");
        assert_eq!(page_log(&mut browser, &rx, "console.log(document.getElementById('a').validationMessage + ' | ' + document.getElementById('b').validationMessage);"), vec!["Please fill out this field. | Please enter an email address."]);
        browser.set_language("ko-KR");
        assert_eq!(page_log(&mut browser, &rx, "console.log(document.getElementById('a').validationMessage + ' | ' + document.getElementById('b').validationMessage);"), vec!["이 입력란을 작성하세요. | 이메일 주소를 입력하세요."]);
        let id = page_log(&mut browser, &rx, "console.log('ID ' + document.getElementById('s').__celeris_node());");
        let submit: usize = id[0].trim_start_matches("ID ").parse().unwrap();
        browser.submit(submit);
        assert_eq!(page_log(&mut browser, &rx, "console.log('FOCUS ' + document.activeElement.id);"), vec!["FOCUS a"]);
    }

    #[tokio::test]
    async fn select_popup_options_say_which_are_disabled_and_their_group() {
        let html = r##"<html><body style="margin:0"><select id="s" style="width:120px;height:24px"><option>  Apple </option><optgroup label="Fruit" disabled><option>Banana</option></optgroup><option disabled>Cherry</option><optgroup label="Veg"><option>Kale</option></optgroup></select></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/select-info").await.unwrap();
        let (x, y) = center_of(&mut browser, "s");
        browser.pointer_down_button(x, y, 0);
        browser.pointer_up_button(x, y, 0);
        let popup = browser.take_page_requests().into_iter().find_map(|r| match r {
            super::PageRequest::SelectPopup { options, .. } => Some(options),
            _ => None,
        }).expect("popup");
        let shape: Vec<(String, bool, Option<String>)> = popup.iter().map(|o| (o.label.clone(), o.disabled, o.group.clone())).collect();
        assert_eq!(shape, vec![
            ("Apple".to_string(), false, None),
            ("Banana".to_string(), true, Some("Fruit".to_string())),
            ("Cherry".to_string(), true, None),
            ("Kale".to_string(), false, Some("Veg".to_string())),
        ]);
        assert!(browser.select_choose(3), "index 3 is Kale in the flattened list");
    }

    #[tokio::test]
    async fn a_break_opportunity_inside_a_word_adds_no_character() {
        let html = r##"<html><body style="margin:0;font-size:16px"><div id="w" style="width:20px;overflow-wrap:anywhere">Hello</div></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: false }).unwrap();
        browser.load_html(html, "https://example.test/space").await.unwrap();
        let items = browser.reflow().unwrap();
        let texts: Vec<String> = items.items().iter().filter_map(|i| match i {
            rendering::DisplayItem::Text { content, .. } => Some(content.to_string()),
            _ => None,
        }).collect();
        assert!(texts.iter().all(|t| !t.contains(' ')), "{texts:?}");
        assert!(texts.concat().contains("Hello") || texts.concat() == "Hello", "{texts:?}");
    }

    #[tokio::test]
    async fn break_word_only_splits_words_that_cannot_fit() {
        let html = r##"<html><body style="margin:0;font-size:16px"><div id="b" style="width:90px;overflow-wrap:break-word">tailored you</div><div id="a" style="width:90px;overflow-wrap:anywhere">tailored you</div></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: false }).unwrap();
        browser.load_html(html, "https://example.test/break-word").await.unwrap();
        let items = browser.reflow().unwrap();
        let texts: Vec<String> = items.items().iter().filter_map(|i| match i {
            rendering::DisplayItem::Text { content, .. } => Some(content.to_string()),
            _ => None,
        }).collect();
        assert!(texts.iter().any(|t| t == "you"), "break-word keeps a short word whole: {texts:?}");
        assert!(texts.iter().any(|t| t == "tailored"), "{texts:?}");
        assert!(!texts.iter().filter(|t| t.len() < 8).any(|t| t == "tailo"), "{texts:?}");
    }

    #[tokio::test]
    async fn transforms_map_hits_boxes_and_groups() {
        let html = r##"<html><body style="margin:0"><div id="r" style="position:absolute;left:0;top:0;width:100px;height:50px;transform:rotate(90deg)">r</div><div id="s" style="position:absolute;left:200px;top:0;width:50px;height:20px;transform:scale(2)">s</div></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/transform").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let ids = page_log(&mut browser, &rx, "console.log('IDS ' + document.getElementById('r').__celeris_node() + ' ' + document.getElementById('s').__celeris_node());");
        let mut parts = ids[0].trim_start_matches("IDS ").split(' ').map(|n| n.parse::<usize>().unwrap());
        let (rot, scaled) = (parts.next().unwrap(), parts.next().unwrap());
        let list = browser.reflow().unwrap();
        let pushes = list.items().iter().filter(|i| matches!(i, rendering::DisplayItem::PushTransform { .. })).count();
        let pops = list.items().iter().filter(|i| matches!(i, rendering::DisplayItem::PopTransform)).count();
        assert_eq!((pushes, pops), (2, 2), "one group per transformed box");
        // Rotated 90 degrees about its centre (50, 25): it spans x 25..75, y -25..75 (not 0..50 tall).
        assert_eq!(browser.page.as_ref().unwrap().layout.hit_test((50.0, 60.0)), Some(rot), "the rotated box is hit below its unrotated bottom");
        assert_ne!(browser.page.as_ref().unwrap().layout.hit_test((80.0, 25.0)), Some(rot), "the rotated box is not hit beside its rotated edge");
        // Scaled 2x about its centre (225, 10): window box -25 + 200 .. (x 175..275), y -10..30 for 50x20 at x 200.
        let b = browser.page.as_ref().unwrap().layout.element_box(scaled).unwrap();
        assert!((b[0] - 175.0).abs() < 0.5 && (b[2] - 100.0).abs() < 0.5 && (b[3] - 40.0).abs() < 0.5, "{b:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_request_carries_its_body_however_it_is_wrapped() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                std::thread::spawn(move || {
                    let mut got = Vec::new();
                    let mut buffer = [0; 4096];
                    while let Ok(n @ 1..) = stream.read(&mut buffer) {
                        got.extend_from_slice(&buffer[..n]);
                        let text = String::from_utf8_lossy(&got).to_string();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                        let length = head.lines().filter_map(|l| l.split_once(": ")).find(|(n, _)| n.eq_ignore_ascii_case("content-length"));
                        if body.len() < length.map_or(0, |(_, v)| v.trim().parse().unwrap()) {
                            continue;
                        }
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        return;
                    }
                });
            }
        });
        let html = format!("<script>
            var url = 'http://127.0.0.1:{port}/', bytes = new TextEncoder().encode('bytes');
            function post(body) {{ return new Request(url, {{ method: 'POST', body: body }}); }}
            function sent(name, promise) {{
                return promise.then(function (r) {{ return r.text(); }}).then(function (t) {{ console.log(name + ' ' + t); }}, function (e) {{ console.log(name + ' ' + e.name); }});
            }}
            (async function () {{
                var one = post(bytes);
                await sent('wrapped', fetch(new Request(one)));
                console.log(one.bodyUsed);
                await sent('again', fetch(one));
                var two = post('text'), three = two.clone();
                await sent('first', fetch(two, {{ headers: {{ a: 'b' }} }}));
                await sent('second', fetch(three));
                await sent('own', fetch(post('old'), {{ body: 'new' }}));
                await sent('stream', fetch(url, {{ method: 'POST', duplex: 'half', body: new Blob(['stream']).stream() }}));
                console.log(await new Response(new Blob(['x', 'y']).stream()).text(), await post('buffer').arrayBuffer().then(function (b) {{ return b.byteLength; }}));
                var r = new Response('both'), c = r.clone();
                r.body;
                console.log(await r.text(), await c.text(), r.headers.get('content-type'));
                var read = await post(bytes).body.getReader().read();
                console.log(read.value.length, 'done');
            }})();
        </script>");
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(&html, "http://example.test/page").await.unwrap();
        let mut logs: Vec<String> = Vec::new();
        for _ in 0..400 {
            browser.pump();
            logs.extend(rx.try_iter().map(|line| line.1));
            if logs.iter().any(|l| l.ends_with("done")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(logs, ["wrapped bytes", "true", "again TypeError", "first text", "second text", "own new", "stream stream", "xy 6", "both both text/plain;charset=UTF-8", "5 done"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_page_reads_another_origins_file_only_with_its_leave() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let _ = stream.read(&mut [0; 4096]);
                let body = "window.ran = 'ran'; window.fetch = null;";
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let html = format!("<script>
            var url = 'http://127.0.0.1:{port}/a.js';
            fetch(url).catch(function (e) {{ console.log('cors ' + e.name); }});
            fetch(url, {{ mode: 'no-cors' }}).then(function (r) {{
                console.log([r.type, r.status, r.url, r.body].join('|'));
                return r.text();
            }}).then(function (text) {{
                console.log('text [' + text + ']');
                var s = document.createElement('script');
                s.src = url;
                s.onload = function () {{ console.log(window.ran); again(); }};
                document.head.appendChild(s);
            }});
            function again() {{
                var s = document.createElement('script');
                s.src = url + '?2';
                s.onload = function () {{ console.log('without fetch'); }};
                document.head.appendChild(s);
                var t = document.createElement('script');
                t.crossOrigin = 'anonymous';
                t.setAttribute('crossorigin', 'anonymous');
                t.src = url + '?3';
                t.onerror = function () {{ console.log('refused'); }};
                document.head.appendChild(t);
            }}
            console.log(typeof window.__celeris_loader + typeof window.__celeris_take_loader);
        </script>");
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(&html, "http://example.test/page").await.unwrap();
        let mut logs: Vec<String> = Vec::new();
        for _ in 0..400 {
            browser.pump();
            logs.extend(rx.try_iter().map(|(_, m)| m));
            if logs.iter().any(|m| m == "refused") && logs.iter().any(|m| m == "without fetch") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        for line in ["undefinedundefined", "cors TypeError", "opaque|0||", "text []", "ran", "without fetch", "refused"] {
            assert!(logs.iter().any(|m| m == line), "no {line:?} in {logs:?}");
        }
    }

    #[tokio::test]
    async fn attributes_and_elements_have_namespaces() {
        let html = r##"<body><svg id="s"><g id="g"></g></svg><p id="p"></p><script>
          var SVG = 'http://www.w3.org/2000/svg', XLINK = 'http://www.w3.org/1999/xlink';
          var u = document.createElementNS(SVG, 'use');
          u.setAttributeNS(XLINK, 'xlink:href', '#a');
          console.log([u.namespaceURI === SVG, u.getAttributeNS(XLINK, 'href'), u.hasAttributeNS(null, 'href'), g.namespaceURI === SVG, p.namespaceURI].join(' '));
          u.removeAttributeNS(XLINK, 'href');
          console.log(u.getAttributeNames().length + ' ' + u.getAttributeNS(XLINK, 'href'));
        </script></body>"##.replace("g.namespaceURI", "document.getElementById('g').namespaceURI").replace("p.namespaceURI", "document.getElementById('p').namespaceURI");
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(&html, "https://example.test/ns").await.unwrap();
        let logs: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert_eq!(logs, ["true #a false true http://www.w3.org/1999/xhtml", "0 null"]);
    }

    #[tokio::test]
    async fn media_elements_answer_playback_as_stubs() {
        let html = r##"<html><body><video id="v"></video><audio id="a"></audio><script>
          var out = [];
          var v = document.getElementById('v');
          out.push('can=' + JSON.stringify([v.canPlayType('video/mp4'), v.canPlayType('video/x-foo'), new Audio().canPlayType('audio/mpeg')]));
          out.push('paused=' + v.paused + ' ready=' + v.readyState + ' vol=' + v.volume + ' muted=' + v.muted);
          v.volume = 0.5; v.muted = true; v.currentTime = 3;
          out.push('set=' + v.volume + ',' + v.muted + ',' + v.currentTime);
          var p = v.play();
          out.push('play=' + (p instanceof Promise) + ' paused=' + v.paused);
          v.addEventListener('playing', function () { out.push('playing'); console.log('MEDIA ' + out.join(' | ')); });
          window.__ok = true;
        </script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.set_viewport_size(800, 600);
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/media").await.unwrap();
        for _ in 0..5 { browser.pump(); }
        let logged: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(logged.iter().any(|m| m == "MEDIA can=[\"maybe\",\"\",\"probably\"] | paused=true ready=0 vol=1 muted=false | set=0.5,true,3 | play=true paused=false | playing"), "{logged:?}");
    }

    #[tokio::test]
    async fn attributes_map_is_cached_until_an_attribute_changes() {
        let html = r##"<html><body><div id="d" data-a="1" title="t"></div><script>
          var d = document.getElementById('d');
          var out = [];
          var first = d.attributes;
          out.push('same=' + (first === d.attributes));
          out.push('len=' + first.length + ' item=' + first.item(0).name + ' named=' + first.getNamedItem('title').value + ' idx=' + first[1].name);
          d.setAttribute('data-b', '2');
          var second = d.attributes;
          out.push('rebuilt=' + (first !== second) + ' len2=' + second.length + ' named2=' + second.getNamedItem('data-b').value);
          console.log('ATTR ' + out.join(' | '));
        </script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/attrs").await.unwrap();
        let logged: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(logged.iter().any(|m| m == "ATTR same=true | len=3 item=id named=t idx=data-a | rebuilt=true len2=4 named2=2"), "{logged:?}");
    }

    #[tokio::test]
    async fn child_lists_are_reused_until_the_tree_changes() {
        let html = r##"<html><body><ul id="u"><li>a</li></ul><script>
          var u = document.getElementById('u');
          var out = [];
          var first = u.children;
          out.push('same=' + (first === u.children) + ' n=' + first.length);
          var li = document.createElement('li');
          u.appendChild(li);
          out.push('after=' + u.children.length + ' changed=' + (first !== u.children) + ' nodes=' + u.childNodes.length);
          console.log('CHILD ' + out.join(' | '));
        </script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/children").await.unwrap();
        let logged: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(logged.iter().any(|m| m == "CHILD same=true n=1 | after=2 changed=true nodes=2"), "{logged:?}");
    }

    #[tokio::test]
    async fn cjk_text_breaks_between_characters_unless_keep_all() {
        let html = r##"<html><body style="margin:0;font-size:16px"><div id="a" style="width:60px">漢字漢字漢字漢字漢字漢字</div><div id="k" style="width:60px;word-break:keep-all">漢字漢字漢字漢字漢字漢字</div><div id="w" style="width:60px;overflow-wrap:anywhere">abcdefghijklmnopqrstuvwxyz</div></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: false }).unwrap();
        browser.load_html(html, "https://example.test/linebreak").await.unwrap();
        let list = browser.reflow().unwrap();
        let rows: Vec<usize> = ["a", "k", "w"].iter().map(|id| {
            let node = { let page = browser.page.as_ref().unwrap(); let root = page.root.borrow(); super::element_with_id(&root, id).map(|n| n.id()).unwrap() };
            let mut ys: Vec<i64> = list.text_runs().iter().filter(|r| r.node > 0 && text_node_under(&browser, r.node, node)).map(|r| r.y as i64).collect();
            ys.sort();
            ys.dedup();
            ys.len()
        }).collect();
        assert!(rows[0] >= 2, "CJK wraps between characters: {rows:?}");
        assert_eq!(rows[1], 1, "keep-all keeps the CJK run on one line (it overflows): {rows:?}");
        assert!(rows[2] >= 2, "overflow-wrap breaks the long word: {rows:?}");
    }

    fn text_node_under(browser: &super::Browser, text: usize, owner: usize) -> bool {
        let page = browser.page.as_ref().unwrap();
        let root = page.root.borrow();
        let Some(owner_node) = super::find_node(&root, owner) else { return false };
        fn contains(node: &crate::dom::Node, id: usize) -> bool {
            node.children().iter().any(|c| c.id() == id || contains(c, id))
        }
        contains(owner_node, text)
    }

    #[tokio::test]
    async fn a_checked_radio_is_a_round_mark_and_its_frame_is_round() {
        let html = r##"<html><body style="margin:0"><input id="r" type="radio" checked style="margin:0"><input id="c" type="checkbox" checked style="margin:0"></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: false }).unwrap();
        browser.load_html(html, "https://example.test/radio").await.unwrap();
        let items = browser.reflow().unwrap();
        let round_marks: Vec<f32> = items.items().iter().filter_map(|i| match i {
            rendering::DisplayItem::RoundedBox { width, radii, fill: Some(fill), .. } if fill.rgba() == (0, 117, 255, 255) => Some(radii[0] - *width / 2.0),
            _ => None,
        }).collect();
        assert_eq!(round_marks.len(), 3, "the radio's ring and dot, the checkbox's fill: {round_marks:?}");
        assert!(round_marks.iter().any(|d| d.abs() < 0.01), "the radio mark is a full circle: {round_marks:?}");
        let frames = items.items().iter().filter(|i| matches!(i, rendering::DisplayItem::RoundedBox { radii, width, .. } if (radii[0] - width / 2.0).abs() < 0.01)).count();
        assert!(frames >= 1, "the radio frame is a circle");
    }

    #[tokio::test]
    async fn animations_and_transitions_report_their_end_events() {
        let html = r##"<html><head><style>@keyframes fade { from { opacity: 0 } }</style></head><body><div id="a" style="animation: fade 0.05s; transition: opacity 0.05s">x</div><div id="t" style="transition: opacity 0.05s">y</div><script>
            var log = [];
            document.getElementById('a').addEventListener('animationstart', function (e) { log.push('start ' + e.animationName); });
            document.getElementById('a').addEventListener('animationend', function (e) { log.push('end ' + e.animationName); });
            document.getElementById('t').addEventListener('transitionend', function (e) { log.push('transition ' + e.propertyName); });
            window.__log = log;
        </script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/motion").await.unwrap();
        browser.reflow();
        browser.pump();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.evaluate_script("document.getElementById('t').style.opacity = '0.5';", "probe").unwrap();
        browser.reflow();
        std::thread::sleep(std::time::Duration::from_millis(120));
        for _ in 0..4 {
            browser.pump();
        }
        browser.evaluate_script("console.log(window.__log.join(','));", "probe").unwrap();
        let logged: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        let log = logged.last().cloned().unwrap_or_default();
        assert!(log.contains("start fade") && log.contains("end fade"), "{logged:?}");
        assert!(log.contains("transition opacity"), "{log}");
    }

    #[tokio::test]
    async fn light_dark_polyfill_backgrounds_paint() {
        let html = r##"<html><head><style>:root{--lightningcss-light:initial;--lightningcss-dark:;--c:var(--lightningcss-light, rgb(13,13,13)) var(--lightningcss-dark, rgb(255,255,255))}#b{margin:0;width:50px;height:20px;background:var(--c);background-color:var(--c)}</style></head><body style="margin:0"><button id="b" style="margin:0;border:0;padding:0;width:50px;height:20px">x</button></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: false }).unwrap();
        browser.load_html(html, "https://example.test/bgvar").await.unwrap();
        let items = browser.reflow().unwrap();
        let fills: Vec<(u8, u8, u8, u8)> = items.items().iter().filter_map(|i| match i {
            rendering::DisplayItem::Rectangle { color, .. } | rendering::DisplayItem::RoundedBox { fill: Some(color), .. } => Some(color.rgba()),
            _ => None,
        }).collect();
        assert!(fills.contains(&(13, 13, 13, 255)), "{fills:?}");
    }

    #[tokio::test]
    async fn light_dark_polyfill_variables_resolve_to_the_light_colour() {
        let html = r##"<html><head><style>:root{--lightningcss-light:initial;--lightningcss-dark:;--c:var(--lightningcss-light, rgb(13,13,13)) var(--lightningcss-dark, rgb(255,255,255))}body{color:var(--c)}</style></head><body><p id="p" style="margin:0">hi</p></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: false }).unwrap();
        browser.load_html(html, "https://example.test/var").await.unwrap();
        let items = browser.reflow().unwrap();
        let colours: Vec<(u8, u8, u8, u8)> = items.items().iter().filter_map(|i| match i {
            rendering::DisplayItem::Text { color, .. } => Some(color.rgba()),
            _ => None,
        }).collect();
        assert!(colours.iter().all(|c| *c == (13, 13, 13, 255)), "{colours:?}");
        assert!(!colours.is_empty());
    }

    #[tokio::test]
    async fn escaped_hash_not_selectors_apply() {
        let html = r##"<html><head><style>.x78:not(##):not(##){display:flex}.y{display:grid}</style></head><body><div id="d" class="x78"><span>a</span></div><div id="e" class="y">b</div></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/escape").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.evaluate_script("console.log('ESC ' + getComputedStyle(document.getElementById('d')).display + ' ' + getComputedStyle(document.getElementById('e')).display);", "probe").unwrap();
        let logged: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(logged.iter().any(|m| m == "ESC flex grid"), "{logged:?}");
    }

    #[tokio::test]
    async fn layer_theme_selectors_apply_to_the_root() {
        let html = r##"<html data-x="1"><head><link rel="modulepreload" href="/x.js" nonce="n"/><link rel="stylesheet" href="/y.css"/><style>@layer properties, theme;@layer theme {:root:not([data-theme]), [data-theme=""], [data-theme="light"] {--a: red;--b:blue}}</style></head><body><p id="p" style="margin:0;color:var(--a)">x</p></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/layer").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.evaluate_script("console.log('LAYER [' + getComputedStyle(document.documentElement).getPropertyValue('--a') + ']');", "probe").unwrap();
        let logged: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(logged.iter().any(|m| m == "LAYER [red]"), "{logged:?}");
    }

    #[tokio::test]
    async fn clicks_place_the_caret_and_double_clicks_select_words() {
        let html = r##"<html><body style="margin:0"><p id="p" style="margin:0;font-size:20px;width:300px">hello world</p><input id="f" value="abc def" style="margin:0"></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/click").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let (x, y) = center_of(&mut browser, "p");
        assert!(browser.hit_text(x, y).is_some(), "text under the centre of the paragraph at {x},{y}");
        browser.pointer_down_button(x, y, 0);
        browser.pointer_up_button(x, y, 0);
        let caret = page_log(&mut browser, &rx, "console.log('CARET ' + (window.__celeris_caret_node > 0) + ' ' + window.__celeris_caret_offset + ' [' + window.__celeris_selected_text + ']');");
        assert_eq!(caret.len(), 1);
        assert!(caret[0].starts_with("CARET false "), "{caret:?}");
        let (x2, y2) = center_of(&mut browser, "p");
        browser.pointer_down_clicks(x2, y2, 0, 2);
        browser.pointer_up_button(x2, y2, 0);
        let word = page_log(&mut browser, &rx, "console.log('WORD [' + window.__celeris_selected_text + ']');");
        assert!(word[0] == "WORD [hello]" || word[0] == "WORD [world]", "{word:?}");
        assert!(browser.hit_text(x2, y2).is_some());
        let highlighted = browser.reflow().unwrap().items().iter().any(|item| {
            matches!(item, rendering::DisplayItem::Rectangle { color, .. } if color.rgba() == (51, 144, 255, 110))
        });
        assert!(highlighted, "the selected word is painted with the selection colour");
        browser.pointer_down_button(x, y, 0);
        browser.pointer_up_button(x, y, 0);
        let caret_bar = browser.reflow().unwrap().items().iter().any(|item| {
            matches!(item, rendering::DisplayItem::Rectangle { width, color, .. } if *width == 1.5 && color.rgba() == (0, 0, 0, 255))
        });
        assert!(!caret_bar, "text that cannot be edited shows no caret");
        assert!(!browser.text_field_focused(), "the arrows and Space still scroll the page");
    }

    #[tokio::test]
    async fn the_caret_shows_only_where_text_can_be_typed() {
        let html = r##"<html><body style="margin:0"><p id="p" style="margin:0">some words</p><div id="e" contenteditable>edit me</div>
<p><input id="f" style="width:200px"> beside the field</p><p><input id="c" type="checkbox"></p>
<p id="n" style="user-select:none">menu item</p><button id="b">press</button><div id="gap" style="height:300px"></div></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/caret").await.unwrap();
        let mut press = |browser: &mut super::Browser, id: &str, clicks: u32| {
            let (x, y) = center_of(browser, id);
            browser.pointer_down_clicks(x, y, 0, clicks);
            browser.pointer_up_button(x, y, 0);
            let bar = browser.reflow().unwrap().items().iter().any(|item| {
                matches!(item, rendering::DisplayItem::Rectangle { width, color, .. } if *width == 1.5 && color.rgba() == (0, 0, 0, 255))
            });
            (bar, browser.text_field_focused(), browser.selected_text())
        };
        assert_eq!(press(&mut browser, "p", 1), (false, false, String::new()));
        assert_eq!(press(&mut browser, "e", 1), (true, true, String::new()), "an editable host takes a caret");
        assert!(press(&mut browser, "f", 1).1, "an empty field takes the caret, not the text beside it");
        assert!(!press(&mut browser, "c", 1).1, "a checkbox holds no text");
        let word = press(&mut browser, "p", 2).2;
        assert!(!word.is_empty());
        assert_eq!(press(&mut browser, "n", 2).2, word, "text that cannot be selected keeps the selection");
        assert_eq!(press(&mut browser, "b", 2).2, word, "so does a button");
        assert_eq!(press(&mut browser, "gap", 1).2, "", "a press on empty space ends the selection");
    }

    #[tokio::test]
    async fn many_timers_run_in_order_and_cleared_ones_do_not() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let html = r##"<html><body><script>
            var ran = [], ids = [];
            for (var i = 0; i < 300; i++) (function (n) { ids.push(setTimeout(function () { ran.push(n); }, (n * 7) % 50)); })(i);
            for (var k = 0; k < 300; k += 3) clearTimeout(k % 2 ? String(ids[k]) : ids[k]);
            var ticks = 0, every = setInterval(function () { ticks++; clearInterval(every); }, 60);
            setTimeout(function () {
                var sorted = ran.every(function (n, i) { return !i || (ran[i - 1] * 7) % 50 < (n * 7) % 50 || ((ran[i - 1] * 7) % 50 === (n * 7) % 50 && ran[i - 1] < n); });
                console.log('RAN ' + ran.length + ' ' + sorted + ' ' + ran.some(function (n) { return n % 3 === 0; }) + ' ' + ticks);
            }, 70);
        </script></body></html>"##;
        browser.load_html(html, "https://example.test/timers").await.unwrap();
        let seen: Vec<String> = rx.try_iter().map(|line| format!("{line:?}")).filter(|line| line.contains("RAN ")).collect();
        assert!(seen.len() == 1 && seen[0].contains("RAN 200 true false 1"), "{seen:?}");
    }

    #[tokio::test]
    async fn a_clipboard_request_is_taken_once() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body><input id=\"f\" value=\"abc\"></body></html>", "https://example.test/once").await.unwrap();
        browser.evaluate_script("var f = document.getElementById('f'); f.focus(); f.setSelectionRange(0, 3);", "probe").unwrap();
        browser.key_down("c", "KeyC", super::Modifiers { ctrl: true, ..Default::default() });
        assert_eq!(browser.take_clipboard_request(), Some(super::ClipboardRequest::Copy("abc".to_string())));
        assert_eq!(browser.take_clipboard_request(), None);
    }

    /// Loads a page and returns it with what its scripts log.
    async fn page_with_log(html: &str) -> (super::Browser, std::sync::mpsc::Receiver<(String, String)>) {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/pointer").await.unwrap();
        (browser, rx)
    }

    fn logged(rx: &std::sync::mpsc::Receiver<(String, String)>) -> Vec<String> {
        rx.try_iter().map(|(_, text)| text).collect()
    }

    #[tokio::test]
    async fn a_second_click_is_a_double_click_with_its_modifiers() {
        let (mut browser, rx) = page_with_log("<html><body><button id=b type=button>go</button><script>['click','dblclick'].forEach(function (t) { document.getElementById('b').addEventListener(t, function (e) { console.log(t, e.detail, e.ctrlKey, e.which, e.isTrusted, e instanceof UIEvent); }); });</script></body></html>").await;
        let (x, y) = center_of(&mut browser, "b");
        browser.pointer_down_clicks(x, y, 0, 1);
        browser.pointer_up(x, y);
        browser.set_pointer_modifiers(super::Modifiers { ctrl: true, ..Default::default() });
        browser.pointer_down_clicks(x, y, 0, 2);
        browser.pointer_up(x, y);
        assert_eq!(logged(&rx), ["click 1 false 1 true true", "click 2 true 1 true true", "dblclick 2 true 1 true true"]);
    }

    #[tokio::test]
    async fn a_captured_pointer_stays_with_its_element_past_the_window() {
        let (mut browser, rx) = page_with_log("<html><body style='margin:0'><div id=k style='width:40px;height:40px'></div><script>var k = document.getElementById('k');\
            k.onpointerdown = function (e) { k.setPointerCapture(e.pointerId); };\
            ['gotpointercapture','pointermove','pointerup','lostpointercapture'].forEach(function (t) { k.addEventListener(t, function (e) { console.log(t, e.clientX, e.buttons, e.movementX); }); });</script></body></html>").await;
        browser.pointer_down(10.0, 10.0);
        browser.pointer_move(30.0, 10.0);
        browser.pointer_move(5000.0, 10.0);
        browser.pointer_up(5000.0, 10.0);
        browser.pointer_move(300.0, 300.0);
        assert_eq!(logged(&rx), ["gotpointercapture 30 1 20", "pointermove 30 1 20", "pointermove 5000 1 4970", "pointerup 5000 0 0", "lostpointercapture 5000 0 0"]);
    }

    #[tokio::test]
    async fn a_release_below_the_window_clicks_nothing_there() {
        let (mut browser, rx) = page_with_log("<html><body style='margin:0'><div id=d style='height:3000px'></div><script>['mouseup','click'].forEach(function (t) { document.getElementById('d').addEventListener(t, function () { console.log(t); }); });</script></body></html>").await;
        browser.set_viewport_size(400, 200);
        browser.reflow();
        browser.pointer_down(10.0, 100.0);
        browser.pointer_up(10.0, 250.0);
        assert!(logged(&rx).is_empty());
    }

    #[tokio::test]
    async fn a_range_follows_the_pointer_and_the_arrow_keys() {
        let (mut browser, rx) = page_with_log("<html><body style='margin:0'><input id=r type=range min=0 max=10 step=0.5 value=0 style='margin:0;width:216px;height:16px;display:block'><script>var r = document.getElementById('r');\
            r.oninput = function () { console.log('input', r.value); }; r.onchange = function () { console.log('change', r.value); };</script></body></html>").await;
        browser.pointer_down(108.0, 8.0);
        browser.pointer_move(159.0, 200.0);
        browser.pointer_move(900.0, 8.0);
        browser.pointer_up(900.0, 8.0);
        browser.key_down("ArrowLeft", "ArrowLeft", Default::default());
        assert_eq!(logged(&rx), ["input 5", "input 7.5", "input 10", "change 10", "input 9.5", "change 9.5"]);
    }

    #[tokio::test]
    async fn a_dragged_element_is_dropped_and_clicks_nothing() {
        let (mut browser, rx) = page_with_log("<html><body style='margin:0'><a id=a href='/away' style='display:block;width:50px;height:50px'>link</a><div id=t style='width:50px;height:50px'></div><script>\
            ['dragstart','dragend','click'].forEach(function (t) { document.getElementById('a').addEventListener(t, function (e) { if (e.dataTransfer && t === 'dragstart') e.dataTransfer.setData('text', 'cargo'); console.log(t); }); });\
            var t = document.getElementById('t'); t.ondragover = function (e) { e.preventDefault(); }; t.ondrop = function (e) { console.log('drop', e.dataTransfer.getData('text/plain')); };</script></body></html>").await;
        browser.take_page_requests();
        browser.pointer_down(10.0, 10.0);
        browser.pointer_move(12.0, 20.0);
        browser.pointer_move(12.0, 70.0);
        browser.pointer_up(12.0, 70.0);
        assert_eq!(logged(&rx), ["dragstart", "drop cargo", "dragend"]);
        browser.pointer_down(10.0, 10.0);
        browser.pointer_move(10.0, 30.0);
        browser.pointer_up(10.0, 30.0);
        assert_eq!(logged(&rx), ["dragstart", "dragend"], "let go on itself, the link is not followed");
        assert!(browser.take_page_requests().is_empty());
        assert_eq!(browser.selected_text(), "", "a dragged link selects no text");
    }

    #[tokio::test]
    async fn a_checkbox_changes_before_its_click_and_back_when_prevented() {
        let (mut browser, rx) = page_with_log("<html><body><input id=c type=checkbox><script>var c = document.getElementById('c'), stop = false;\
            c.onclick = function (e) { console.log('click', c.checked); if (stop) e.preventDefault(); }; c.oninput = function () { console.log('input', c.checked); }; c.onchange = function () { console.log('change', c.checked); };</script></body></html>").await;
        let (x, y) = center_of(&mut browser, "c");
        browser.click(x, y).await;
        assert_eq!(logged(&rx), ["click true", "input true", "change true"]);
        browser.evaluate_script("stop = true;", "stop").unwrap();
        browser.click(x, y).await;
        browser.evaluate_script("console.log('left', c.checked); stop = false; c.click();", "script click").unwrap();
        assert_eq!(logged(&rx), ["click false", "left true", "click false", "input false", "change false"]);
    }

    #[tokio::test]
    async fn an_icon_in_a_submit_button_submits_with_that_button() {
        let (mut browser, rx) = page_with_log("<html><body><form id=f action='/go'><button id=b name=how value=icon><span id=i style='display:inline-block;width:20px;height:20px'></span></button></form><script>document.getElementById('f').onsubmit = function (e) { console.log(e.submitter && e.submitter.id); };</script></body></html>").await;
        browser.take_page_requests();
        let (x, y) = center_of(&mut browser, "i");
        browser.click(x, y).await;
        assert_eq!(logged(&rx), ["b"]);
        assert!(matches!(browser.take_page_requests().as_slice(), [super::PageRequest::Navigate { url, .. }] if url == "https://example.test/go?how=icon"));
    }

    #[tokio::test]
    async fn a_page_that_wraps_a_field_still_hears_what_is_typed() {
        // A framework notes script's own writes to `value` with a property on the field itself.
        let (mut browser, rx) = page_with_log("<html><body><textarea id=t></textarea><script>var t = document.getElementById('t'), noted = '', own = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');\
            Object.defineProperty(t, 'value', { configurable: true, get: function () { return own.get.call(this); }, set: function (v) { noted = v; own.set.call(this, v); } });\
            t.oninput = function () { console.log(t.value, t.value !== noted); }; t.focus();</script></body></html>").await;
        browser.key_down("a", "KeyA", Default::default());
        assert_eq!(logged(&rx), ["a true"]);
    }

    #[tokio::test]
    async fn a_preventing_pointerdown_quiets_the_mouse_until_the_release() {
        let (mut browser, rx) = page_with_log("<html><body style='margin:0'><div id=d style='height:50px'>x</div><script>var d = document.getElementById('d'); d.onpointerdown = function (e) { e.preventDefault(); };\
            ['mousedown','mousemove','mouseup','click'].forEach(function (t) { d.addEventListener(t, function () { console.log(t); }); });</script></body></html>").await;
        browser.pointer_down(5.0, 5.0);
        browser.pointer_move(6.0, 5.0);
        browser.pointer_up(6.0, 5.0);
        browser.pointer_move(7.0, 5.0);
        assert_eq!(logged(&rx), ["click", "mousemove"]);
    }

    #[tokio::test]
    async fn a_selection_dragged_below_the_window_scrolls_the_page() {
        let lines: String = (0..100).map(|i| format!("<p>line {i}</p>")).collect();
        let (mut browser, _rx) = page_with_log(&format!("<html><body style='margin:0'>{lines}</body></html>")).await;
        browser.set_viewport_size(400, 200);
        browser.reflow();
        let y = (0..100).map(|i| i as f32).find(|y| browser.hit_text(2.0, *y).is_some()).unwrap() + 4.0;
        browser.pointer_down(1.0, y);
        browser.pointer_move(30.0, 260.0);
        browser.pump();
        browser.pump();
        assert!(browser.scroll_offset().1 > 20.0, "{:?}", browser.scroll_offset());
        assert!(browser.selected_text().starts_with("line 0"));
        let at = browser.scroll_offset();
        browser.pointer_up(30.0, 260.0 + at.1);
        browser.pump();
        assert_eq!(browser.scroll_offset(), at, "it stops with the release");
    }

    #[tokio::test]
    async fn moving_after_a_click_selects_nothing_and_a_held_drag_selects() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body><p id=\"p\">hello world</p></body></html>", "https://example.test/drag").await.unwrap();
        let (x, y) = center_of(&mut browser, "p");
        let start = (0..200).map(|i| i as f32).find(|x| browser.hit_text(*x, y).is_some()).unwrap();
        browser.pointer_down_button(start + 1.0, y, 0);
        browser.pointer_up_button(start + 1.0, y, 0);
        browser.pointer_move(start + 60.0, y);
        assert_eq!(browser.selected_text(), "", "the button is up");
        browser.pointer_down_button(start + 1.0, y, 0);
        browser.pointer_move(start + 3.0, y);
        assert!(!browser.is_dragging(), "a small move is still a click");
        browser.pointer_move(start + 60.0, y);
        assert!(browser.is_dragging());
        browser.pointer_up_button(start + 60.0, y, 0);
        assert!(!browser.is_dragging());
        let selected = browser.selected_text();
        assert!(!selected.is_empty(), "a held drag selects ({x})");
        browser.pointer_move(start + 5.0, y);
        assert_eq!(browser.selected_text(), selected, "the selection stays after the release");
    }

    #[tokio::test]
    async fn arrows_select_copy_and_cut_in_fields_and_editable_text() {
        let html = r##"<html><body><input id="f" value="abc def"><div id="e" contenteditable="true">a<b>b</b>c</div></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/keys").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.evaluate_script("document.getElementById('f').focus(); document.getElementById('f').setSelectionRange(0, 0);", "probe").unwrap();
        let shift = super::Modifiers { shift: true, ..Default::default() };
        browser.key_down("ArrowRight", "ArrowRight", shift);
        browser.key_down("ArrowRight", "ArrowRight", shift);
        assert_eq!(browser.selected_text(), "ab");
        let ctrl = super::Modifiers { ctrl: true, ..Default::default() };
        browser.key_down("c", "KeyC", ctrl);
        assert_eq!(browser.take_clipboard_request(), Some(super::ClipboardRequest::Copy("ab".to_string())));
        browser.key_down("a", "KeyA", ctrl);
        browser.key_down("x", "KeyX", ctrl);
        assert_eq!(browser.take_clipboard_request(), Some(super::ClipboardRequest::Cut("abc def".to_string())));
        let value = page_log(&mut browser, &rx, "console.log('VAL [' + document.getElementById('f').value + ']');");
        assert_eq!(value, ["VAL []"]);
        browser.evaluate_script("var t = document.getElementById('e').lastChild; var sel = window.getSelection(); var r = document.createRange(); r.setStart(t, 0); r.collapse(true); sel.removeAllRanges(); sel.addRange(r); document.getElementById('e').focus();", "probe").unwrap();
        browser.key_down("Backspace", "Backspace", super::Modifiers::default());
        let text = page_log(&mut browser, &rx, "console.log('EDIT ' + document.getElementById('e').textContent);");
        assert_eq!(text, ["EDIT ac"], "Backspace at the start of a text node removes the previous node's last character");
    }

    #[tokio::test]
    async fn query_lists_have_item() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body><p id=\"a\"></p><p id=\"b\"></p></body></html>", "https://example.test/item").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "var all = document.querySelectorAll('p'); console.log('ITEM ' + all.item(1).id + ' ' + all.item(5) + ' ' + document.getElementsByTagName('p').item(0).id);");
        assert_eq!(seen, ["ITEM b null a"], "item() returns the entry or null");
    }

    #[tokio::test]
    async fn new_event_targets_honour_abort_signals() {
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html("<html><body></body></html>", "https://example.test/signal").await.unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "var c = new AbortController(); var t = new EventTarget(); var hits = 0; t.addEventListener('x', function () { hits++; }, { signal: c.signal }); t.dispatchEvent(new Event('x')); c.abort(); t.dispatchEvent(new Event('x')); var d = new AbortController(); d.abort(); t.addEventListener('y', function () { hits += 10; }, { signal: d.signal }); t.dispatchEvent(new Event('y')); console.log('HITS ' + hits + ' ' + (t instanceof EventTarget));");
        assert_eq!(seen, ["HITS 1 true"]);
    }

    #[tokio::test]
    async fn zoom_scales_layout_hits_and_the_device_pixel_ratio() {
        let html = r##"<html><body style="margin:0"><div id="box" style="width:100px;height:50px"></div>
<script>window.__viewport = [window.innerWidth, window.devicePixelRatio];</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.set_viewport_size(800, 600);
        browser.load_html(html, "https://example.test/zoom").await.unwrap();
        let box_width = |browser: &super::Browser| {
            let page = browser.page.as_ref().unwrap();
            let root = page.root.borrow();
            let node = super::element_with_id(&root, "box").unwrap().id();
            drop(root);
            page.layout.element_box(node).unwrap()[2]
        };
        assert_eq!(box_width(&browser), 100.0);

        browser.set_zoom(2.0);
        assert_eq!(browser.zoom(), 2.0);
        assert_eq!(box_width(&browser), 200.0, "boxes come back in window pixels");
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let seen = page_log(&mut browser, &rx, "console.log('ZOOM ' + window.devicePixelRatio + ' ' + window.innerWidth);");
        assert_eq!(seen, ["ZOOM 2 400"], "the page sees the zoom as its pixel ratio and a half-size CSS viewport");
        // The 200px box covers window x 0..200, so a point at x=150 is on it.
        let (x, y) = (150.0, 25.0);
        assert!(browser.page.as_ref().unwrap().layout.hit_test((x, y)).is_some(), "hits use window pixels");
        browser.set_zoom(1.0);
        assert_eq!(box_width(&browser), 100.0);
    }

    #[tokio::test]
    async fn a_hover_lays_the_page_out_only_when_a_rule_follows_it() {
        let html = r##"<style>.menu:hover .item { width: 50px } p:not(.x:active) { margin: 0 } div { height: 20px }</style>
<div id="plain">a</div><div class="menu" id="menu"><div class="item" id="item">b</div></div>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/").await.unwrap();
        browser.reflow().unwrap();
        let (plain, item) = (center_of(&mut browser, "plain"), center_of(&mut browser, "item"));
        browser.pointer_move(plain.0, plain.1);
        assert!(!browser.page.as_ref().unwrap().layout.is_dirty(), "no rule follows a hover of the plain block");
        browser.pointer_move(item.0, item.1);
        assert!(browser.page.as_ref().unwrap().layout.is_dirty(), "the menu's rule follows it");
    }

    #[tokio::test]
    async fn hover_focus_and_wheel_reach_the_cascade_and_the_document() {
        let html = r##"<html><head><style>
#h { width: 100px; height: 20px }
#h:hover { width: 200px }
#i { width: 100px; height: 20px }
#i:focus { width: 180px; min-width: 180px }
#np { width: 100px; height: 20px }
#tall { height: 3000px }
</style></head><body>
<div id="h">Hover</div>
<input id="i">
<div id="np">No wheel</div>
<div id="tall"></div>
<script>
document.addEventListener('wheel', function (e) { if (e.target.id === 'np') e.preventDefault(); });
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.load_html(html, "https://example.test/interaction").await.unwrap();
        let width_of = |browser: &super::Browser, id: &str| -> f32 {
            let page = browser.page.as_ref().unwrap();
            let root = page.root.borrow();
            let node = super::element_with_id(&root, id).unwrap().id();
            drop(root);
            page.layout.element_box(node).unwrap()[2]
        };

        assert_eq!(width_of(&browser, "h"), 100.0);
        let (x, y) = center_of(&mut browser, "h");
        browser.pointer_move(x, y);
        browser.reflow().unwrap();
        assert_eq!(width_of(&browser, "h"), 200.0, ":hover while the pointer is over it");
        browser.pointer_move(-5.0, -5.0);
        browser.reflow().unwrap();
        assert_eq!(width_of(&browser, "h"), 100.0, ":hover ends when the pointer leaves");

        let unfocused = width_of(&browser, "i");
        click_element(&mut browser, "i").await;
        browser.reflow().unwrap();
        assert_ne!(width_of(&browser, "i"), unfocused, ":focus after a click on the input");

        let (x, y) = center_of(&mut browser, "np");
        assert!(browser.wheel(x, y, 0.0, 50.0).prevented, "a prevented wheel reports prevented");
        assert_eq!(browser.scroll_offset().1, 0.0);
        let (x, y) = center_of(&mut browser, "h");
        assert!(browser.wheel(x, y, 0.0, 50.0).scrolled, "an unprevented wheel scrolls the document");
        assert_eq!(browser.scroll_offset().1, 50.0);
    }

    #[tokio::test]
    async fn handlers_written_in_the_markup_run_and_can_be_read() {
        let (mut browser, rx) = page_with_log(r#"<html><body onload="console.log('loaded', this === window, event.type)">
<form id=f><input id=n name=n value=7 onclick="console.log(id, value, n.value, title, this === n); return false"><b id=x onclick="console.log('x')"></b></form>
<script>document.title = 'doc';</script></body></html>"#).await;
        assert_eq!(logged(&rx), ["loaded true load"]);
        let read = page_log(&mut browser, &rx, "var n = document.getElementById('n'), x = document.getElementById('x'); n.click(); x.click(); console.log(typeof x.onclick, typeof document.body.onload, document.body.onload === window.onload, x.onfocus); \
x.onclick = null; x.click(); document.body.onresize = function () { console.log('resized', this === window); }; window.dispatchEvent(new Event('resize')); console.log(typeof window.onresize);");
        assert_eq!(read, ["n 7 7  true", "x", "function function true null", "resized true", "function"]);
    }

    #[tokio::test]
    async fn what_a_script_writes_goes_in_behind_it() {
        let (mut browser, rx) = page_with_log(r#"<html><head><script>document.write('<meta name=m content=1><scr' + 'ipt>console.log("in head", document.currentScript.parentNode.tagName)</scr' + 'ipt>')</script></head><body><p id=a></p><script id=s>
document.write('<ul id=u><li>one');
document.write('<li>two</ul>', '<b>bold</b>');
document.writeln('<i>i</i><scr' + 'ipt>window.late = document.getElementById("z") ? "whole" : ""; console.log("written")</scr' + 'ipt>');
document.write('<table id=t><tr><td>c</table>');
console.log(document.getElementById('u').children.length, document.getElementById('t').rows ? 'rows' : '');
</script><p id=z></p><script>console.log('next', window.late);
console.log(Array.prototype.map.call(document.body.children, function (c) { return c.tagName; }).join());</script></body></html>"#).await;
        let logs = logged(&rx);
        assert_eq!(logs[0], "in head HEAD");
        assert!(logs[1].starts_with('2'), "{logs:?}");
        assert_eq!(logs[2..], ["written", "next whole", "P,SCRIPT,UL,B,I,SCRIPT,TABLE,P,SCRIPT"]);
        let after = page_log(&mut browser, &rx, "var d = document.implementation.createHTMLDocument(''); d.open(); d.write('<title>T</title><p>x'); d.close(); console.log(d.title, d.body.innerHTML); \
document.open(); document.write('<h1 id=n>new</h1>'); document.close(); console.log(document.body.innerHTML, document.getElementById('a'));");
        assert_eq!(after, ["T <p>x</p>", "<h1 id=\"n\">new</h1> null"]);
        assert!(texts(browser.reflow().unwrap().items()).contains(&"new".to_string()));
    }

    #[tokio::test]
    async fn elements_have_the_members_of_their_interfaces() {
        let (mut browser, rx) = page_with_log(r#"<html><head><meta name=csrf content=tok http-equiv=x></head><body><table id=t><tfoot><tr><td>f</table>
<form id=f><label id=l for=n>N</label><input id=n type=NUMBER min=1 max=10 step=3 value=2><input id=p><select id=s><option>a<option>b</select><button id=b>B</button></form>
<a id=a href=/x rel="noopener me" download=file.txt>go</a><progress id=g max=4 value=1></progress></body></html>"#).await;
        let mut ask = |script: &str| page_log(&mut browser, &rx, &format!("var $ = function (id) {{ return document.getElementById(id); }}; {script}")).join("|");
        assert_eq!(ask("var m = document.querySelector('meta'); console.log(m.content, m.httpEquiv, m.media === '');"), "tok x true");
        assert_eq!(ask("console.log($('n').type, $('p').type, $('b').type, $('s').type, $('p').maxLength, $('p').files, document.createElement('input').size, $('f').method, $('f').enctype);"),
            "number text submit select-one -1 null 20 get application/x-www-form-urlencoded");
        assert_eq!(ask("$('n').stepUp(); console.log($('n').value); $('n').stepUp(9); console.log($('n').value, $('n').valueAsNumber); $('n').stepDown(); console.log($('n').value);"), "4|10 10|7");
        assert_eq!(ask("var d = document.createElement('input'); d.type = 'date'; d.valueAsDate = new Date(86400000); console.log(d.value, d.valueAsNumber);"), "1970-01-02 86400000");
        assert_eq!(ask("console.log($('l').control.id, $('n').labels.length, $('n').labels[0].id, $('l').form.id);"), "n 1 l f");
        assert_eq!(ask("var o = new Option('c', 'z'); $('s').add(o, 0); console.log($('s').options.length, o.index, $('s').item(1).text); $('s').remove(0); console.log($('s').options.length, o.parentNode);"), "3 0 a|2 null");
        assert_eq!(ask("var t = $('t'); var r = t.insertRow(0); r.insertCell().textContent = 'x'; r.insertCell(0); console.log(t.rows.length, r.cells.length, r.rowIndex, t.tBodies.length, t.tFoot.rows.length, r.cells[1].cellIndex, r.parentNode.tagName);"), "2 2 0 0 2 1 TFOOT");
        assert_eq!(ask("t = $('t'); t.createTBody().insertRow(); t.createCaption(); t.createTHead(); console.log(Array.prototype.map.call(t.children, function (c) { return c.tagName; }).join()); t.deleteRow(-1); try { t.deleteRow(9); } catch (e) { console.log(e.name, e.INDEX_SIZE_ERR); }"),
            "CAPTION,THEAD,TFOOT,TBODY|IndexSizeError 1");
        assert_eq!(ask("var a = $('a'); a.relList.add('nofollow'); a.relList.remove('me'); console.log(a.rel, a.relList.contains('noopener'), a.relList.length, a.download, a.text, document.createElement('link').relList.supports('preload'));"), "noopener nofollow true 2 file.txt go true");
        assert_eq!(ask("var c = document.createElement('script'); console.log(c.async); c.async = false; console.log(c.async, c.hasAttribute('async')); c.async = true; console.log(c.hasAttribute('async'), c.defer, c.crossOrigin);"), "true|false false|true false null");
        assert_eq!(ask("console.log($('g').position, $('a').ariaLabel, ($('a').ariaLabel = 'q', $('a').getAttribute('aria-label')), document.createElement('img').loading);"), "0.25 null q eager");
    }

    #[tokio::test]
    async fn a_modal_dialog_is_shown_in_the_middle_and_closed_by_its_form_or_escape() {
        let (mut browser, rx) = page_with_log("<html><body style='margin:0'><p style='height:50px'>page</p><dialog id=d style='padding:0;border:0;width:200px;height:100px'><form method=dialog><button id=y value=yes>Y</button></form></dialog></body></html>").await;
        let open = "var d = document.getElementById('d'); d.onclose = function () { console.log('closed', d.returnValue); }; d.oncancel = function () { console.log('cancel'); }; d.showModal(); var r = d.getBoundingClientRect(); console.log(r.width, r.height, r.left === (innerWidth - 200) / 2, r.top === (innerHeight - 100) / 2, document.activeElement.id);";
        assert_eq!(page_log(&mut browser, &rx, open), ["200 100 true true y"]);
        browser.evaluate_script("document.getElementById('y').click();", "t").unwrap();
        browser.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
        browser.pump();
        assert_eq!(logged(&rx), ["closed yes"]);
        assert_eq!(page_log(&mut browser, &rx, "d.showModal(); console.log(d.open);"), ["true"]);
        browser.key_down("Escape", "Escape", Default::default());
        std::thread::sleep(std::time::Duration::from_millis(5));
        browser.pump();
        assert_eq!(logged(&rx), ["cancel", "closed yes"]);
        assert!(!texts(browser.reflow().unwrap().items()).contains(&"Y".to_string()));
    }

    #[tokio::test]
    async fn elements_are_found_by_name_on_the_window_and_on_forms() {
        let (mut browser, rx) = page_with_log("<html><body><form name=login id=lf><input name=user value=u><input type=radio name=r value=1><input type=radio name=r value=2></form><div id=box></div><img name=pic></body></html>").await;
        let read = page_log(&mut browser, &rx, "console.log(box.id, typeof box, window.box === box, 'box' in window, typeof nothing, window.nothing); \
console.log(document.login.user.value, login.r.length, document.forms.login === document.login, login.elements.user.name, document.pic.tagName); \
var late = document.createElement('p'); console.log(window.later); late.id = 'later'; document.body.appendChild(late); console.log(later === late); late.remove(); console.log(window.later); \
document.body.insertAdjacentHTML('beforeend', '<i id=made></i>'); console.log(made.tagName); box = 5; console.log(box, window.box); (function () { console.log(typeof made); })();");
        assert_eq!(read, ["box object true true undefined undefined", "u 2 true user IMG", "undefined", "true", "undefined", "I", "5 5", "object"]);
    }

    #[tokio::test]
    async fn setting_location_goes_there() {
        let (mut browser, rx) = page_with_log("<html></html>").await;
        for (script, to) in [
            ("window.location = '/a';", "https://example.test/a"),
            ("location = 'b?x=1';", "https://example.test/b?x=1"),
            ("document.location = 'https://b.test/';", "https://b.test/"),
            ("(function () { 'use strict'; window['location'] = '/d'; })();", "https://example.test/d"),
            ("top.location = '/e';", "https://example.test/e"),
        ] {
            browser.evaluate_script(script, "probe").unwrap();
            let requests = browser.take_page_requests();
            assert!(requests.iter().any(|r| matches!(r, super::PageRequest::Navigate { url, .. } if url == to)), "{script} {requests:?}");
        }
        assert_eq!(page_log(&mut browser, &rx, "console.log(typeof location, location === window.location, document.location === location);"), ["object true true"]);
    }

    #[tokio::test]
    async fn the_document_scrolls_with_scroll_to_scroll_by_into_view_and_fragments() {
        let html = r##"<html><body style="margin:0">
<div style="height:2000px">top</div>
<div id="target" style="height:50px">T</div>
<div style="height:3000px"></div>
<script>
console.log('start ' + window.scrollY + ' ' + window.pageYOffset);
</script></body></html>"##;
        let mut browser = super::Browser::new(super::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.set_viewport_size(800, 600);
        browser.load_html(html, "https://example.test/page").await.unwrap();
        let messages = |rx: &std::sync::mpsc::Receiver<(String, String)>| rx.try_iter().map(|(_, m)| m).collect::<Vec<_>>();
        let started = messages(&rx);
        assert!(started.contains(&"start 0 0".to_string()), "{started:?}");

        browser.evaluate_script("window.scrollTo(0, 300); console.log('to ' + window.scrollY);", "probe").unwrap();
        assert_eq!(browser.scroll_offset(), (0.0, 300.0));
        browser.evaluate_script("window.scrollBy(0, 50); console.log('by ' + window.scrollY);", "probe").unwrap();
        let after_by = messages(&rx);
        assert!(after_by.contains(&"to 300".to_string()), "{after_by:?}");
        assert!(after_by.contains(&"by 350".to_string()), "{after_by:?}");

        browser.evaluate_script("document.getElementById('target').scrollIntoView(); console.log('into ' + window.scrollY);", "probe").unwrap();
        assert!(messages(&rx).contains(&"into 2000".to_string()));
        assert_eq!(browser.scroll_offset().1, 2000.0);

        browser.scroll_to(0.0, 99999.0);
        assert!(browser.scroll_offset().1 < 99999.0, "scrolling clamps to the page");

        browser.evaluate_script("var changes = 0; onhashchange = function () { changes++; }; location.hash = 'target'; location.hash = '#target'; location = location.href; console.log(location.hash, scrollY); location.href = '#'; console.log('[' + location.hash + ']', scrollY, location.href); setTimeout(function () { console.log(changes); }, 5);", "probe").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        browser.pump();
        assert_eq!(messages(&rx), ["#target 2000", "[] 0 https://example.test/page#", "2"]);
        assert!(!browser.take_page_requests().iter().any(|r| matches!(r, super::PageRequest::Navigate { .. })), "a fragment never loads the page again");

        browser.load_html(html, "https://example.test/page#target").await.unwrap();
        assert_eq!(browser.scroll_offset().1, 2000.0, "a fragment opens at its element");
    }

    #[tokio::test]
    async fn computed_style_reports_declared_and_inherited_values() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><head><style>#a { color: red; display: inline-block; width: 50px }</style></head><body><div id='a'><span id='b'>x</span></div><div id='c'>y</div></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "var a = getComputedStyle(document.getElementById('a')); var b = getComputedStyle(document.getElementById('b')); var c = getComputedStyle(document.getElementById('c')); \
             console.log('cs ' + a.color + ' ' + a.display + ' ' + a.width + ' ' + b.color + ' ' + c.color + ' ' + c.display);",
            "computed.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"cs rgb(255, 0, 0) inline-block 50px rgb(255, 0, 0) rgb(0, 0, 0) block".to_string()), "{lines:?}");
    }

    #[tokio::test]
    async fn geometry_reads_after_a_mutation_see_the_new_layout() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><body style='margin:0'><div id='box'><div style='height:30px'></div></div></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "var b = document.getElementById('box'); var before = b.offsetHeight; \
             var p = document.createElement('div'); p.style.height = '25px'; b.appendChild(p); \
             console.log('flush ' + before + ' ' + b.offsetHeight);",
            "flush.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"flush 30 55".to_string()), "{lines:?}");
    }

    #[tokio::test]
    async fn hidden_and_pointer_inert_elements_still_have_boxes() {
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(
            "<html><body style='margin:0'><p id='hidden' style='visibility:hidden;height:30px'>a</p><p id='inert' style='pointer-events:none;height:20px'>b</p><p id='gone' style='display:none;height:50px'>c</p></body></html>",
            "https://example.test/",
        ).await.unwrap();
        browser.evaluate_script(
            "console.log('boxes ' + document.getElementById('hidden').offsetHeight + ' ' + document.getElementById('inert').offsetHeight + ' ' + document.getElementById('gone').offsetHeight);",
            "boxes.js",
        ).unwrap();
        let lines: Vec<String> = rx.try_iter().map(|(_, m)| m).collect();
        assert!(lines.contains(&"boxes 30 20 0".to_string()), "{lines:?}");
    }

    #[tokio::test]
    async fn reflow_retains_the_page_without_refetching_or_replaying_scripts() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut request = [0; 4096];
            stream.read(&mut request).unwrap();
            let body = format!("<html><head><style>p {{color:red;font-size:20px}}</style></head><body><script>console.log('once');</script><p>{}</p></body></html>", "word ".repeat(60));
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: cfg!(feature = "liora"),
        }).unwrap();
        assert!(browser.reflow().is_none());
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.set_viewport_size(200, 600);
        let (narrow, _) = browser.load_url(&format!("http://{address}/")).await.unwrap();
        server.join().unwrap(); // The server no longer exists during reflow.
        let lines = |list: &crate::rendering::DisplayList| list.items().iter().filter(|item| matches!(item, crate::rendering::DisplayItem::Text {..})).count();
        browser.set_viewport_size(1000, 600);
        let wide = browser.reflow().unwrap();
        assert!(lines(&wide) < lines(&narrow));
        browser.set_viewport_size(200, 600);
        assert_eq!(lines(&browser.reflow().unwrap()), lines(&narrow));
        assert!(wide.items().iter().any(|item| matches!(item, crate::rendering::DisplayItem::Text {color, style, ..} if color.rgba() == (255,0,0,255) && style.size == 20.0)));
        #[cfg(feature = "liora")]
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [("log".to_string(), "once".to_string())]);
        #[cfg(not(feature = "liora"))]
        drop(rx);
    }

    #[cfg(feature = "liora")]
    #[tokio::test]
    async fn runaway_script_reports_error_and_still_builds_styled_page() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut request = [0; 4096];
            stream.read(&mut request).unwrap();
            let body = "<html><head><style>p { font-size: 32px; line-height: 2; color: red }</style></head><body><script>while (true) {}</script><script>console.log('continued');</script><p>Visible</p></body></html>";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let mut browser = super::Browser::new(super::BrowserConfig {
            headless: true, debug: false, enable_javascript: true,
        }).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        let (list, _) = browser.load_url(&format!("http://{address}/")).await.unwrap();
        server.join().unwrap();
        let messages: Vec<_> = rx.try_iter().collect();
        assert!(messages.iter().any(|(level, message)| level == "error" && message.contains("inline script") && message.contains("execution cancelled")));
        assert!(messages.iter().any(|(level, message)| level == "log" && message == "continued"));
        assert!(list.items().iter().any(|item| matches!(item,
            crate::rendering::DisplayItem::Text { content, color, style, .. }
            if content == "Visible" && color.rgba() == (255, 0, 0, 255)
                && style.size == 32.0 && style.line_height == 64.0
        )));
    }

    use super::*;

    #[test]
    fn scripts_are_listed_in_document_order() {
        let html = r#"<html><head><script src="lib.js"></script><script>use(lib)</script>
<script type="application/ld+json">{}</script><script defer src="late.js"></script></head>
<body><script async src="a.js"></script><script>if (a < b) go()</script></body></html>"#;
        let dom = crate::html::parser::Parser::new(html.to_string()).parse();
        let scripts = page_scripts(dom.root().expect("root"));
        let listed: Vec<(String, bool)> = scripts
            .iter()
            .map(|script| match script {
                PageScript::External { src, deferred, .. } => (src.clone(), *deferred),
                PageScript::Inline { source, .. } => (format!("inline: {source}"), false),
                PageScript::Module { src, source, .. } => (format!("module: {}", src.clone().or(source.clone()).unwrap_or_default()), true),
            })
            .collect();
        let expected = [
            ("lib.js", false),
            ("inline: use(lib)", false),
            ("late.js", true),
            ("a.js", true),
            ("inline: if (a < b) go()", false),
        ];
        assert_eq!(listed, expected.map(|(text, deferred)| (text.to_string(), deferred)));
        let ids: std::collections::HashSet<usize> = scripts
            .iter()
            .map(|script| match script {
                PageScript::External { node, .. } | PageScript::Inline { node, .. } | PageScript::Module { node, .. } => *node,
            })
            .collect();
        assert_eq!(ids.len(), scripts.len(), "each script names its own element");
    }
}

fn find_node(node: &dom::Node, id: usize) -> Option<&dom::Node> {
    if node.id() == id {
        return Some(node);
    }
    node.children().iter().find_map(|child| find_node(child, id))
}

fn find_node_mut(node: &mut dom::Node, id: usize) -> Option<&mut dom::Node> {
    if node.id() == id {
        return Some(node);
    }
    node.children_mut().iter_mut().find_map(|child| find_node_mut(child, id))
}

/// Controls a `<label>` can name.
fn is_labelable(node: &dom::Node) -> bool {
    let Some(tag) = node.tag_name() else { return false };
    match tag.to_ascii_lowercase().as_str() {
        "input" => !node.get_attribute("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
        "select" | "textarea" | "button" => true,
        _ => false,
    }
}

/// What relative URLs of a document at `address` resolve against: its first `<base href>`, if any.
fn document_base(root: &dom::Node, address: &str) -> String {
    fn href(node: &dom::Node) -> Option<&str> {
        if node.is_element("base") && let Some(href) = node.get_attribute("href") {
            return Some(href);
        }
        node.children().iter().filter(|child| !child.is_element("body")).find_map(href)
    }
    href(root)
        .and_then(|href| url::Url::parse_with_base(href.trim(), url::Url::parse(address).ok().as_ref()).ok())
        .map_or_else(|| address.to_string(), |url| url.to_string())
}

/// The element whose `id` attribute is `id`.
fn element_with_id<'a>(node: &'a dom::Node, id: &str) -> Option<&'a dom::Node> {
    if node.tag_name().is_some() && node.get_attribute("id") == Some(id) {
        return Some(node);
    }
    node.children().iter().find_map(|child| element_with_id(child, id))
}

/// The first control inside `node`, in document order.
fn first_labelable(node: &dom::Node) -> Option<&dom::Node> {
    node.children().iter().find_map(|child| if is_labelable(child) { Some(child) } else { first_labelable(child) })
}

/// The `<form>` around `id`.
/// The id of `id`'s parent element in `node`'s tree.
/// The cursor a control shows when the page does not set one.
fn default_cursor(root: &dom::Node, id: usize) -> Option<&'static str> {
    fn find(node: &dom::Node, id: usize) -> Option<&dom::Node> {
        if node.id() == id {
            return Some(node);
        }
        node.children().iter().find_map(|child| find(child, id))
    }
    let node = find(root, id)?;
    if node.is_element("a") && node.get_attribute("href").is_some() {
        return Some("pointer");
    }
    if node.is_element("button") || node.is_element("select") {
        return Some("pointer");
    }
    if node.is_element("textarea") || (node.is_element("input") && node.get_attribute("type").is_none_or(|t| t == "text")) {
        return Some("text");
    }
    None
}

fn parent_of(node: &dom::Node, id: usize) -> Option<usize> {
    fn walk(node: &dom::Node, id: usize) -> Option<Option<usize>> {
        if node.children().iter().any(|child| child.id() == id) {
            return Some(Some(node.id()));
        }
        node.children().iter().find_map(|child| walk(child, id))
    }
    walk(node, id).flatten()
}

fn uncheck_radios(node: &mut dom::Node, group: &str) {
    if node.is_element("input")
        && node.get_attribute("type").is_some_and(|t| t.eq_ignore_ascii_case("radio"))
        && node.get_attribute("name") == Some(group)
    {
        node.remove_attribute("checked");
    }
    for child in node.children_mut() {
        uncheck_radios(child, group);
    }
}

