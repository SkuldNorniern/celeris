//! What the user does over an iframe goes to the document shown in it. The embedder talks to the
//! page only; the calls here pass an event on to the frame's own browser, in its coordinates.

use crate::{Browser, PageRequest, rendering};

impl Browser {
    /// Runs `act` on the document of the frame at `node` with the page point as a point of that
    /// document, then paints the frame again if it changed. `None` when `node` shows no document.
    pub(crate) fn in_frame<R>(&mut self, node: usize, (x, y): (f32, f32), act: impl FnOnce(&mut Browser, f32, f32) -> R) -> Option<R> {
        let page = self.page.as_mut()?;
        let mut child = page.child_frames.remove(&node)?;
        let at = page.layout.painted_region(node).map_or((0.0, 0.0), |region| (region.x, region.y));
        let before = child.drawn();
        let scroll = child.scroll_offset();
        let result = act(&mut child, x - at.0 + scroll.0, y - at.1 + scroll.1);
        let changed = child.drawn() != before || child.scroll_offset() != scroll || child.is_dragging();
        let list = if changed { child.frame_list() } else { None };
        let mut popup = false;
        let requests = child.take_page_requests();
        let Some(page) = self.page.as_mut() else { return Some(result) };
        for request in requests {
            match request {
                PageRequest::OpenTab { .. } => page.requests.push(request),
                PageRequest::Submit { new_tab: true, .. } => page.requests.push(request),
                PageRequest::Navigate { url, .. } => page.frame_links.push((node, url, None)),
                PageRequest::Submit { url, post, .. } => page.frame_links.push((node, url, Some(post))),
                PageRequest::SelectPopup { options, selected, rect: [left, top, width, height] } => {
                    let scroll = child.scroll_offset();
                    let rect = [left + at.0 - scroll.0, top + at.1 - scroll.1, width, height];
                    page.requests.push(PageRequest::SelectPopup { options, selected, rect });
                    popup = true;
                }
                _ => {}
            }
        }
        if let Some(list) = list {
            page.layout.frames.borrow_mut().insert(node, std::sync::Arc::new(list));
            page.layout.mark_dirty();
        }
        page.child_frames.insert(node, child);
        if popup {
            self.select_frame = Some(node);
        }
        Some(result)
    }

    /// The frame that has the keyboard, when the page has one.
    pub(crate) fn in_focused_frame<R>(&mut self, act: impl FnOnce(&mut Browser) -> R) -> Option<R> {
        let node = self.focus_frame?;
        self.in_frame(node, (0.0, 0.0), |child, _, _| act(child))
    }

    pub(crate) fn focused_frame(&self) -> Option<&Browser> {
        self.page.as_ref()?.child_frames.get(&self.focus_frame?)
    }

    /// The frame painted at a point of the page.
    pub(crate) fn frame_under(&self, point: (f32, f32)) -> Option<usize> {
        let page = self.page.as_ref()?;
        if page.child_frames.is_empty() {
            return None;
        }
        page.layout.painted_hit(point).filter(|node| page.child_frames.contains_key(node))
    }

    /// The document as the page that embeds it paints it: from its scroll offset on.
    pub(crate) fn frame_list(&mut self) -> Option<rendering::DisplayList> {
        let y = self.scroll_offset().1;
        self.reflow().map(|list| list.scrolled(y))
    }

    /// What tells whether the document looks different: its layout, or that it has none, and its
    /// caret and selection.
    fn drawn(&self) -> (Option<u64>, Option<(usize, usize)>, String) {
        let layout = self.page.as_ref().and_then(|page| page.layout.layout_number());
        (layout, self.caret_position(), self.selected_text())
    }

    /// Loads what the links the user followed inside frames lead to, each in its own frame.
    pub async fn follow_frame_links(&mut self) {
        let links = self.page.as_mut().map(|page| std::mem::take(&mut page.frame_links)).unwrap_or_default();
        for (node, url, post) in links {
            let Some(child) = self.page.as_mut().and_then(|page| page.child_frames.remove(&node)) else { continue };
            let (node, loaded) = crate::loading::load_frame(node, child, url, post).await;
            if let (Some((child, list)), Some(page)) = (loaded, self.page.as_mut()) {
                page.layout.frames.borrow_mut().insert(node, std::sync::Arc::new(list));
                page.layout.mark_dirty();
                page.child_frames.insert(node, child);
            }
        }
    }

    /// Whether the page changed since it was last laid out, so it is due to be painted.
    pub fn needs_paint(&self) -> bool {
        self.page.as_ref().is_some_and(|page| page.layout.layout_number().is_none())
    }
}
