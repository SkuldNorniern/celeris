use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aurea::elements::{Orientation, Stack};
use aurea::render::{Canvas, RendererBackend, request_canvas_redraw};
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

    let drawn = Arc::clone(&shared);
    canvas.set_draw_callback(move |ctx| {
        let result = view::draw(ctx, &mut lock(&drawn));
        if let Err(e) = &result {
            log::error!(target: "shell", "draw: {}", e);
        }
        result
    })?;

    let input = Arc::clone(&shared);
    window.on_event(move |event| {
        let (redraw, navigation) = {
            let mut s = lock(&input);
            let redraw = s.event(&event) || matches!(event, WindowEvent::Resized { .. });
            (redraw, s.take_navigation())
        };
        if let Some(navigation) = navigation {
            loader::spawn(Arc::clone(&input), id, navigation);
        }
        if redraw {
            request_canvas_redraw(id);
        }
    });

    let first = lock(&shared).navigate(start.unwrap_or(HOME_URL), true);
    loader::spawn(Arc::clone(&shared), id, first);

    let mut layout = Stack::new(Orientation::Vertical)?;
    layout.add(canvas)?;
    window.set_content(layout)?;
    window.show();
    window.run()
}

pub fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}
