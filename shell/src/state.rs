use aurea::{KeyCode, WindowEvent};

use crate::lang::Lang;
use crate::loader::Outcome;
use crate::view;
use celeris::rendering::DisplayList;

const MAX_LOGS: usize = 500;
const WHEEL_STEP: f32 = 48.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn from_console(level: &str) -> Self {
        match level {
            "error" => Self::Error,
            "warn" => Self::Warn,
            "debug" => Self::Debug,
            _ => Self::Info,
        }
    }
}

/// A page load the worker should run.
pub struct Navigation {
    pub url: String,
    pub generation: u64,
    pub viewport: (u32, u32),
}

pub enum PageState {
    Blank,
    Loading,
    Ready(DisplayList),
    Failed(String),
}

/// Everything the window shows; the draw callback and the event handler
/// both work from this.
pub struct Shared {
    pub lang: Lang,
    pub address: String,
    /// Ctrl+L asked for the address field; the UI takes it from here.
    pub wants_address: bool,
    pub page: PageState,
    pub current_url: String,
    pub scroll: f32,
    pub content_height: f32,
    pub size: (f32, f32),
    pub dev_open: bool,
    pub logs: Vec<(LogLevel, String)>,
    pub console: Vec<(LogLevel, String)>,
    history: Vec<String>,
    position: usize,
    generation: u64,
    pending: Option<Navigation>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            lang: Lang::detect(),
            address: String::new(),
            wants_address: false,
            page: PageState::Blank,
            current_url: String::new(),
            scroll: 0.0,
            content_height: 0.0,
            size: (1200.0, 800.0),
            dev_open: false,
            logs: Vec::new(),
            console: Vec::new(),
            history: Vec::new(),
            position: 0,
            generation: 0,
            pending: None,
        }
    }
}

impl Shared {
    pub fn can_go_back(&self) -> bool {
        self.position > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.position + 1 < self.history.len()
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.page, PageState::Loading)
    }

    pub fn log(&mut self, level: LogLevel, message: String) {
        if self.logs.len() >= MAX_LOGS {
            self.logs.remove(0);
        }
        self.logs.push((level, message));
    }

    /// Starts loading `raw` and returns the request for the worker.
    /// `record` adds it to history; back/forward/reload do not.
    pub fn navigate(&mut self, raw: &str, record: bool) -> Navigation {
        let url = normalize_url(raw);
        if record {
            if !self.history.is_empty() {
                self.history.truncate(self.position + 1);
            }
            self.history.push(url.clone());
            self.position = self.history.len() - 1;
        }
        self.generation += 1;
        self.address = url.clone();
        self.current_url = url.clone();
        self.page = PageState::Loading;
        self.scroll = 0.0;
        self.console.clear();
        self.log(LogLevel::Info, format!("Loading URL: {}", url));
        let page = view::page_area(self.size, self.dev_open);
        Navigation {
            url,
            generation: self.generation,
            viewport: (page.w.max(1.0) as u32, page.h.max(1.0) as u32),
        }
    }

    pub fn take_navigation(&mut self) -> Option<Navigation> {
        self.pending.take()
    }

    pub fn request(&mut self, raw: &str, record: bool) {
        let navigation = self.navigate(raw, record);
        self.pending = Some(navigation);
    }

    /// Applies a finished load, unless a newer navigation replaced it.
    pub fn finish(&mut self, generation: u64, outcome: Outcome) {
        if generation != self.generation {
            return;
        }
        match outcome {
            Outcome::Loaded {
                display_list,
                console,
            } => {
                self.content_height = view::content_height(&display_list);
                self.log(
                    LogLevel::Info,
                    format!("Page loaded: {} items", display_list.items().len()),
                );
                self.console = console;
                self.page = PageState::Ready(display_list);
            }
            Outcome::Failed(error) => {
                self.log(LogLevel::Error, error.clone());
                self.page = PageState::Failed(error);
            }
        }
    }

    pub fn go_back(&mut self) {
        if self.can_go_back() {
            self.position -= 1;
            let url = self.history[self.position].clone();
            self.request(&url, false);
        }
    }

    pub fn go_forward(&mut self) {
        if self.can_go_forward() {
            self.position += 1;
            let url = self.history[self.position].clone();
            self.request(&url, false);
        }
    }

    pub fn reload(&mut self) {
        if !self.current_url.is_empty() {
            let url = self.current_url.clone();
            self.request(&url, false);
        }
    }

    fn scroll_by(&mut self, dy: f32) {
        let page = view::page_area(self.size, self.dev_open);
        let max = (self.content_height - page.h).max(0.0);
        self.scroll = (self.scroll + dy).clamp(0.0, max);
    }

    /// Handles one window event the toolbar did not need. `typing` is
    /// whether the address field has the keyboard, which keeps the keys it
    /// edits with. Returns whether the canvas needs a redraw.
    pub fn event(&mut self, event: &WindowEvent, typing: bool) -> bool {
        match event {
            WindowEvent::MouseWheel { delta_y, .. } => {
                let before = self.scroll;
                self.scroll_by(-(*delta_y as f32) * WHEEL_STEP);
                before != self.scroll
            }
            WindowEvent::KeyInput {
                key,
                pressed: true,
                modifiers,
            } => self.shortcut(*key, modifiers.command(), modifiers.alt, typing),
            _ => false,
        }
    }

    fn shortcut(&mut self, key: KeyCode, command: bool, alt: bool, typing: bool) -> bool {
        match key {
            KeyCode::F12 => self.dev_open = !self.dev_open,
            KeyCode::F5 => self.reload(),
            KeyCode::R if command => self.reload(),
            KeyCode::L if command => self.wants_address = true,
            KeyCode::Left if alt => self.go_back(),
            KeyCode::Right if alt => self.go_forward(),
            _ if typing => return false,
            KeyCode::Up => self.scroll_by(-WHEEL_STEP),
            KeyCode::Down => self.scroll_by(WHEEL_STEP),
            KeyCode::PageUp => self.scroll_by(-view::page_area(self.size, self.dev_open).h),
            KeyCode::PageDown | KeyCode::Space => {
                self.scroll_by(view::page_area(self.size, self.dev_open).h)
            }
            KeyCode::Home => self.scroll = 0.0,
            KeyCode::End => self.scroll_by(self.content_height),
            _ => return false,
        }
        true
    }
}

fn normalize_url(raw: &str) -> String {
    let raw = raw.trim();
    if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_string()
    } else {
        format!("https://{}", raw)
    }
}
