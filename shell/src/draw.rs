//! Drawing helpers. Everything is in canvas pixels.

use aurea::AureaResult;
use aurea::render::{Color, DrawingContext, Font, Paint, PaintStyle, Point, Rect};

pub mod color {
    use aurea::render::Color;

    pub const CHROME: Color = Color::rgb(241, 243, 244);
    pub const PAGE: Color = Color::rgb(255, 255, 255);
    pub const BORDER: Color = Color::rgb(218, 220, 224);
    pub const HOVER: Color = Color::rgb(225, 227, 230);
    pub const FIELD: Color = Color::rgb(255, 255, 255);
    pub const ACCENT: Color = Color::rgb(26, 115, 232);
    pub const TEXT: Color = Color::rgb(32, 33, 36);
    pub const DIM: Color = Color::rgb(95, 99, 104);
    pub const FAINT: Color = Color::rgb(154, 160, 166);
    pub const PANEL: Color = Color::rgb(248, 249, 250);
    pub const WARN: Color = Color::rgb(176, 96, 0);
    pub const ERROR: Color = Color::rgb(197, 34, 31);
    pub const PLACEHOLDER: Color = Color::rgb(255, 248, 225);
    pub const SCROLLBAR: Color = Color::rgb(189, 193, 198);
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, point: (f32, f32)) -> bool {
        point.0 >= self.x && point.1 >= self.y && point.0 < self.right() && point.1 < self.bottom()
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.w, self.h)
    }
}

pub fn fill_paint(c: Color) -> Paint {
    Paint::new().color(c).style(PaintStyle::Fill)
}

pub fn fill(ctx: &mut dyn DrawingContext, area: Area, c: Color) -> AureaResult<()> {
    ctx.draw_rect(area.rect(), &fill_paint(c))
}

pub fn outline(ctx: &mut dyn DrawingContext, area: Area, width: f32, c: Color) -> AureaResult<()> {
    let paint = Paint::new()
        .color(c)
        .style(PaintStyle::Stroke)
        .stroke_width(width);
    ctx.draw_rect(area.rect(), &paint)
}

/// `text` with its top-left at (`x`, `y`).
pub fn text(
    ctx: &mut dyn DrawingContext,
    s: &str,
    x: f32,
    y: f32,
    font: &Font,
    c: Color,
) -> AureaResult<()> {
    ctx.draw_text_with_font(s, Point::new(x, y + font.size * 0.8), font, &fill_paint(c))
}

pub fn centred(
    ctx: &mut dyn DrawingContext,
    s: &str,
    area: Area,
    font: &Font,
    c: Color,
) -> AureaResult<()> {
    let w = ctx.measure_text(s, font)?.width;
    text(
        ctx,
        s,
        area.x + (area.w - w) / 2.0,
        area.y + (area.h - font.size) / 2.0,
        font,
        c,
    )
}
