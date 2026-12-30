//! A page's images: which file each `<img>` uses, fetching them in the background, and
//! the `load` and `error` events that follow.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::css::style::{Media, media_matches};
use crate::dom::Node;
use crate::networking;
use crate::rendering::{LayoutService, flow, vector};

const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Images fetched at once.
const PARALLEL: usize = 8;
/// Arrived images wait this long for others, so a burst costs one layout.
const BATCH: Duration = Duration::from_millis(100);
/// A `loading=lazy` image is fetched once it is within this many viewports of the view.
const LAZY_REACH: f32 = 1.5;

/// A source with its file, and whether scripts may read that.
type Fetched = (String, Option<(Arc<[u8]>, bool)>);

/// The images one page has asked for.
pub(crate) struct Images {
    tx: tokio::sync::mpsc::UnboundedSender<Fetched>,
    rx: tokio::sync::mpsc::UnboundedReceiver<Fetched>,
    gate: Arc<tokio::sync::Semaphore>,
    asked: HashSet<String>,
    failed: HashSet<String>,
    outstanding: usize,
    arrived: Vec<Fetched>,
    /// The source each `<img>` was last seen with, whose event is due or was sent.
    known: HashMap<usize, String>,
    waiting: Vec<(usize, String)>,
    applied: Instant,
    /// The page changed or scrolled since images were last looked for.
    pub(crate) scan_due: bool,
}

impl Default for Images {
    fn default() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            tx,
            rx,
            gate: Arc::new(tokio::sync::Semaphore::new(PARALLEL)),
            asked: HashSet::new(),
            failed: HashSet::new(),
            outstanding: 0,
            arrived: Vec::new(),
            known: HashMap::new(),
            waiting: Vec::new(),
            applied: Instant::now(),
            scan_due: true,
        }
    }
}

impl Images {
    /// Looks for images that have not been asked for and starts fetching them. With `all`, lazy
    /// ones far from the view too.
    pub(crate) fn scan(&mut self, layout: &LayoutService, base: &str, manager: &Arc<networking::NetworkManager>, all: bool) {
        self.scan_due = false;
        let media = layout.media();
        let (mut elements, mut sprites) = (Vec::new(), Vec::new());
        {
            let root = layout.root.borrow();
            let picks = flow::picked_sources(&root, &media);
            collect(&root, &picks, &mut elements, &mut sprites);
        }
        // Images scripts made and set, which may not be in the page (yet).
        elements.extend(layout.image_changes.borrow_mut().drain(..).map(|(node, source, open)| (node, source, false, open)));
        let view = layout.scroll().1 + media.height * (1.0 + LAZY_REACH);
        let mut wanted = Vec::new();
        let mut open = HashSet::new();
        for (node, source, lazy, readable) in elements {
            if lazy && !all && !self.asked.contains(&source) && layout.element_box(node).is_some_and(|[_, y, ..]| y > view) {
                continue;
            }
            if self.known.get(&node) != Some(&source) {
                self.known.insert(node, source.clone());
                self.waiting.push((node, source.clone()));
            }
            if readable {
                open.insert(source.clone());
            }
            wanted.push(source);
        }
        wanted.extend(layout.missing_pictures());
        let base = networking::Uri::parse(base).ok();
        // Only the page's own origin may hold what `<use>` names.
        sprites.retain(|source| base.as_ref().is_some_and(|base| base.resolve_reference(source).ok().and_then(|url| networking::Uri::parse(&url).ok()).is_some_and(|url| url.origin() == base.origin())));
        wanted.extend(sprites);
        for source in wanted {
            if layout.images.borrow().contains_key(&source) || !self.asked.insert(source.clone()) {
                continue;
            }
            self.outstanding += 1;
            if source.starts_with("data:") {
                let bytes = crate::data_url(&source).map(|bytes| (bytes.into(), true));
                let _ = self.tx.send((source, bytes));
                continue;
            }
            let url = base.as_ref().and_then(|b| b.resolve_reference(&source).ok());
            let (Some(url), Ok(runtime)) = (url, tokio::runtime::Handle::try_current()) else {
                let _ = self.tx.send((source, None));
                continue;
            };
            let (tx, gate, manager) = (self.tx.clone(), Arc::clone(&self.gate), Arc::clone(manager));
            let origin = base.as_ref().map(|base| base.origin()).unwrap_or_default();
            let open = open.contains(&source) && !of_origin(&url, &origin);
            runtime.spawn(async move {
                let _turn = gate.acquire().await;
                // One the page may read is asked for as such. Without that leave it is only shown.
                if open && let Ok(bytes) = manager.fetch_font(&url, &origin).await && bytes.len() <= MAX_IMAGE_BYTES {
                    let _ = tx.send((source, Some((bytes.into(), true))));
                    return;
                }
                let bytes = match manager.fetch_at(&url).await {
                    Ok(networking::Fetched { response, url, .. }) if response.status.code < 400 && response.body.len() <= MAX_IMAGE_BYTES => Some((response.body.into(), of_origin(&url, &origin))),
                    Ok(networking::Fetched { response, .. }) => {
                        log::warn!(target: "browser", "Image {url} not used: status {}, {} bytes", response.status.code, response.body.len());
                        None
                    }
                    Err(e) => {
                        log::warn!(target: "browser", "Image {url} failed: {e}");
                        None
                    }
                };
                let _ = tx.send((source, bytes));
            });
        }
    }

