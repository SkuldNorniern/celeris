//! Boxes kept from one layout to the next.
//!
//! Before a layout, every element shown gets a print: a hash of all its box is made of, which is
//! its computed style, its attributes, its text and pictures, and the prints of its children. A
//! box whose element has the print it had, asked for in the same way, is the box it was. Nothing
//! has to say what changed, so nothing can forget to.

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use super::*;

/// Smaller subtrees are laid out about as fast as they are looked up.
const LEAST_NODES: u32 = 3;
/// The ways of asking for one element's box that are kept.
const MOST_WAYS: usize = 5;

/// What an element's box is made of.
#[derive(Clone, Copy)]
pub(super) struct Print {
    /// 0 for what is laid out anew each time, such as a playing video.
    hash: u64,
    nodes: u32,
}

const ANEW: Print = Print { hash: 0, nodes: 1 };

#[derive(Default)]
pub(super) struct KeptBoxes {
    boxes: HashMap<usize, Ways>,
}

/// The boxes of one element, all for the same print.
struct Ways {
    print: u64,
    list: Vec<Way>,
}

struct Way {
    asked: u64,
    laid: Laid,
    /// The floats it left in the formatting context, which it did from `origin`.
    floats: Vec<FloatBox>,
    origin: (f32, f32),
    trailing: f32,
}

fn finish(hasher: DefaultHasher) -> u64 {
    hasher.finish().max(1)
}

/// Hashes `node` with everything in it.
fn raw(node: &Node, out: &mut DefaultHasher) {
    node.id().hash(out);
    node.content_hash().hash(out);
    node.children().len().hash(out);
    for child in node.children() {
        crate::stack::grow(|| raw(child, out));
    }
}

