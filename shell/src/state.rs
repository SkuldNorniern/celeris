use aurea::{KeyCode, MouseButton, WindowEvent};

use crate::lang::Lang;
use crate::loader::Outcome;
use crate::view::{self, Hit};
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
    pub editing: bool,
    pub page: PageState,
    pub current_url: String,
    pub scroll: f32,
    pub content_height: f32,
    pub mouse: (f32, f32),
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
            editing: false,
            page: PageState::Blank,
            current_url: String::new(),
            scroll: 0.0,
            content_height: 0.0,
            mouse: (0.0, 0.0),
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
        self.editing = false;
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

    fn request(&mut self, raw: &str, record: bool) {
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

    fn go_back(&mut self) {
        if self.can_go_back() {
            self.position -= 1;
            let url = self.history[self.position].clone();
            self.request(&url, false);
        }
    }

    fn go_forward(&mut self) {
        if self.can_go_forward() {
            self.position += 1;
            let url = self.history[self.position].clone();
            self.request(&url, false);
        }
    }

    fn reload(&mut self) {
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

    /// Handles one window event. Returns whether the canvas needs a redraw.
    pub fn event(&mut self, event: &WindowEvent) -> bool {
        if self.editing
            && let Some(redraw) = self.address_event(event)
        {
            return redraw;
        }
        match event {
            WindowEvent::MouseMove { x, y, .. } => {
                let before = self.hovered();
                self.mouse = (*x as f32, *y as f32);
                before != self.hovered()
            }
            WindowEvent::MouseButton {
                button: MouseButton::Left,
                pressed: true,
                x,
                y,
                ..
            } => {
                self.mouse = (*x as f32, *y as f32);
                self.click()
            }
            WindowEvent::MouseWheel { delta_y, .. } => {
                let before = self.scroll;
                self.scroll_by(-(*delta_y as f32) * WHEEL_STEP);
                before != self.scroll
            }
            WindowEvent::KeyInput {
                key,
                pressed: true,
                modifiers,
            } => self.shortcut(*key, modifiers.ctrl, modifiers.alt),
            _ => false,
        }
    }

    fn hovered(&self) -> Option<Hit> {
        view::hit_test(self.size, self.dev_open, self.mouse)
    }

    fn click(&mut self) -> bool {
        let was_editing = self.editing;
        self.editing = false;
        match self.hovered() {
            Some(Hit::Back) => self.go_back(),
            Some(Hit::Forward) => self.go_forward(),
            Some(Hit::Reload) => self.reload(),
            Some(Hit::DevTools) => self.dev_open = !self.dev_open,
            Some(Hit::Address) => self.editing = true,
            None => return was_editing,
        }
        true
    }

    fn shortcut(&mut self, key: KeyCode, ctrl: bool, alt: bool) -> bool {
        match key {
            KeyCode::F12 => self.dev_open = !self.dev_open,
            KeyCode::F5 => self.reload(),
            KeyCode::R if ctrl => self.reload(),
            KeyCode::L if ctrl => self.editing = true,
            KeyCode::Left if alt => self.go_back(),
            KeyCode::Right if alt => self.go_forward(),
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

    /// Typing into the address field. `None` lets the event fall through.
    fn address_event(&mut self, event: &WindowEvent) -> Option<bool> {
        match event {
            WindowEvent::TextInput { text } => {
                self.address.push_str(text);
                Some(true)
            }
            WindowEvent::KeyInput {
                key,
                pressed: true,
                modifiers,
            } => match key {
                KeyCode::Enter => {
                    let address = self.address.trim().to_string();
                    if !address.is_empty() {
                        self.request(&address, true);
                    }
                    Some(true)
                }
                KeyCode::Escape => {
                    self.editing = false;
                    self.address = self.current_url.clone();
                    Some(true)
                }
                KeyCode::Backspace => {
                    if modifiers.ctrl {
                        self.address.clear();
                    } else {
                        self.address.pop();
                    }
                    Some(true)
                }
                KeyCode::V if modifiers.ctrl => {
                    if let Some(text) = aurea::clipboard_text() {
                        self.address.push_str(text.trim());
                    }
                    Some(true)
                }
                KeyCode::C if modifiers.ctrl => {
                    let _ = aurea::set_clipboard_text(&self.address);
                    Some(false)
                }
                KeyCode::A if modifiers.ctrl => {
                    self.address.clear();
                    Some(true)
                }
                _ => None,
            },
            _ => None,
        }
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
