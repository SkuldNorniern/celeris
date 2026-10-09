//! Layout, hit testing and painting of the shell window.

use aurea::AureaResult;
use aurea::render::{Color, DrawingContext, Font};
use celeris::rendering::{DisplayItem, DisplayList};

use crate::draw::{self, Area, color};
use crate::lang::Text;
use crate::state::{LogLevel, PageState, Shared};

const TOOLBAR: f32 = 44.0;
const BUTTON: f32 = 32.0;
const DEV_PANEL: f32 = 220.0;
const LINE: f32 = 18.0;
const PAGE_FONT: f32 = 16.0;
const SCROLLBAR: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Back,
    Forward,
    Reload,
    Address,
    DevTools,
}

struct Layout {
    back: Area,
    forward: Area,
    reload: Area,
    address: Area,
    dev_tools: Area,
    page: Area,
    dev: Option<Area>,
}

fn layout(size: (f32, f32), dev_open: bool) -> Layout {
    let (w, h) = size;
    let top = (TOOLBAR - BUTTON) / 2.0;
    let button = |x: f32| Area::new(x, top, BUTTON, BUTTON);
    let dev_h = if dev_open {
        DEV_PANEL.min(h / 2.0)
    } else {
        0.0
    };
    Layout {
        back: button(8.0),
        forward: button(44.0),
        reload: button(80.0),
        address: Area::new(120.0, top, (w - 120.0 - 52.0).max(0.0), BUTTON),
        dev_tools: button(w - 44.0),
        page: Area::new(0.0, TOOLBAR, w, (h - TOOLBAR - dev_h).max(0.0)),
        dev: dev_open.then(|| Area::new(0.0, h - dev_h, w, dev_h)),
    }
}

pub fn page_area(size: (f32, f32), dev_open: bool) -> Area {
    layout(size, dev_open).page
}

pub fn hit_test(size: (f32, f32), dev_open: bool, point: (f32, f32)) -> Option<Hit> {
    let l = layout(size, dev_open);
    [
        (l.back, Hit::Back),
        (l.forward, Hit::Forward),
        (l.reload, Hit::Reload),
        (l.address, Hit::Address),
        (l.dev_tools, Hit::DevTools),
    ]
    .into_iter()
    .find(|(area, _)| area.contains(point))
    .map(|(_, hit)| hit)
}

/// The bottom edge of the lowest item.
pub fn content_height(list: &DisplayList) -> f32 {
    list.items().iter().fold(0.0f32, |max, item| {
        let bottom = match item {
            DisplayItem::Text { y, .. } => *y + LINE,
            DisplayItem::Rectangle { y, height, .. }
            | DisplayItem::Image { y, height, .. }
            | DisplayItem::Button { y, height, .. }
            | DisplayItem::Link { y, height, .. } => *y + *height,
        };
        max.max(bottom)
    })
}

pub fn draw(ctx: &mut dyn DrawingContext, s: &mut Shared) -> AureaResult<()> {
    let size = (ctx.width() as f32, ctx.height() as f32);
    s.size = size;
    let l = layout(size, s.dev_open);
    let ui = Font::new(s.lang.font_family(), 14.0);

    draw::fill(ctx, Area::new(0.0, 0.0, size.0, TOOLBAR), color::CHROME)?;
    let hovered = hit_test(size, s.dev_open, s.mouse);
    button(
        ctx,
        l.back,
        "←",
        s.can_go_back(),
        hovered == Some(Hit::Back),
        &ui,
    )?;
    button(
        ctx,
        l.forward,
        "→",
        s.can_go_forward(),
        hovered == Some(Hit::Forward),
        &ui,
    )?;
    let reload = if s.is_loading() { "×" } else { "↻" };
    button(
        ctx,
        l.reload,
        reload,
        true,
        hovered == Some(Hit::Reload),
        &ui,
    )?;
    address(ctx, l.address, s, &ui)?;
    button(
        ctx,
        l.dev_tools,
        "⋮",
        true,
        hovered == Some(Hit::DevTools) || s.dev_open,
        &ui,
    )?;
    draw::fill(
        ctx,
        Area::new(0.0, TOOLBAR - 1.0, size.0, 1.0),
        color::BORDER,
    )?;

    page(ctx, l.page, s, &ui)?;
    if let Some(dev) = l.dev {
        dev_panel(ctx, dev, s, &ui)?;
    }
    Ok(())
}

