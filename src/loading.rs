//! Loading a page in steps, so that the page shows and takes input while its scripts and frames
//! still arrive.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::error::Error;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use crate::networking::Uri;
use crate::prefetch::Prefetch;
use crate::{Browser, Page, PageScript, dom, import_map, networking, page_scripts, rendering, script};

/// A frame's document on its way: its `<iframe>`, and its browser with what it shows.
type FrameLoad = Pin<Box<dyn Future<Output = (usize, Option<(Browser, rendering::DisplayList)>)>>>;

/// What is left to do of a page's load.
pub struct Loading {
    pub(crate) root: Rc<RefCell<dom::Node>>,
    pub(crate) layout: Rc<rendering::LayoutService>,
    pub(crate) url: String,
    pub(crate) base_url: String,
    pub(crate) base_uri: Option<Uri>,
    pub(crate) prefetch: Prefetch,
    /// The scripts of the document still to run, in order.
    pub(crate) scripts: VecDeque<PageScript>,
    pub(crate) stage: Stage,
    pub(crate) frames: Vec<FrameLoad>,
    loaded: Vec<(usize, Browser, rendering::DisplayList)>,
    /// When to look again for inserted scripts. Kept here, as a wait may be dropped and begun again.
    look_at: tokio::time::Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Scripts,
    /// The document's scripts ran; frames and inserted scripts may still be on their way.
    Rest,
}

/// How soon to look again for inserted scripts that have come.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(20);

impl Loading {
    /// The page's address, after redirects.
    pub fn url(&self) -> &str {
        &self.url
    }

    pub(crate) fn new(root: Rc<RefCell<dom::Node>>, layout: Rc<rendering::LayoutService>, url: String, base_url: String, base_uri: Option<Uri>, prefetch: Prefetch, scripting: bool) -> Self {
        let (now, later): (Vec<_>, Vec<_>) = if scripting { page_scripts(&root.borrow()).into_iter().partition(|s| !s.deferred()) } else { Default::default() };
        let scripts = now.into_iter().chain(later).collect();
        Self { root, layout, url, base_url, base_uri, prefetch, scripts, stage: Stage::Scripts, frames: Vec::new(), loaded: Vec::new(), look_at: tokio::time::Instant::now() }
    }

    /// Waits until `Browser::load_step` has something to do. Dropping the wait loses nothing.
    pub async fn ready(&mut self) {
        if self.stage == Stage::Scripts {
            match (self.scripts.front(), &self.base_uri) {
                (Some(PageScript::External { src, .. }), Some(base)) => {
                    if let Ok(url) = base.resolve_reference(src) {
                        self.prefetch.wait(&url).await;
                    }
                }
                (Some(PageScript::Module { src, source, .. }), Some(base)) => {
                    let map = import_map::ImportMap::of(&self.root.borrow(), base);
                    let entry = match src {
                        Some(src) => base.resolve_reference(src).ok().map(|url| (url, None)),
                        None => source.clone().map(|source| (base.to_string(), Some(source))),
                    };
                    if let Some((url, source)) = entry {
                        self.prefetch.wait_for_modules(url, source, &map).await;
                    }
                }
                _ => {}
            }
            return;
        }
        if self.frames.is_empty() {
            return tokio::time::sleep_until(self.look_at).await;
        }
        let frames = &mut self.frames;
        let come = std::future::poll_fn(|context| {
            for i in 0..frames.len() {
                if let std::task::Poll::Ready(done) = frames[i].as_mut().poll(context) {
                    drop(frames.swap_remove(i));
                    return std::task::Poll::Ready(done);
                }
            }
            std::task::Poll::Pending
        });
        if let Ok((node, Some((browser, list)))) = tokio::time::timeout_at(self.look_at, come).await {
            self.loaded.push((node, browser, list));
        }
    }
}

impl Browser {
    /// Starts loading `url`: when this returns the page is laid out and takes input, and
    /// `load_step` does the rest.
    pub async fn begin_url(&mut self, url: &str) -> Result<Loading, Box<dyn Error>> {
        self.begin_from(url, None).await
    }

    /// As `begin_url`, sending `post` when a form asked for the page.
    pub async fn begin_from(&mut self, url: &str, post: Option<&crate::FormPost>) -> Result<Loading, Box<dyn Error>> {
        let fetched = self.networking.manager.fetch_document(url, post).await?;
        self.begin_html(&networking::document_text(&fetched.response, &fetched.url), &fetched.url).await
    }