    /// Waits for the next image to arrive. False when none is on its way.
    pub(crate) async fn wait(&mut self) -> bool {
        if self.outstanding == 0 {
            return false;
        }
        match self.rx.recv().await {
            Some(image) => {
                self.outstanding -= 1;
                self.arrived.push(image);
                true
            }
            None => false,
        }
    }

    /// Hands the arrived images to the layout. Returns whether the page looks different now, and
    /// the elements whose image loaded (true) or failed (false). Without `now`, a burst is waited for.
    pub(crate) fn apply(&mut self, layout: &LayoutService, now: bool) -> (bool, Vec<(usize, bool)>) {
        while let Ok(image) = self.rx.try_recv() {
            self.outstanding -= 1;
            self.arrived.push(image);
        }
        let mut changed = false;
        if !self.arrived.is_empty() && (now || self.outstanding == 0 || self.applied.elapsed() >= BATCH) {
            self.applied = Instant::now();
            for (source, data) in self.arrived.drain(..) {
                match data.and_then(|(data, readable)| crate::image::probe(&data).map(|size| (size, data, readable))) {
                    Some(((width, height), data, readable)) => {
                        layout.images.borrow_mut().insert(source, flow::LoadedImage { width: width as f32, height: height as f32, data, readable });
                    }
                    None => {
                        self.failed.insert(source);
                    }
                }
                changed = true;
            }
            layout.mark_dirty();
        }
        let mut events = Vec::new();
        if !self.waiting.is_empty() {
            let images = layout.images.borrow();
            let (known, failed) = (&self.known, &self.failed);
            self.waiting.retain(|(node, source)| {
                // A newer source replaced this one: its own event comes.
                if known.get(node) != Some(source) {
                    return false;
                }
                let loaded = images.contains_key(source);
                if loaded || failed.contains(source) {
                    events.push((*node, loaded));
                    return false;
                }
                true
            });
        }
        (changed, events)
    }
}

fn of_origin(url: &str, origin: &str) -> bool {
    networking::Uri::parse(url).is_ok_and(|url| url.origin() == origin)
}

/// Every `<img>` and image button: its node, source, whether it loads lazily and whether it is
/// asked for so that scripts may read it (`crossorigin`). `sprites` gets
/// the files that `<use>` elements name.
fn collect(node: &Node, picks: &HashMap<usize, String>, out: &mut Vec<(usize, String, bool, bool)>, sprites: &mut Vec<String>) {
    if node.is_element("template") {
        return;
    }
    let is_input = node.is_element("input") && node.get_attribute("type").is_some_and(|t| t.eq_ignore_ascii_case("image"));
    if (node.is_element("img") || is_input)
        && let Some(source) = picks.get(&node.id()).cloned().or_else(|| flow::image_source(node))
    {
        let lazy = node.get_attribute("loading").is_some_and(|l| l.eq_ignore_ascii_case("lazy"));
        let open = node.get_attribute("crossorigin").is_some_and(|how| !how.eq_ignore_ascii_case("use-credentials"));
        out.push((node.id(), source, lazy, open));
    }
    if node.is_element("use")
        && let Some((file, _)) = vector::target(node).filter(|(file, _)| !file.is_empty())
        && !sprites.iter().any(|known| known == file)
    {
        sprites.push(file.to_string());
    }
    for child in node.children() {
        collect(child, picks, out, sprites);
    }
}