impl Context<'_> {
    /// Hashes an `<svg>` of the style `style` with everything in it. False when it shows
    /// something from elsewhere.
    fn drawn(&self, node: &Node, style: &Style, out: &mut DefaultHasher) -> bool {
        node.children().len().hash(out);
        node.children().iter().all(|child| {
            let attributes = child.content_hash();
            (child.id(), attributes).hash(out);
            if !matches!(child.node_type(), NodeType::Element { .. }) {
                return true;
            }
            let style = self.style_at_rest(child, style, attributes);
            style.stamp.hash(out);
            let elsewhere = child.is_element("use") || style.paints.iter().flat_map(|own| own.iter()).any(|(_, value)| value.starts_with("url("));
            !elsewhere && crate::stack::grow(|| self.drawn(child, &style, out))
        })
    }

    /// Takes the prints of `node` and all shown below it, computing their styles.
    pub(super) fn take_prints(&self, node: &Node, parent: &Style) -> Print {
        let NodeType::Element { tag_name, .. } = node.node_type() else {
            let mut hasher = DefaultHasher::new();
            (node.id(), node.content_hash()).hash(&mut hasher);
            return Print { hash: finish(hasher), nodes: 1 };
        };
        let id = node.id();
        let attributes = node.content_hash();
        let style = self.style_hashed(node, parent, attributes);
        let mut hasher = DefaultHasher::new();
        (id, style.stamp, attributes).hash(&mut hasher);
        if style.display == Display::None {
            return Print { hash: finish(hasher), nodes: 1 };
        }
        // An animation's step has the stamp of the style it starts from.
        let still = KEPT.with(|kept| kept.borrow().styles.get(&id).is_some_and(|kept| Rc::ptr_eq(&kept.style, &style)));
        let mut anew = !still || style.display == Display::ListItem && self.cascade.contains_key(&pseudo_key(id, Pseudo::Marker));
        if style.layers.is_some() || style.mask_image.is_some() || style.background_image.is_some() {
            self.images_print().hash(&mut hasher);
        }
        if style.overflow_scroll {
            self.scrolls.get(&id).map(|y| y.to_bits()).hash(&mut hasher);
        }
        let lower;
        let name = if tag_name.bytes().any(|b| b.is_ascii_uppercase()) {
            lower = tag_name.to_ascii_lowercase();
            lower.as_str()
        } else {
            tag_name
        };
        let mut nodes = 1u32;
        let mut leaf = true;
        match name {
            "video" => anew = true,
            "iframe" => anew |= self.frames.contains_key(&id),
            "svg" => anew |= !self.drawn(node, &style, &mut hasher),
            "canvas" => raw(node, &mut hasher),
            "img" | "embed" | "object" => {
                let source = self.picks.get(&id).cloned().or_else(|| image_source(node)).or_else(|| node.get_attribute("data").map(str::to_string)).unwrap_or_default();
                self.images.get(&source).map(image_print).hash(&mut hasher);
                source.hash(&mut hasher);
            }
            "input" | "textarea" | "select" => {
                raw(node, &mut hasher);
                FIELD_VIEW.with_borrow(|view| {
                    (view.caret.filter(|(field, _)| *field == id), view.scrolls.get(&id).map(|scroll| scroll.to_bits())).hash(&mut hasher);
                });
            }
            "progress" | "meter" => {}
            _ => leaf = false,
        }
        if !leaf {
            for child in shown(node) {
                let print = crate::stack::grow(|| self.take_prints(child, &style));
                anew |= print.hash == 0;
                nodes = nodes.saturating_add(print.nodes);
                print.hash.hash(&mut hasher);
            }
        }
        let print = if anew { Print { nodes, ..ANEW } } else { Print { hash: finish(hasher), nodes } };
        if !anew && nodes >= LEAST_NODES {
            self.prints.borrow_mut().insert(id, print.hash);
        }
        print
    }

    fn images_print(&self) -> u64 {
        if let Some(print) = self.pictures.get() {
            return print;
        }
        // In any order: a map has none.
        let print = self.images.iter().fold(self.images.len() as u64, |sum, (source, image)| {
            let mut hasher = DefaultHasher::new();
            (source, image_print(image)).hash(&mut hasher);
            sum.wrapping_add(hasher.finish())
        });
        self.pictures.set(Some(print));
        print
    }

    /// [`Context::layout_new_box`], or the box it made of the same before.
    pub(super) fn layout_box(&self, node: &Node, style: &Style, cb: f32, avail: f32, sizing: Sizing, in_line: bool) -> Laid {
        let new = || self.layout_new_box(node, style, cb, avail, sizing, in_line);
        let id = node.id();
        let Some(print) = self.prints.borrow().get(&id).copied() else { return new() };
        // A caller may ask for the box of another style than the element's own.
        let own = self.styles.borrow().get(&id).is_some_and(|own| std::ptr::eq(Rc::as_ptr(own), style));
        if !own || !self.settled() || self.canvas.get() == Some(id) {
            return new();
        }
        let origin = self.origin.get();
        let asked = self.asked(id, cb, avail, sizing, in_line, origin);
        let known = KEPT.with(|kept| {
            let kept = kept.borrow();
            let ways = kept.boxes.boxes.get(&id).filter(|ways| ways.print == print)?;
            let way = ways.list.iter().find(|way| way.asked == asked && (way.floats.is_empty() || way.origin == origin))?;
            Some((way.laid.clone(), way.floats.clone(), way.trailing))
        });
        if let Some((laid, floats, trailing)) = known {
            self.in_flow.set(false);
            self.item_number.set(None);
            self.probed.set(None);
            self.trailing.set(trailing);
            if let Some(open) = self.floats.borrow_mut().last_mut() {
                open.extend(floats);
            }
            return laid;
        }
        let open = self.floats.borrow().last().map_or(0, Vec::len);
        let laid = new();
        if self.settled() {
            let floats = self.floats.borrow().last().map_or(Vec::new(), |floats| floats[open.min(floats.len())..].to_vec());
            let way = Way { asked, laid: laid.clone(), floats, origin, trailing: self.trailing.get() };
            KEPT.with(|kept| {
                let mut kept = kept.borrow_mut();
                let ways = kept.boxes.boxes.entry(id).or_insert_with(|| Ways { print, list: Vec::new() });
                if ways.print != print {
                    ways.print = print;
                    ways.list.clear();
                } else if ways.list.len() >= MOST_WAYS {
                    ways.list.remove(0);
                }
                ways.list.push(way);
            });
        }
        laid
    }

    /// Whether nothing waits for the next line or flow, which a kept box would not take.
    fn settled(&self) -> bool {
        self.joined.get() == (false, false) && self.indent.get() == 0.0 && self.lead.borrow().is_none()
    }

    /// A hash of all a box depends on besides its element.
    fn asked(&self, id: usize, cb: f32, avail: f32, sizing: Sizing, in_line: bool, origin: (f32, f32)) -> u64 {
        let mut hasher = DefaultHasher::new();
        (cb.to_bits(), avail.to_bits(), sizing.width.map(f32::to_bits), sizing.height.map(f32::to_bits), sizing.measure, in_line).hash(&mut hasher);
        (self.cb_height.get().to_bits(), self.in_flow.get(), self.item_number.get(), self.probed.get() == Some(id)).hash(&mut hasher);
        if let Some(floats) = self.floats.borrow().last() {
            for f in floats {
                (f.right, (f.x - origin.0).to_bits(), (f.y - origin.1).to_bits(), f.w.to_bits(), f.h.to_bits()).hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    /// Lets go of the boxes of elements that are gone or no longer shown.
    pub(super) fn drop_old_boxes(&self) {
        let prints = self.prints.borrow();
        KEPT.with(|kept| {
            let mut kept = kept.borrow_mut();
            if kept.boxes.boxes.len() > prints.len() {
                kept.boxes.boxes.retain(|id, _| prints.contains_key(id));
            }
        });
    }
}

fn image_print(image: &LoadedImage) -> (usize, usize, u32, u32) {
    (Arc::as_ptr(&image.data).cast::<u8>() as usize, image.data.len(), image.width.to_bits(), image.height.to_bits())
}

thread_local! {
    static CHECKING: Cell<bool> = const { Cell::new(false) };
}

/// When asked to check, lays the page out once more without kept boxes and compares.
pub(super) fn check(list: &DisplayList, anew: impl FnOnce() -> DisplayList) {
    if !profile::checked() || CHECKING.replace(true) {
        return;
    }
    let boxes = KEPT.with(|kept| std::mem::take(&mut kept.borrow_mut().boxes));
    let other = anew();
    KEPT.with(|kept| kept.borrow_mut().boxes = boxes);
    CHECKING.set(false);
    let (kept, new) = (list.items(), other.items());
    let differs = kept.iter().zip(new).position(|(a, b)| format!("{a:?}") != format!("{b:?}"));
    if let Some(at) = differs.or_else(|| (kept.len() != new.len()).then(|| kept.len().min(new.len()))) {
        let text = |item: Option<&DisplayItem>| format!("{item:?}").chars().take(400).collect::<String>();
        panic!("kept boxes differ at item {at} of {}/{}: {} instead of {}", kept.len(), new.len(), text(kept.get(at)), text(new.get(at)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::style::{Media, StyleEngine};

    struct Fixed;
    impl TextMeasure for Fixed {
        fn width(&self, text: &str, font_size: f32) -> f32 {
            text.chars().count() as f32 * font_size * 0.5
        }
    }

    /// Lays `root` out with the boxes in `kept`: the display list, and how many boxes it has kept.
    fn lay(root: &Node, css: &str, kept: &mut Kept) -> (String, usize) {
        let styles = StyleEngine::new(crate::css::parser::CssParser::new(css.into()).parse());
        let cascade = styles.cascade(root, &Media { width: 400.0, height: 300.0, dark: false });
        let viewport = Viewport { width: 400.0, height: 300.0 };
        let list = with_kept(kept, || layout(root, &cascade, &Fixed, viewport, &HashMap::new(), &HashMap::new(), &HashMap::new()));
        (format!("{:?}", list.items()), kept.boxes.boxes.len())
    }

    /// Puts `new` in the place of the text `old`.
    fn retext(node: &mut Node, old: &str, new: &str) -> bool {
        if let NodeType::Text(text) = node.node_type_mut() {
            if text == old {
                *text = new.into();
                return true;
            }
            return false;
        }
        node.children_mut().iter_mut().any(|child| retext(child, old, new))
    }

    #[test]
    fn a_page_with_kept_boxes_is_the_page_laid_out_anew() {
        let html = "<body><p>one two <b>three</b></p><div class=f>float</div><p>beside the float <i>it</i> goes on</p><ol><li>a <b>x</b><li>b <b>y</b></ol><div class=r><div>in a <b>row</b></div><div>and <b>more</b></div></div></body>";
        let css = ".f { float: left; width: 80px; height: 90px } .r { display: flex } .r div { flex: 1; margin: 4px }";
        let dom = crate::html::parser::Parser::new(html.into()).parse();
        let mut root = dom.root().expect("root").clone();
        let mut kept = Kept::default();
        lay(&root, css, &mut kept);
        for (old, new) in [("one two ", "one that is a good deal longer than the line it was on before and wraps "), ("float", "a float of more words"), ("y", ""), ("row", "wide row")] {
            assert!(retext(&mut root, old, new));
            assert_eq!(lay(&root, css, &mut kept).0, lay(&root, css, &mut Kept::default()).0, "{old} to {new}");
        }
        // Another width of the float moves the text beside it.
        let css = css.replace("80px", "120px");
        assert_eq!(lay(&root, &css, &mut kept).0, lay(&root, &css, &mut Kept::default()).0);
        // Boxes of what is gone are let go.
        let count = lay(&root, &css, &mut kept).1;
        assert!(count > 4 && lay(&root, &format!("{css} .r, ol {{ display: none }}"), &mut kept).1 < count);
    }
}