    /// As `begin_url`, for a document at hand.
    pub async fn begin_html(&mut self, source: &str, url: &str) -> Result<Loading, Box<dyn Error>> {
        let loading = self.begin(source, url).await?;
        self.script.run_host_call("window.__celeris_live_load = true;");
        self.scroll_to_fragment(&loading);
        self.show_page(&loading);
        self.queue_favicon();
        Ok(loading)
    }

    /// Runs the next script that has come, or puts in a frame that has. Returns whether the page
    /// may have changed, or `None` once everything is loaded.
    pub async fn load_step(&mut self, loading: &mut Loading) -> Option<bool> {
        if loading.stage == Stage::Scripts {
            if let Some(script) = loading.scripts.pop_front() {
                self.import_map = loading.base_uri.as_ref().map(|base| import_map::ImportMap::of(&loading.root.borrow(), base)).unwrap_or_default();
                self.run_page_script(script, loading.base_uri.as_ref(), &mut loading.prefetch).await;
                for script in self.written_scripts(&loading.root).into_iter().rev() {
                    loading.scripts.push_front(script);
                }
                return Some(true);
            }
            if self.config.enable_javascript {
                self.script.run_host_call(script::INTERACTIVE);
            }
            loading.stage = Stage::Rest;
            for (node, child, url) in self.new_frames() {
                loading.frames.push(Box::pin(load_frame(node, child, url, None)));
            }
            return Some(true);
        }
        let mut changed = false;
        for (node, browser, list) in loading.loaded.drain(..) {
            if let Some(page) = self.page.as_mut() {
                page.layout.frames.borrow_mut().insert(node, std::sync::Arc::new(list));
                page.layout.mark_dirty();
                page.child_frames.insert(node, browser);
                changed = true;
            }
        }
        if !loading.frames.is_empty() || self.config.enable_javascript && self.script_number("__celeris_inserted_left()") > 0 {
            loading.look_at = tokio::time::Instant::now() + LOOK_AGAIN;
            return Some(changed);
        }
        if self.config.enable_javascript {
            self.script.run_host_call(script::COMPLETE);
        }
        None
    }

    /// The scripts that the script which just ran wrote into the page: they run before the next one.
    pub(crate) fn written_scripts(&mut self, root: &Rc<std::cell::RefCell<crate::dom::Node>>) -> Vec<crate::PageScript> {
        let mut nodes = Vec::new();
        while let node @ 1.. = self.script_number("__celeris_next_written()") {
            nodes.push(node);
        }
        if nodes.is_empty() {
            return Vec::new();
        }
        let mut scripts = crate::page_scripts(&root.borrow());
        scripts.retain(|script| nodes.contains(&script.node()));
        scripts
    }

    fn script_number(&mut self, expression: &str) -> usize {
        self.script.run_host_call(&format!("__celeris_number = {expression};"));
        self.script.host_number("__celeris_number")
    }

    /// A URL with a fragment opens at the element of that id.
    pub(crate) fn scroll_to_fragment(&self, loading: &Loading) {
        let fragment = crate::url::Url::parse(&loading.url).ok().and_then(|u| u.fragment().map(str::to_string));
        if let Some(fragment) = fragment.filter(|f| !f.is_empty()) {
            let target = crate::element_with_id(&loading.root.borrow(), &fragment).map(|n| n.id());
            if let Some([_, top, _, _]) = target.and_then(|id| loading.layout.element_box(id)) {
                loading.layout.set_scroll(0.0, top);
            }
        }
    }

    /// Makes the loading document the page that is shown and used.
    pub(crate) fn show_page(&mut self, loading: &Loading) {
        self.page = Some(Page {
            root: Rc::clone(&loading.root),
            base_url: loading.base_url.clone(),
            url: loading.url.clone(),
            images: Default::default(),
            fonts: Default::default(),
            told: (0, (0.0, 0.0)),
            requests: Vec::new(),
            layout: Rc::clone(&loading.layout),
            child_frames: std::collections::HashMap::new(),
            frame_links: Vec::new(),
        });
    }
}

/// Loads one frame's document with its pictures.
pub(crate) async fn load_frame(node: usize, mut child: Browser, url: String, post: Option<crate::FormPost>) -> (usize, Option<(Browser, rendering::DisplayList)>) {
    match Box::pin(child.load_from(&url, post.as_ref())).await {
        Ok((list, _)) => {
            let list = if child.load_images().await { child.reflow().unwrap_or(list) } else { list };
            (node, Some((child, list)))
        }
        Err(e) => {
            log::warn!(target: "browser", "Frame {url} did not load: {e}");
            (node, None)
        }
    }
}