fn button(
    ctx: &mut dyn DrawingContext,
    a: Area,
    label: &str,
    enabled: bool,
    hot: bool,
    font: &Font,
) -> AureaResult<()> {
    if hot && enabled {
        draw::fill(ctx, a, color::HOVER)?;
    }
    let c = if enabled { color::TEXT } else { color::FAINT };
    draw::centred(ctx, label, a, font, c)
}

fn address(ctx: &mut dyn DrawingContext, a: Area, s: &Shared, font: &Font) -> AureaResult<()> {
    draw::fill(ctx, a, color::FIELD)?;
    if s.editing {
        draw::outline(ctx, a, 2.0, color::ACCENT)?;
    } else {
        draw::outline(ctx, a, 1.0, color::BORDER)?;
    }
    let x = a.x + 10.0;
    let y = a.y + (a.h - font.size) / 2.0;
    if s.address.is_empty() && !s.editing {
        let placeholder = s.lang.text(Text::AddressPlaceholder);
        return draw::text(ctx, placeholder, x, y, font, color::FAINT);
    }
    let shown = if s.editing {
        format!("{}|", s.address)
    } else {
        s.address.clone()
    };
    ctx.save()?;
    ctx.clip_rect(a.rect())?;
    let result = draw::text(ctx, &shown, x, y, font, color::TEXT);
    ctx.restore()?;
    result
}

fn page(ctx: &mut dyn DrawingContext, a: Area, s: &Shared, ui: &Font) -> AureaResult<()> {
    draw::fill(ctx, a, color::PAGE)?;
    let list = match &s.page {
        PageState::Ready(list) => list,
        PageState::Loading => {
            return draw::centred(ctx, s.lang.text(Text::Loading), a, ui, color::DIM);
        }
        PageState::Failed(error) => return draw::centred(ctx, error, a, ui, color::ERROR),
        PageState::Blank => {
            return draw::centred(ctx, s.lang.text(Text::NothingLoaded), a, ui, color::DIM);
        }
    };

    let font = Font::new(s.lang.font_family(), PAGE_FONT);
    let small = Font::new(s.lang.font_family(), 11.0);
    let top = s.scroll;
    let bottom = s.scroll + a.h;

    ctx.save()?;
    ctx.clip_rect(a.rect())?;
    ctx.translate(a.x, a.y - s.scroll)?;
    let mut result = Ok(());
    for item in list.items() {
        result = paint_item(ctx, item, top, bottom, &font, &small);
        if result.is_err() {
            break;
        }
    }
    ctx.restore()?;
    result?;

    scrollbar(ctx, a, s.scroll, s.content_height)
}

fn paint_item(
    ctx: &mut dyn DrawingContext,
    item: &DisplayItem,
    top: f32,
    bottom: f32,
    font: &Font,
    small: &Font,
) -> AureaResult<()> {
    let visible = |y: f32, h: f32| y + h >= top && y <= bottom;
    match item {
        DisplayItem::Rectangle {
            x,
            y,
            width,
            height,
            color: c,
        } => {
            let (r, g, b, alpha) = c.rgba();
            if *width <= 0.0 || *height <= 0.0 || !visible(*y, *height) || alpha == 0 {
                return Ok(());
            }
            draw::fill(
                ctx,
                Area::new(*x, *y, *width, *height),
                Color::rgba(r, g, b, alpha),
            )
        }
        DisplayItem::Text {
            content,
            x,
            y,
            color: c,
        } => {
            if !visible(*y, LINE) || looks_like_code(content) {
                return Ok(());
            }
            let (r, g, b, alpha) = c.rgba();
            draw::text(ctx, content, *x, *y, font, Color::rgba(r, g, b, alpha))
        }
        DisplayItem::Image {
            x,
            y,
            width,
            height,
            alt,
            ..
        } => {
            if !visible(*y, *height) {
                return Ok(());
            }
            let area = Area::new(*x, *y, width.max(1.0), height.max(1.0));
            draw::fill(ctx, area, color::PLACEHOLDER)?;
            draw::outline(ctx, area, 1.0, color::BORDER)?;
            draw::text(ctx, alt, area.x + 4.0, area.y + 4.0, small, color::DIM)
        }
        DisplayItem::Link {
            x,
            y,
            width,
            height,
            ..
        } => {
            if !visible(*y, *height) {
                return Ok(());
            }
            let underline = Area::new(*x, *y + height - 4.0, *width, 1.0);
            draw::fill(ctx, underline, Color::rgb(0, 0, 238))
        }
        DisplayItem::Button {
            text,
            x,
            y,
            width,
            height,
        } => {
            if !visible(*y, *height) {
                return Ok(());
            }
            let area = Area::new(*x, *y, width.max(1.0), height.max(1.0));
            draw::fill(ctx, area, color::CHROME)?;
            draw::outline(ctx, area, 1.0, color::BORDER)?;
            draw::centred(ctx, text, area, small, color::TEXT)
        }
    }
}