/// The candidates of a `srcset`: each address with its descriptor (`2x`, `640w` or none).
fn candidates(srcset: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = srcset.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    while !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let address = &rest[..end];
        rest = rest[end..].trim_start();
        // An address ending in a comma has no descriptor.
        let descriptor = if address.ends_with(',') {
            ""
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            let descriptor = rest[..end].trim();
            rest = &rest[end..];
            descriptor
        };
        out.push((address.trim_end_matches(','), descriptor));
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    }
    out
}

/// The best candidate of a `srcset` for one device pixel per CSS pixel: the smallest that is
/// large enough, or else the largest.
pub(crate) fn pick<'a>(srcset: &'a str, sizes: Option<&str>, src: Option<&'a str>, media: &Media) -> Option<&'a str> {
    let list = candidates(srcset);
    let by_width = list.iter().any(|(_, d)| d.ends_with('w'));
    let slot = if by_width { slot_width(sizes.unwrap_or("100vw"), media) } else { 1.0 };
    let value = |descriptor: &str| -> Option<f32> {
        match (by_width, descriptor) {
            (true, d) => d.strip_suffix('w')?.trim().parse().ok(),
            (false, "") => Some(1.0),
            (false, d) => d.strip_suffix('x')?.trim().parse().ok(),
        }
    };
    let mut scored: Vec<(f32, &str)> = list.into_iter().filter_map(|(address, d)| Some((value(d)?, address))).filter(|(_, a)| !a.is_empty()).collect();
    if !by_width && let Some(src) = src {
        scored.push((1.0, src));
    }
    let enough = scored.iter().filter(|(v, _)| *v >= slot).min_by(|a, b| a.0.total_cmp(&b.0));
    enough.or_else(|| scored.iter().max_by(|a, b| a.0.total_cmp(&b.0))).map(|(_, address)| *address)
}

/// The width a `sizes` attribute gives the image.
fn slot_width(sizes: &str, media: &Media) -> f32 {
    let mut depth = 0;
    let entries = sizes.split(|c: char| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        c == ',' && depth == 0
    });
    for entry in entries {
        let entry = entry.trim();
        // The length is the last word, or the last function call.
        let mut depth = 0;
        let split = entry
            .char_indices()
            .rev()
            .find(|(_, c)| {
                match c {
                    ')' => depth += 1,
                    '(' => depth -= 1,
                    _ => {}
                }
                depth == 0 && c.is_whitespace()
            })
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        let (condition, length) = entry.split_at(split);
        if !media_matches(condition, media) {
            continue;
        }
        if let Some(px) = crate::rendering::computed::length_text(length, media.width, media.height) {
            return px;
        }
    }
    media.width
}

/// Whether the engine can decode a `<source type>`.
pub(crate) fn supported(mime: Option<&str>) -> bool {
    let Some(mime) = mime.map(|m| m.trim().to_ascii_lowercase()).filter(|m| !m.is_empty()) else { return true };
    matches!(mime.split(';').next().unwrap_or("").trim(), "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp" | "image/svg+xml" | "image/bmp" | "image/x-icon" | "image/vnd.microsoft.icon")
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: Media = Media { width: 1000.0, height: 800.0, dark: false };

    #[test]
    fn a_srcset_gives_the_smallest_large_enough_file() {
        assert_eq!(pick("a.jpg 1x, b.jpg 2x", None, Some("s.jpg"), &WIDE), Some("a.jpg"));
        assert_eq!(pick("b.jpg 2x", None, Some("s.jpg"), &WIDE), Some("s.jpg"));
        assert_eq!(pick("a.jpg 320w, b.jpg 640w,c.jpg 1280w", Some("(max-width: 600px) 100vw, 50vw"), None, &WIDE), Some("b.jpg"));
        assert_eq!(pick("a.jpg 320w, b.jpg 640w", None, None, &WIDE), Some("b.jpg"));
        assert_eq!(pick("https://x.test/w_1,h_2/a.jpg 1x, b.jpg 2x", None, None, &WIDE), Some("https://x.test/w_1,h_2/a.jpg"));
        assert_eq!(pick("a.jpg 300w, b.jpg 900w", Some("calc(100vw - 200px)"), None, &WIDE), Some("b.jpg"));
    }
}
