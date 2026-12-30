//! Layout, hit testing and painting of the shell window.

use aurea::AureaResult;
use aurea::render::{Color, DrawingContext, Font};
use aurea::ui::{Button, TextField, Theme, Tone, Ui, UiState};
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

/// The toolbar's widgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Id {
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

/// The shell's look: the chrome colours over Aurea's light theme.
pub fn theme(family: &str) -> Theme {
    let mut theme = Theme::light().accent(color::ACCENT, Color::rgb(255, 255, 255));
    theme.font_family = family.to_string();
    theme.text_size = 14.0;
    theme.radius = 4.0;
    let p = &mut theme.palette;
    p.background = color::CHROME;
    p.raised = color::FIELD;
    p.hover = color::HOVER;
    p.border = color::BORDER;
    p.text = color::TEXT;
    p.dim = color::DIM;
    p.faint = color::FAINT;
    theme
}

/// The bottom edge of the lowest item.
pub fn content_height(list: &DisplayList) -> f32 {
    list.items().iter().fold(0.0f32, |max, item| {
        let bottom = match item {
            DisplayItem::Text { y, style, .. } => *y + style.line_height.max(style.size),
            DisplayItem::Rectangle { y, height, .. }
            | DisplayItem::Image { y, height, .. }
            | DisplayItem::Button { y, height, .. }
            | DisplayItem::Link { y, height, .. }
            | DisplayItem::RoundedBox { y, height, .. }
            | DisplayItem::Vector { y, height, .. }
            | DisplayItem::Video { y, height, .. }
            | DisplayItem::Canvas { y, height, .. }
            | DisplayItem::Background { y, height, .. }
            | DisplayItem::Mask { y, height, .. }
            | DisplayItem::Control { y, height, .. } => *y + *height,
            DisplayItem::Shadow { .. } | DisplayItem::Clip { .. } | DisplayItem::ClipRound { .. } | DisplayItem::ClipPath { .. } | DisplayItem::Unclip | DisplayItem::PushTransform { .. } | DisplayItem::PopTransform | DisplayItem::PushOpacity { .. } | DisplayItem::PopOpacity => 0.0,
        };
        max.max(bottom)
    })
}

pub fn draw(
    ctx: &mut dyn DrawingContext,
    s: &mut Shared,
    state: &mut UiState<Id>,
    theme: &Theme,
) -> AureaResult<()> {
    let size = (ctx.width() as f32, ctx.height() as f32);
    s.size = size;
    let l = layout(size, s.dev_open);
    let ui_font = Font::new(s.lang.font_family(), 14.0);

    draw::fill(ctx, Area::new(0.0, 0.0, size.0, TOOLBAR), color::CHROME)?;
    draw::fill(
        ctx,
        Area::new(0.0, TOOLBAR - 1.0, size.0, 1.0),
        color::BORDER,
    )?;
    page(ctx, l.page, s, &ui_font)?;
    if let Some(dev) = l.dev {
        dev_panel(ctx, dev, s, &ui_font)?;
    }
    let mut ui = state.frame(ctx, theme);
    toolbar(&mut ui, &l, s)
}

fn toolbar(ui: &mut Ui<'_, Id>, l: &Layout, s: &mut Shared) -> AureaResult<()> {
    let tool = |label, enabled| Button::new(label).quiet().enabled(enabled);
    if tool("←", s.can_go_back())
        .show(ui, Id::Back, l.back.rect())?
        .clicked
    {
        s.go_back();
    }
    if tool("→", s.can_go_forward())
        .show(ui, Id::Forward, l.forward.rect())?
        .clicked
    {
        s.go_forward();
    }
    let reload = if s.is_loading() { "×" } else { "↻" };
    if tool(reload, true)
        .show(ui, Id::Reload, l.reload.rect())?
        .clicked
    {
        s.reload();
    }
    let placeholder = s.lang.text(Text::AddressPlaceholder);
    let field = TextField::new(&mut s.address)
        .placeholder(placeholder)
        .show(ui, Id::Address, l.address.rect())?;
    if field.submitted {
        let address = s.address.trim().to_string();
        if !address.is_empty() {
            s.request(&address, true);
        }
        ui.clear_focus();
    }
    if field.cancelled {
        s.address = s.current_url.clone();
    }
    let dev_tone = if s.dev_open { Tone::Normal } else { Tone::Quiet };
    if Button::new("⋮")
        .tone(dev_tone)
        .show(ui, Id::DevTools, l.dev_tools.rect())?
        .clicked
    {
        s.dev_open = !s.dev_open;
    }
    Ok(())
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
            style,
        } => {
            if !visible(*y, style.line_height.max(style.size)) || looks_like_code(content) {
                return Ok(());
            }
            let (r, g, b, alpha) = c.rgba();
            let font = Font::new(&font.family, style.size)
                .weight(aurea::render::FontWeight::from_number(style.weight));
            draw::text(ctx, content, *x, *y, &font, Color::rgba(r, g, b, alpha))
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
        // The reference shell draws boxes square and leaves vector art,
        // clipping and control state to Rune.
        DisplayItem::RoundedBox { x, y, width, height, fill, border, border_color, .. } => {
            if !visible(*y, *height) {
                return Ok(());
            }
            let area = Area::new(*x, *y, width.max(1.0), height.max(1.0));
            if let Some(c) = fill {
                let (r, g, b, alpha) = c.rgba();
                draw::fill(ctx, area, Color::rgba(r, g, b, alpha))?;
            }
            if *border > 0.0 {
                let (r, g, b, alpha) = border_color.rgba();
                draw::outline(ctx, area, *border, Color::rgba(r, g, b, alpha))?;
            }
            Ok(())
        }
        DisplayItem::Control { x, y, width, height, value, .. } => {
            if !visible(*y, *height) {
                return Ok(());
            }
            let area = Area::new(*x, *y, width.max(1.0), height.max(1.0));
            draw::outline(ctx, area, 1.0, color::BORDER)?;
            draw::text(ctx, value, area.x + 4.0, area.y + 4.0, small, color::TEXT)
        }
        DisplayItem::PushOpacity { opacity } => {
            ctx.save()?;
            ctx.set_alpha(*opacity)
        }
        DisplayItem::PopOpacity => ctx.restore(),
        // The reference shell does not decode masks; the engine paints them in the embedder.
        // Transforms are not drawn by the reference shell (its items are untransformed).
        DisplayItem::Mask { .. } | DisplayItem::Vector { .. } | DisplayItem::Video { .. } | DisplayItem::Canvas { .. } | DisplayItem::Background { .. } | DisplayItem::Shadow { .. } | DisplayItem::Clip { .. } | DisplayItem::ClipRound { .. } | DisplayItem::ClipPath { .. } | DisplayItem::Unclip | DisplayItem::PushTransform { .. } | DisplayItem::PopTransform => Ok(()),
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