/// Script and style text that layout still emits as text runs.
fn looks_like_code(content: &str) -> bool {
    let t = content.trim();
    let js = t.contains("function")
        || t.contains("var ")
        || t.contains("const ")
        || t.contains("let ")
        || t.contains("=>");
    let css = (t.contains('{') && t.contains('}'))
        || (t.contains(':')
            && (t.contains("px") || t.contains("em") || t.contains("rgb") || t.contains('#')))
        || t.starts_with('@')
        || (t.contains(';') && t.contains(':') && t.len() > 20);
    js || css
}

fn scrollbar(ctx: &mut dyn DrawingContext, a: Area, scroll: f32, content: f32) -> AureaResult<()> {
    if content <= a.h || a.h <= 0.0 {
        return Ok(());
    }
    let thumb_h = (a.h / content * a.h).max(24.0);
    let max_scroll = content - a.h;
    let thumb_y = a.y + scroll / max_scroll * (a.h - thumb_h);
    let thumb = Area::new(a.right() - SCROLLBAR - 2.0, thumb_y, SCROLLBAR, thumb_h);
    draw::fill(ctx, thumb, color::SCROLLBAR)
}

fn dev_panel(ctx: &mut dyn DrawingContext, a: Area, s: &Shared, ui: &Font) -> AureaResult<()> {
    draw::fill(ctx, a, color::PANEL)?;
    draw::fill(ctx, Area::new(a.x, a.y, a.w, 1.0), color::BORDER)?;
    let half = a.w / 2.0;
    let console = Area::new(a.x, a.y, half, a.h);
    let log = Area::new(a.x + half, a.y, a.w - half, a.h);
    draw::fill(ctx, Area::new(log.x, a.y, 1.0, a.h), color::BORDER)?;
    let mono = Font::new(
        if cfg!(windows) {
            "Consolas"
        } else {
            "monospace"
        },
        12.0,
    );
    entries(
        ctx,
        console,
        s.lang.text(Text::Console),
        &s.console,
        s,
        ui,
        &mono,
    )?;
    entries(ctx, log, s.lang.text(Text::Log), &s.logs, s, ui, &mono)
}

fn entries(
    ctx: &mut dyn DrawingContext,
    a: Area,
    title: &str,
    lines: &[(LogLevel, String)],
    s: &Shared,
    ui: &Font,
    mono: &Font,
) -> AureaResult<()> {
    draw::text(ctx, title, a.x + 10.0, a.y + 8.0, ui, color::DIM)?;
    let body = Area::new(a.x + 10.0, a.y + 30.0, a.w - 20.0, a.h - 36.0);
    let fits = (body.h / LINE).floor().max(0.0) as usize;
    if lines.is_empty() {
        return draw::text(
            ctx,
            s.lang.text(Text::Empty),
            body.x,
            body.y,
            mono,
            color::FAINT,
        );
    }
    ctx.save()?;
    ctx.clip_rect(body.rect())?;
    let mut result = Ok(());
    let start = lines.len().saturating_sub(fits);
    for (i, (level, message)) in lines[start..].iter().enumerate() {
        let c = match level {
            LogLevel::Error => color::ERROR,
            LogLevel::Warn => color::WARN,
            LogLevel::Debug => color::FAINT,
            LogLevel::Info => color::TEXT,
        };
        result = draw::text(ctx, message, body.x, body.y + i as f32 * LINE, mono, c);
        if result.is_err() {
            break;
        }
    }
    ctx.restore()?;
    result
}
