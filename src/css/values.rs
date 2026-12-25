//! CSS value types and parsing

/// CSS value types
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Value {
    Keyword(String),
    Length(f32, Unit),
    Color(Color),
    Multiple(Vec<Value>), // For properties like margin: 10px 20px 30px 40px
    Function(String, Vec<Value>), // For functions like calc(), var(), url(), etc.
    Variable(String), // For CSS custom properties (--variable-name)
    String(String), // For string values
    #[default]
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let hex = hex.strip_prefix('#')?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
        let channel = |start: usize, width: usize| {
            u8::from_str_radix(&hex[start..start + width], 16).ok()
                .map(|v| if width == 1 { v * 17 } else { v })
        };
        let width = match hex.len() { 3 | 4 => 1, 6 | 8 => 2, _ => return None };
        let alpha = if hex.len() == width * 4 { channel(width * 3, width)? } else { 255 };
        Some(Self::new(channel(0, width)?, channel(width, width)?, channel(width * 2, width)?, alpha))
    }

    pub fn from_named(name: &str) -> Option<Self> {
        match name.to_lowercase().as_str() {
            "black" => Some(Self::new(0, 0, 0, 255)),
            "white" => Some(Self::new(255, 255, 255, 255)),
            "red" => Some(Self::new(255, 0, 0, 255)),
            "green" => Some(Self::new(0, 128, 0, 255)),
            "lime" => Some(Self::new(0, 255, 0, 255)),
            "silver" => Some(Self::new(192, 192, 192, 255)),
            "maroon" => Some(Self::new(128, 0, 0, 255)),
            "purple" => Some(Self::new(128, 0, 128, 255)),
            "olive" => Some(Self::new(128, 128, 0, 255)),
            "navy" => Some(Self::new(0, 0, 128, 255)),
            "teal" => Some(Self::new(0, 128, 128, 255)),
            "blue" => Some(Self::new(0, 0, 255, 255)),
            "yellow" => Some(Self::new(255, 255, 0, 255)),
            "cyan" | "aqua" => Some(Self::new(0, 255, 255, 255)),
            "magenta" | "fuchsia" => Some(Self::new(255, 0, 255, 255)),
            "gray" | "grey" => Some(Self::new(128, 128, 128, 255)),
            "transparent" => Some(Self::new(0, 0, 0, 0)),
            _ => None,
        }
    }
}

impl Default for Color {
    fn default() -> Self {
        Self::new(0, 0, 0, 255)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Unit {
    Px,
    Em,
    Rem,
    Percent,
    Vh,
    Vw,
    Vmin,
    Vmax,
}

impl Unit {
    pub fn from_string(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "px" => Some(Unit::Px),
            "em" => Some(Unit::Em),
            "rem" => Some(Unit::Rem),
            "%" => Some(Unit::Percent),
            "vh" => Some(Unit::Vh),
            "vw" => Some(Unit::Vw),
            "vmin" => Some(Unit::Vmin),
            "vmax" => Some(Unit::Vmax),
            _ => None,
        }
    }

    pub fn to_string(&self) -> String {
        match self {
            Unit::Px => "px".to_string(),
            Unit::Em => "em".to_string(),
            Unit::Rem => "rem".to_string(),
            Unit::Percent => "%".to_string(),
            Unit::Vh => "vh".to_string(),
            Unit::Vw => "vw".to_string(),
            Unit::Vmin => "vmin".to_string(),
            Unit::Vmax => "vmax".to_string(),
        }
    }
}

impl Value {
    /// The value as CSS text, the way `getComputedStyle` reports a declared value.
    pub fn css_text(&self) -> String {
        match self {
            Value::Keyword(text) => text.clone(),
            Value::Length(number, unit) => format!("{}{}", number, unit.to_string()),
            Value::Color(color) if color.a == 255 => format!("rgb({}, {}, {})", color.r, color.g, color.b),
            Value::Color(color) => format!("rgba({}, {}, {}, {})", color.r, color.g, color.b, f32::from(color.a) / 255.0),
            Value::Multiple(values) => values.iter().map(Value::css_text).collect::<Vec<_>>().join(" "),
            Value::Function(name, args) => {
                let operator = |value: &Value| matches!(value, Value::Keyword(k) if matches!(k.as_str(), "+" | "-" | "*" | "/"));
                let mut text = format!("{name}(");
                for (at, arg) in args.iter().enumerate() {
                    if at > 0 {
                        text.push_str(if operator(arg) || operator(&args[at - 1]) { " " } else { ", " });
                    }
                    text.push_str(&arg.css_text());
                }
                text + ")"
            }
            Value::Variable(name) => format!("var({name})"),
            Value::String(text) => format!("\"{text}\""),
            Value::None => String::new(),
        }
    }
}

impl Default for Unit {
    fn default() -> Self {
        Unit::Px
    }
}

#[cfg(test)]
mod color_tests {
    use super::Color;

    #[test]
    fn hex_colors_expand_alpha_and_reject_non_ascii_without_panicking() {
        assert_eq!(Color::from_hex("#0f08"), Some(Color::new(0, 255, 0, 136)));
        assert_eq!(Color::from_hex("#aBc"), Some(Color::new(170, 187, 204, 255)));
        assert_eq!(Color::from_hex("#AbCdEf80"), Some(Color::new(171, 205, 239, 128)));
        assert_eq!(Color::from_hex("#008000"), Color::from_named("green"));
        for invalid in ["#\u{d55c}", "#\u{e9}0", "#12g", "#12345", "#1234567", "#", "abcdef", "# 00000"] {
            assert_eq!(Color::from_hex(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn basic_color_names_distinguish_green_from_lime_and_preserve_aliases() {
        assert_eq!(Color::from_named("GREEN"), Some(Color::new(0, 128, 0, 255)));
        assert_eq!(Color::from_named("lime"), Some(Color::new(0, 255, 0, 255)));
        for (name, hex) in [("silver", "#c0c0c0"), ("maroon", "#800000"), ("purple", "#800080"),
            ("olive", "#808000"), ("navy", "#000080"), ("teal", "#008080"),
            ("aqua", "#00ffff"), ("fuchsia", "#ff00ff")] {
            assert_eq!(Color::from_named(name), Color::from_hex(hex), "{name}");
        }
    }
}
