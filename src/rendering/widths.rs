//! Text widths kept between layouts: a page lays out many times, and most of its words stay.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};

use super::{FontLine, TextMeasure, TextStyle};

/// Words kept before starting over, a few megabytes.
const MOST: usize = 100_000;
/// Longer text is rarely laid out twice the same.
const LONGEST: usize = 256;

struct FontWidths {
    families: Arc<[String]>,
    size: u32,
    weight: u16,
    italic: bool,
    words: HashMap<Box<str>, f32>,
}

impl FontWidths {
    fn is(&self, style: &TextStyle) -> bool {
        self.size == style.size.to_bits() && self.weight == style.weight && self.italic == style.italic && self.families == style.families
    }
}

#[derive(Default)]
struct Kept {
    fonts: HashMap<u64, FontWidths>,
    count: usize,
}

/// A measure that asks `inner` once for each text and font.
pub(crate) struct KeptWidths {
    inner: Arc<dyn TextMeasure>,
    kept: Mutex<Kept>,
}

impl KeptWidths {
    pub(crate) fn over(inner: Arc<dyn TextMeasure>) -> Arc<dyn TextMeasure> {
        Arc::new(Self { inner, kept: Mutex::default() })
    }
}

fn font_key(style: &TextStyle) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    (style.size.to_bits(), style.weight, style.italic).hash(&mut hasher);
    style.families.hash(&mut hasher);
    hasher.finish()
}

impl TextMeasure for KeptWidths {
    fn width(&self, text: &str, font_size: f32) -> f32 {
        self.inner.width(text, font_size)
    }

    fn width_styled(&self, text: &str, style: &TextStyle) -> f32 {
        if text.len() > LONGEST {
            return self.inner.width_styled(text, style);
        }
        let key = font_key(style);
        let known = {
            let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
            kept.fonts.get(&key).filter(|font| font.is(style)).and_then(|font| font.words.get(text).copied())
        };
        if let Some(width) = known {
            return width;
        }
        let width = self.inner.width_styled(text, style);
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.count >= MOST {
            *kept = Kept::default();
        }
        let font = kept.fonts.entry(key).or_insert_with(|| FontWidths {
            families: style.families.clone(),
            size: style.size.to_bits(),
            weight: style.weight,
            italic: style.italic,
            words: HashMap::new(),
        });
        if font.is(style) && font.words.insert(text.into(), width).is_none() {
            kept.count += 1;
        }
        width
    }

    fn font_line(&self, style: &TextStyle) -> FontLine {
        self.inner.font_line(style)
    }

    fn add_font(&self, name: &str, data: Vec<u8>) -> bool {
        self.inner.add_font(name, data)
    }

    fn remove_font(&self, name: &str) {
        self.inner.remove_font(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Counting(Arc<AtomicUsize>);

    impl TextMeasure for Counting {
        fn width(&self, text: &str, size: f32) -> f32 {
            self.0.fetch_add(1, Ordering::SeqCst);
            text.len() as f32 * size
        }
    }

    #[test]
    fn a_text_is_measured_once_for_each_font() {
        let asked = Arc::new(AtomicUsize::new(0));
        let measure = KeptWidths::over(Arc::new(Counting(Arc::clone(&asked))));
        let style = |size: f32, weight: u16| TextStyle { families: ["Arial".into()].into(), size, weight, line_height: 1.0, italic: false, tracking: 0.0 };
        for _ in 0..3 {
            assert_eq!(measure.width_styled("word", &style(10.0, 400)), 40.0);
            assert_eq!(measure.width_styled("word", &style(20.0, 400)), 80.0);
            assert_eq!(measure.width_styled("word", &style(10.0, 700)), 40.0);
        }
        assert_eq!(asked.load(Ordering::SeqCst), 3);
    }
}
