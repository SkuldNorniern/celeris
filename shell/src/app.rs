use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aurea::elements::{Orientation, Stack};
use aurea::render::{Canvas, RendererBackend, request_canvas_redraw};
use aurea::ui::UiState;
use aurea::{Container, Window, WindowEvent};

use crate::draw::color;
use crate::state::Shared;
use crate::{loader, view};

const WIDTH: u32 = 1200;
const HEIGHT: u32 = 800;
const HOME_URL: &str = "https://example.com";

pub fn run(start: Option<&str>) -> aurea::AureaResult<()> {
    let mut window = Window::new("Celeris Shell", WIDTH as i32, HEIGHT as i32)?;
    let canvas = Canvas::new(WIDTH, HEIGHT, RendererBackend::Cpu)?;
    canvas.set_background_color(color::CHROME);
    let id = canvas.id();

    let shared = Arc::new(Mutex::new(Shared::default()));
    let theme = view::theme(lock(&shared).lang.font_family());
    let ui = Rc::new(RefCell::new(UiState::<view::Id>::new()));
    ui.borrow_mut().set_reduced_motion(aurea::reduced_motion());
    // The UI tells the window its pointer and caret area after each frame.
    let window_ref: Rc<RefCell<Weak<Window>>> = Rc::new(RefCell::new(Weak::new()));

    let drawn = Arc::clone(&shared);
    let drawn_ui = Rc::clone(&ui);
    let seen = Rc::clone(&window_ref);
    canvas.set_draw_callback(move |ctx| {
        let mut state = drawn_ui.borrow_mut();
        let navigation = {
            let mut s = lock(&drawn);
            let result = view::draw(ctx, &mut s, &mut state, &theme);
            if let Err(e) = &result {
                log::error!(target: "shell", "draw: {}", e);
            }
            result?;
            s.take_navigation()
        };
        if let Some(navigation) = navigation {
            loader::spawn(Arc::clone(&drawn), id, navigation);
        }
        if let Some(window) = seen.borrow().upgrade() {
            state.sync_window(&window);
        }
        if state.wants_frame() {
            request_canvas_redraw(id);
        }
        Ok(())
    })?;

    let input = Arc::clone(&shared);
    window.on_event(move |event| {
        let mut state = ui.borrow_mut();
        let used = state.handle(&event);
        let (redraw, navigation) = {
            let mut s = lock(&input);
            let redraw = s.event(&event, state.text_focused())
                || used
                || matches!(event, WindowEvent::Resized { .. });
            if std::mem::take(&mut s.wants_address) {
                state.focus(view::Id::Address, 0);
            }
            (redraw, s.take_navigation())
        };
        if let Some(navigation) = navigation {
            loader::spawn(Arc::clone(&input), id, navigation);
        }
        if redraw || state.wants_frame() {
            request_canvas_redraw(id);
        }
    });

    let first = lock(&shared).navigate(start.unwrap_or(HOME_URL), true);
    loader::spawn(Arc::clone(&shared), id, first);

    let mut layout = Stack::new(Orientation::Vertical)?;
    layout.add(canvas)?;
    window.set_content(layout)?;
    let window = Rc::new(window);
    *window_ref.borrow_mut() = Rc::downgrade(&window);
    window.show();
    window.run()
}

pub fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}
