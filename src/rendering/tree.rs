use crate::css::style::StyledNode;
use super::{DisplayList, TextStyle};
use std::sync::Arc;

/// Elements whose content is never painted.
const NOT_RENDERED: &[&str] = &[
    "head", "script", "style", "meta", "link", "title", "noscript", "template",
];
/// Page margin on every side, like the default `body` margin.
const PAGE_INSET: f32 = 8.0;
const DEFAULT_IMAGE_SIZE: f32 = 200.0;
const BUTTON_WIDTH: f32 = 120.0;
const BUTTON_HEIGHT: f32 = 32.0;
/// Elements laid out in the line, not as blocks of their own.
const INLINE: &[&str] = &[
    "a", "abbr", "b", "bdi", "bdo", "br", "cite", "code", "data", "dfn", "em", "i", "kbd",
    "label", "mark", "q", "s", "samp", "small", "span", "strong", "sub", "sup", "time", "u",
    "var", "wbr",
];
const TEXT_COLOR: super::Color = super::Color { r: 0, g: 0, b: 0, a: 255 };
const LINK_COLOR: super::Color = super::Color { r: 0, g: 0, b: 238, a: 255 };

/// Text, or an inline element, that flows along a line.
fn is_inline(node: &crate::dom::Node) -> bool {
    match node.node_type() {
        crate::dom::NodeType::Text(_) => true,
        crate::dom::NodeType::Element { tag_name, .. } => {
            INLINE.contains(&tag_name.to_lowercase().as_str())
        }
        _ => false,
    }
}

/// A stretch of text with one style, from flattening an inline run.
enum Piece {
    Text { text: String, preserve: bool, href: Option<String>, style: Arc<TextStyle>, color: super::Color },
    Break,
}

/// Flattens inline content into pieces, links passing their `href` down.
fn flatten_inline(node: &crate::dom::Node, styled: &StyledNode, href: Option<&str>, engine: &crate::rendering::layout::LayoutEngine, out: &mut Vec<Piece>) {
    if styled.style_for(node, "display").is_some_and(|d| matches!(&d.value, crate::css::Value::Keyword(value) if value.eq_ignore_ascii_case("none"))) {
        return;
    }
    match node.node_type() {
        crate::dom::NodeType::Text(text) => {
            use crate::html::entities;
            let child = styled.child(node.clone());
            let computed = engine.compute_style(&child);
            let color = if href.is_some() && child.get_style("color").is_none() {
                LINK_COLOR
            } else { computed.color.clone() };
            out.push(Piece::Text {
                text: entities::decode_html_entities(text),
                preserve: styled.style_for(node, "white-space").is_some_and(|d| matches!(&d.value, crate::css::Value::Keyword(value) if value.eq_ignore_ascii_case("pre"))),
                href: href.map(str::to_string),
                style: Arc::new(TextStyle::from(&computed)),
                color,
            });
        }
        crate::dom::NodeType::Element { tag_name, .. } => {
            let tag = tag_name.to_lowercase();
            if NOT_RENDERED.contains(&tag.as_str()) {
                return;
            }
            if tag == "br" {
                out.push(Piece::Break);
                return;
            }
            let own = if tag == "a" { node.get_attribute("href") } else { None };
            let href = own.or(href);
            for child in node.children() {
                flatten_inline(child, styled, href, engine, out);
            }
        }
        _ => {}
    }
}

/// A piece of a line, ready to paint.
#[derive(Clone, Debug, PartialEq)]
pub struct Fragment {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub href: Option<String>,
    pub style: Arc<TextStyle>,
    pub color: super::Color,
}

/// Lays inline pieces out in lines from (`x`, `y`) up to `right`. Returns
/// the fragments and the height used.
fn layout_inline(
    pieces: &[Piece],
    x: f32,
    y: f32,
    right: f32,
    width: &dyn Fn(&str, &TextStyle) -> f32,
    line_height: f32,
) -> (Vec<Fragment>, f32) {
    let mut fragments: Vec<Fragment> = Vec::new();
    let mut cursor = x;
    let mut line_y = y;
    let mut current_height = line_height;
    let mut ascent = 0.0f32;
    let mut line_start = 0;
    let mut used = false;
    let mut space = false;
    for piece in pieces {
        let (text, preserve, href, style, color) = match piece {
            Piece::Break => {
                line_y += current_height;
                current_height = line_height;
                ascent = 0.0;
                line_start = fragments.len();
                cursor = x;
                space = false;
                used = true;
                continue;
            }
            Piece::Text { text, preserve, href, style, color } => (text, preserve, href, style, color),
        };
        let space_width = (width("a a", style) - width("aa", style)).max(0.0);
        if *preserve {
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            for segment in normalized.split_inclusive(['\n', '\t']) {
                let run = segment.strip_suffix(['\n', '\t']).unwrap_or(segment);
                let run_ascent = style.size * 0.8;
                if run_ascent > ascent {
                    for f in &mut fragments[line_start..] { f.y += run_ascent - ascent; }
                    ascent = run_ascent;
                }
                current_height = current_height.max(style.line_height).max(ascent + style.size * 0.2);
                used = true;
                if !run.is_empty() {
                    let advance = width(run, style);
                    fragments.push(Fragment {
                        text: run.into(), x: cursor, y: line_y + ascent - run_ascent,
                        width: advance, href: href.clone(), style: style.clone(), color: color.clone(),
                    });
                    cursor += advance;
                }
                if segment.ends_with('\t') {
                    // Default tab stops are eight space advances from line start.
                    let stop = (space_width * 8.0).max(1.0);
                    cursor = x + (((cursor - x) / stop).floor() + 1.0) * stop;
                } else if segment.ends_with('\n') {
                    line_y += current_height;
                    current_height = line_height;
                    ascent = 0.0;
                    line_start = fragments.len();
                    cursor = x;
                }
            }
            space = false;
            continue;
        }
        if text.starts_with(char::is_whitespace) { space = true; }
        let mut current: Option<usize> = None;
        for word in text.split_whitespace() {
            let word_width = width(word, style);
            let mut gap = if space && cursor > x { space_width } else { 0.0 };
            let end = current.map_or(cursor + gap + word_width, |i| {
                let fragment: &Fragment = &fragments[i];
                let separator = if gap > 0.0 { " " } else { "" };
                fragment.x + width(&format!("{}{separator}{word}", fragment.text), style)
            });
            if cursor > x && end > right {
                line_y += current_height;
                current_height = line_height;
                ascent = 0.0;
                line_start = fragments.len();
                cursor = x;
                gap = 0.0;
                current = None;
            }
            // Rune draws text at y + 0.8 * size. Align that baseline across
            // differently sized runs and reserve enough height for the line.
            let run_ascent = style.size * 0.8;
            if run_ascent > ascent {
                for f in &mut fragments[line_start..] { f.y += run_ascent - ascent; }
                ascent = run_ascent;
            }
            current_height = current_height.max(style.line_height).max(ascent + style.size * 0.2);
            used = true;
            match current.and_then(|i| fragments.get_mut(i)) {
                Some(fragment) => {
                    if gap > 0.0 { fragment.text.push(' '); }
                    fragment.text.push_str(word);
                    // Measure the whole run: kerning and shaping are not
                    // additive over independently measured words.
                    fragment.width = width(&fragment.text, style);
                    cursor = fragment.x + fragment.width;
                }
                None => {
                    fragments.push(Fragment {
                        text: word.to_string(), x: cursor + gap,
                        y: line_y + ascent - run_ascent,
                        width: word_width, href: href.clone(),
                        style: style.clone(), color: color.clone(),
                    });
                    current = Some(fragments.len() - 1);
                    cursor += gap + word_width;
                }
            }
            space = true;
        }
        space = text.ends_with(char::is_whitespace) || (space && text.trim().is_empty());
    }
    let height = if used { line_y - y + current_height } else { 0.0 };
    (fragments, height)
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Greedy word wrap at `max_width`, breaking words that do not fit a line.
fn wrap_text(text: &str, max_width: f32, width: &dyn Fn(&str) -> f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let mut word = word.to_string();
        // A word wider than a whole line is cut where it stops fitting.
        while width(&word) > max_width && word.chars().count() > 1 {
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            let mut cut = 1;
            let chars: Vec<char> = word.chars().collect();
            while cut < chars.len() && width(&chars[..=cut].iter().collect::<String>()) <= max_width {
                cut += 1;
            }
            lines.push(chars[..cut].iter().collect());
            word = chars[cut..].iter().collect();
        }
        let candidate = if line.is_empty() {
            word.clone()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && width(&candidate) > max_width {
            lines.push(std::mem::take(&mut line));
            line = word;
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn attribute_length(node: &StyledNode, name: &str) -> Option<f32> {
    node.node.get_attribute(name).and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
}

pub struct RenderTree {
    root: RenderNode,
}

pub struct RenderNode {
    node: StyledNode,
    children: Vec<RenderNode>,
    bounds: Bounds,
    /// Wrapped lines of a text node.
    lines: Vec<String>,
    line_height: f32,
    /// Lines of the inline content directly inside this block.
    fragments: Vec<Fragment>,
    text_color: super::Color,
    text_style: Option<Arc<TextStyle>>,
    hidden: bool,
}

#[derive(Clone, Copy)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RenderTree {
    pub fn new(styled_node: StyledNode) -> Self {
        Self {
            root: RenderNode::new(styled_node),
        }
    }
    
    /// Build a RenderTree recursively from a StyledNode
    pub fn build_from_styled_node(styled_node: &StyledNode, x: f32, y: f32, layout_engine: &mut crate::rendering::layout::LayoutEngine) -> Self {
        log::debug!(target: "tree", "Building RenderTree with viewport {}x{}", layout_engine.viewport_width(), layout_engine.viewport_height());
        let mut root = RenderNode::new(styled_node.clone());
        Self::build_render_node_recursive(&mut root, styled_node, x + PAGE_INSET, y + PAGE_INSET, layout_engine);
        Self { root }
    }

    /// Lays out `styled_node` with its top-left margin edge at (`x`, `y`) and
    /// returns its outer height, margins included.
    fn build_render_node_recursive(
        render_node: &mut RenderNode,
        styled_node: &StyledNode,
        x: f32,
        y: f32,
        layout_engine: &mut crate::rendering::layout::LayoutEngine,
    ) -> f32 {
        let computed = layout_engine.compute_style(styled_node);
        render_node.text_color = computed.color.clone();
        let text_style = Arc::new(TextStyle::from(&computed));
        render_node.text_style = Some(text_style.clone());
        let line_height = match computed.line_height {
            crate::rendering::layout::LineHeight::Normal => computed.font_size * 1.5,
            crate::rendering::layout::LineHeight::Number(n) => computed.font_size * n,
            crate::rendering::layout::LineHeight::Length(h) => h,
        };
        render_node.line_height = line_height;
        let right_edge = layout_engine.viewport_width() as f32 - PAGE_INSET;

        match styled_node.node.node_type() {
            crate::dom::NodeType::Text(text) => {
                let collapsed = collapse_whitespace(text);
                if collapsed.is_empty() {
                    render_node.set_bounds(Bounds { x, y, width: 0.0, height: 0.0 });
                    return 0.0;
                }
                use crate::html::entities;
                let decoded = entities::decode_html_entities(&collapsed);
                let size = computed.font_size;
                let measure = |t: &str| layout_engine.styled_text_width(t, &text_style);
                let lines = wrap_text(&decoded, (right_edge - x).max(size), &measure);
                let width = lines.iter().map(|l| measure(l)).fold(0.0f32, f32::max);
                let height = lines.len() as f32 * line_height;
                render_node.lines = lines;
                render_node.set_bounds(Bounds { x, y, width, height });
                return height;
            }
            crate::dom::NodeType::Element { tag_name, .. } => {
                let tag = tag_name.to_lowercase();
                if NOT_RENDERED.contains(&tag.as_str())
                    || matches!(computed.display, crate::rendering::layout::Display::None)
                {
                    render_node.hidden = true;
                    render_node.set_bounds(Bounds { x, y, width: 0.0, height: 0.0 });
                    return 0.0;
                }
                let replaced = match tag.as_str() {
                    "img" => Some((
                        attribute_length(styled_node, "width").unwrap_or(DEFAULT_IMAGE_SIZE),
                        attribute_length(styled_node, "height").unwrap_or(DEFAULT_IMAGE_SIZE),
                    )),
                    "button" | "input" => Some((BUTTON_WIDTH, BUTTON_HEIGHT)),
                    _ => None,
                };
                if let Some((width, height)) = replaced {
                    let top = y + computed.margin.top;
                    render_node.set_bounds(Bounds { x: x + computed.margin.left, y: top, width, height });
                    return computed.margin.top + height + computed.margin.bottom;
                }
            }
            _ => {}
        }

        let block_x = x + computed.margin.left;
        let top = y + computed.margin.top;
        let content_x = block_x + computed.padding.left;
        let mut current_y = top + computed.padding.top;
        let mut max_width: f32 = 0.0;

        let children = styled_node.node.children();
        let right = right_edge - computed.margin.right - computed.padding.right;
        let mut i = 0;
        while i < children.len() {
            // A run of text and inline elements flows as lines.
            if is_inline(&children[i]) {
                let start = i;
                while i < children.len() && is_inline(&children[i]) {
                    i += 1;
                }
                let mut pieces = Vec::new();
                for child in &children[start..i] {
                    flatten_inline(child, styled_node, None, layout_engine, &mut pieces);
                }
                let measure = |t: &str, style: &TextStyle| layout_engine.styled_text_width(t, style);
                let (fragments, height) =
                    layout_inline(&pieces, content_x, current_y, right, &measure, line_height);
                for f in &fragments {
                    max_width = max_width.max(f.x + f.width - content_x);
                }
                render_node.fragments.extend(fragments);
                current_y += height;
                continue;
            }
            let child = &children[i];
            i += 1;
            let styled_child = styled_node.child(child.clone());
            let mut child_render_node = RenderNode::new(styled_child.clone());
            let outer = Self::build_render_node_recursive(&mut child_render_node, &styled_child, content_x, current_y, layout_engine);
            current_y += outer;
            max_width = max_width.max(child_render_node.bounds().width);
            render_node.add_child(child_render_node);
        }

        let height = current_y - top + computed.padding.bottom;
        let width = (right_edge - block_x - computed.margin.right).max(max_width).max(0.0);
        render_node.set_bounds(Bounds { x: block_x, y: top, width, height });
        computed.margin.top + height + computed.margin.bottom
    }

    pub fn root(&self) -> &RenderNode {
        &self.root
    }
    
    pub fn build_display_list(&self) -> DisplayList {
        let mut display_list = DisplayList::new();
        self.root.build_display_list(&mut display_list);
        display_list
    }
}

impl RenderNode {
    pub fn new(node: StyledNode) -> Self {
        Self {
            node,
            children: Vec::new(),
            bounds: Bounds {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            },
            lines: Vec::new(),
            line_height: 0.0,
            fragments: Vec::new(),
            text_color: TEXT_COLOR,
            text_style: None,
            hidden: false,
        }
    }
    
    pub fn add_child(&mut self, child: RenderNode) {
        self.children.push(child);
    }
    
    pub fn node(&self) -> &StyledNode {
        &self.node
    }
    
    pub fn children(&self) -> &[RenderNode] {
        &self.children
    }
    
    pub fn bounds(&self) -> &Bounds {
        &self.bounds
    }
    
    pub fn set_bounds(&mut self, bounds: Bounds) {
        self.bounds = bounds;
    }
    
    fn build_display_list(&self, display_list: &mut DisplayList) {
        if self.hidden { return; }
        match self.node.node.node_type() {
            crate::dom::NodeType::Text(_) => {
                for (i, line) in self.lines.iter().enumerate() {
                    display_list.add_item(super::DisplayItem::Text {
                        content: line.clone(),
                        x: self.bounds.x,
                        y: self.bounds.y + i as f32 * self.line_height,
                        color: self.text_color.clone(),
                        style: self.text_style.clone().expect("laid out text has a style"),
                    });
                }
            }
            crate::dom::NodeType::Element { tag_name, .. } => {
                let tag_lower = tag_name.to_lowercase();
                if NOT_RENDERED.contains(&tag_lower.as_str()) {
                    return;
                }
                
                // Handle special elements
                match tag_lower.as_str() {
                    "img" => {
                        let img_url = self.node.node.get_attribute("src").unwrap_or("").to_string();
                        let alt_text = self.node.node.get_attribute("alt").unwrap_or("").to_string();
                        let img_width = self.node.node.get_attribute("width")
                            .and_then(|w| w.parse::<f32>().ok())
                            .unwrap_or(200.0);
                        let img_height = self.node.node.get_attribute("height")
                            .and_then(|h| h.parse::<f32>().ok())
                            .unwrap_or(200.0);
                        
                        display_list.add_item(super::DisplayItem::Image {
                            url: img_url,
                            x: self.bounds.x,
                            y: self.bounds.y,
                            width: img_width,
                            height: img_height,
                            alt: alt_text,
                        });
                    }
                    "button" | "input" => {
                        let button_text = if tag_lower == "button" {
                            let mut text = String::new();
                            for child in self.node.node.children() {
                                if let crate::dom::NodeType::Text(t) = child.node_type() {
                                    text.push_str(t.trim());
                                }
                            }
                            if text.is_empty() {
                                self.node.node.get_attribute("value").unwrap_or("Button").to_string()
                            } else {
                                text
                            }
                        } else {
                            self.node.node.get_attribute("value")
                                .or_else(|| self.node.node.get_attribute("placeholder"))
                                .unwrap_or("Input")
                                .to_string()
                        };
                        
                        let button_width = 120.0;
                        let button_height = 32.0;
                        
                        display_list.add_item(super::DisplayItem::Button {
                            text: button_text,
                            x: self.bounds.x,
                            y: self.bounds.y,
                            width: button_width,
                            height: button_height,
                        });
                    }
                    _ => {
                        // For block elements, add rectangle if needed
                        if matches!(tag_lower.as_str(), "div" | "section" | "article" | "header" | "footer" | "main") 
                            && self.bounds.width > 0.0 && self.bounds.height > 0.0 {
                            // Only add non-white rectangles for debugging
                            display_list.add_item(super::DisplayItem::Rectangle {
                                x: self.bounds.x,
                                y: self.bounds.y,
                                width: self.bounds.width,
                                height: self.bounds.height,
                                color: super::Color { r: 255, g: 255, b: 255, a: 255 },
                            });
                        }
                    }
                }
                
                for f in &self.fragments {
                    display_list.add_item(super::DisplayItem::Text {
                        content: f.text.clone(),
                        x: f.x,
                        y: f.y,
                        color: f.color.clone(),
                        style: f.style.clone(),
                    });
                    if let Some(href) = &f.href {
                        display_list.add_item(super::DisplayItem::Link {
                            href: href.clone(),
                            x: f.x,
                            y: f.y,
                            width: f.width,
                            height: f.style.line_height.max(f.style.size),
                        });
                    }
                }

                // Process children
                for child in &self.children {
                    child.build_display_list(display_list);
                }
            }
            _ => {
                for child in &self.children {
                    child.build_display_list(display_list);
                }
            }
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::DisplayItem;

    #[test]
    fn svg_paths_do_not_leak_source_markup_into_surrounding_links() {
        let runs=texts("<p><a href='/repo'><svg><path d='M0 0 L10 10'/></svg>Repository</a></p><p>After</p>",800);
        assert_eq!(runs.iter().map(|r|r.0.as_str()).collect::<Vec<_>>(),["Repository","After"]);
    }

    #[test]
    fn preformatted_code_keeps_lines_indentation_tabs_and_inline_styles() {
        let dom = crate::html::parser::Parser::new("<pre>if yes:\n  <span>print('ok')</span>\n\tend</pre>".into()).parse();
        let sheet = crate::css::parser::CssParser::new("pre {font-size:16px} span {color:red}".into()).parse();
        let styled = crate::css::style::StyleEngine::new(sheet).apply_styles(dom.root().unwrap());
        let mut engine = crate::rendering::layout::LayoutEngine::new(80,600);
        let list = RenderTree::build_from_styled_node(&styled,0.0,0.0,&mut engine).build_display_list();
        let runs: Vec<_> = list.items().iter().filter_map(|item| match item {
            DisplayItem::Text {content,x,y,color,..} => Some((content.as_str(),*x,*y,color.rgba())),_=>None,
        }).collect();
        assert_eq!(runs.iter().map(|r|r.0).collect::<Vec<_>>(), ["if yes:","  ","print('ok')","end"]);
        assert!(runs[1].2 > runs[0].2);
        assert_eq!(runs[1].2,runs[2].2);
        assert!(runs[2].1 > runs[1].1);
        assert_eq!(runs[2].3,(255,0,0,255));
        assert!(runs[3].2 > runs[2].2);
        assert!((runs[3].1-runs[0].1-8.0*16.0*0.55).abs()<0.1);
    }

    #[test]
    fn author_white_space_overrides_pre_default_and_inherits_to_spans() {
        for (html,css,expected) in [
            ("<pre>a\n  <span>b</span></pre>","pre{white-space:normal}",vec!["a","b"]),
            ("<div>a\n  <span>b</span></div>","div{white-space:pre}",vec!["a","  ","b"]),
        ] {
            let dom = crate::html::parser::Parser::new(html.into()).parse();
            let sheet = crate::css::parser::CssParser::new(css.into()).parse();
            let styled=crate::css::style::StyleEngine::new(sheet).apply_styles(dom.root().unwrap());
            let mut engine=crate::rendering::layout::LayoutEngine::new(800,600);
            let list=RenderTree::build_from_styled_node(&styled,0.0,0.0,&mut engine).build_display_list();
            let runs:Vec<_>=list.items().iter().filter_map(|i|match i{DisplayItem::Text{content,y,..}=>Some((content.as_str(),*y)),_=>None}).collect();
            assert_eq!(runs.iter().map(|r|r.0).collect::<Vec<_>>(),expected);
            if css.contains("normal") { assert_eq!(runs[0].1,runs[1].1); } else { assert!(runs[1].1>runs[0].1); }
        }
    }

    #[test]
    fn stylesheet_colors_reach_paint_and_hidden_images_are_not_emitted() {
        let dom = crate::html::parser::Parser::new(
            "<div><p>colored<span class='hidden'>inline secret</span></p><img class='hidden' src='hidden.png'><div class='hidden'>secret</div></div>".into(),
        ).parse();
        let sheet = crate::css::parser::CssParser::new(
            "div { color: red } .hidden { display: none }".into(),
        ).parse();
        let styled = crate::css::style::StyleEngine::new(sheet).apply_styles(dom.root().expect("root"));
        let mut engine = crate::rendering::layout::LayoutEngine::new(800, 600);
        let list = RenderTree::build_from_styled_node(&styled, 0.0, 0.0, &mut engine).build_display_list();
        let painted: Vec<_> = list.items().iter().filter_map(|item| match item {
            DisplayItem::Text { content, color, .. } => Some((content.as_str(), color.rgba())),
            _ => None,
        }).collect();
        assert_eq!(painted, [("colored", (255, 0, 0, 255))]);
        assert!(!list.items().iter().any(|item| matches!(item, DisplayItem::Image { .. })));
    }

    #[test]
    fn inline_styles_reach_measurement_paint_and_line_boxes() {
        struct Measure;
        impl super::super::TextMeasure for Measure {
            fn width(&self, _: &str, _: f32) -> f32 { panic!("lost font metadata") }
            fn width_styled(&self, text: &str, style: &TextStyle) -> f32 {
                assert_eq!(style.families, ["monospace"]);
                text.chars().count() as f32 * style.size
            }
        }
        let dom = crate::html::parser::Parser::new(
            "<p>one <span>\u{d070}</span> two</p><p>next</p>".into(),
        ).parse();
        let sheet = crate::css::parser::CssParser::new(
            "p { font-family: monospace; font-size: 10px; line-height: 1.5 } span { font-size: 30px; font-weight: 700; color: red }".into(),
        ).parse();
        let styled = crate::css::style::StyleEngine::new(sheet).apply_styles(dom.root().unwrap());
        let mut engine = crate::rendering::layout::LayoutEngine::new(800, 600);
        engine.set_text_measure(Arc::new(Measure));
        let list = RenderTree::build_from_styled_node(&styled, 0.0, 0.0, &mut engine).build_display_list();
        let runs: Vec<_> = list.items().iter().filter_map(|item| match item {
            DisplayItem::Text { content, y, color, style, .. } => Some((content.as_str(), *y, color, style)),
            _ => None,
        }).collect();
        assert_eq!(runs.len(), 4);
        assert_eq!(runs[1].0, "\u{d070}");
        assert_eq!(runs[1].2.rgba(), (255, 0, 0, 255));
        assert_eq!(runs[1].3.size, 30.0);
        assert_eq!(runs[1].3.weight, 700);
        assert_eq!(runs[1].3.line_height, 45.0);
        assert_eq!(runs[0].1 + runs[0].3.size * 0.8, runs[1].1 + runs[1].3.size * 0.8);
        assert!(runs[3].1 >= runs[1].1 + 45.0);
    }

    #[test]
    fn large_inline_text_wraps_with_its_own_measurement() {
        let dom = crate::html::parser::Parser::new("<p>a <span>big big</span></p>".into()).parse();
        let sheet = crate::css::parser::CssParser::new("span { font-size: 40px }".into()).parse();
        let styled = crate::css::style::StyleEngine::new(sheet).apply_styles(dom.root().unwrap());
        let mut engine = crate::rendering::layout::LayoutEngine::new(100, 600);
        let list = RenderTree::build_from_styled_node(&styled, 0.0, 0.0, &mut engine).build_display_list();
        let ys: Vec<_> = list.items().iter().filter_map(|item| match item {
            DisplayItem::Text { content, y, .. } if content == "big" => Some(*y), _ => None,
        }).collect();
        assert_eq!(ys.len(), 2);
        assert!(ys[1] >= ys[0] + 60.0);
    }

    fn texts(html: &str, viewport_width: u32) -> Vec<(String, f32)> {
        let mut parser = crate::html::parser::Parser::new(html.to_string());
        let dom = parser.parse();
        let root = dom.root().expect("parsed document has a root");
        let styled = StyledNode::new(root.clone());
        let mut engine = crate::rendering::layout::LayoutEngine::new(viewport_width, 600);
        let tree = RenderTree::build_from_styled_node(&styled, 0.0, 0.0, &mut engine);
        tree.build_display_list()
            .items()
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Text { content, y, .. } => Some((content.clone(), *y)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn head_and_script_content_is_not_painted() {
        let out = texts(
            "<html><head><title>T</title><style>p{color:red}</style></head><body><p>Hi</p><script>var x = 1;</script></body></html>",
            800,
        );
        assert_eq!(out.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["Hi"]);
    }

    #[test]
    fn sibling_blocks_stack_vertically() {
        let out = texts("<html><body><h1>One</h1><p>Two</p><p>Three</p></body></html>", 800);
        assert_eq!(out.len(), 3);
        assert!(out[0].1 < out[1].1 && out[1].1 < out[2].1, "{:?}", out);
    }

    #[test]
    fn long_text_wraps_to_viewport() {
        let words = "word ".repeat(100);
        let out = texts(&format!("<html><body><p>{}</p></body></html>", words), 400);
        assert!(out.len() > 1, "{:?}", out);
        assert!(out.windows(2).all(|w| w[0].1 < w[1].1));
    }

    fn items(html: &str, viewport_width: u32) -> Vec<DisplayItem> {
        let mut parser = crate::html::parser::Parser::new(html.to_string());
        let dom = parser.parse();
        let root = dom.root().expect("parsed document has a root");
        let styled = StyledNode::new(root.clone());
        let mut engine = crate::rendering::layout::LayoutEngine::new(viewport_width, 600);
        RenderTree::build_from_styled_node(&styled, 0.0, 0.0, &mut engine)
            .build_display_list()
            .items()
            .to_vec()
    }

    #[test]
    fn links_stay_in_their_sentence() {
        let out = texts(
            "<html><body><p>Read <a href='/docs'>the docs</a> first.</p></body></html>",
            800,
        );
        let ys: Vec<f32> = out.iter().map(|(_, y)| *y).collect();
        assert_eq!(out.len(), 3, "{:?}", out);
        assert!(ys.iter().all(|y| *y == ys[0]), "one line: {:?}", out);
        assert_eq!(out[1].0, "the docs");
    }

    #[test]
    fn links_get_a_region_with_their_href() {
        let all = items(
            "<html><body><p>See <a href='/x?y=1'>this <b>page</b></a>.</p></body></html>",
            800,
        );
        let links: Vec<&str> = all
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Link { href, .. } => Some(href.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(links, ["/x?y=1", "/x?y=1"], "both pieces of the link");
    }

    #[test]
    fn spaces_between_pieces_are_kept_once() {
        let out = texts("<html><body><p>a <b>b</b> c<i>d</i></p></body></html>", 800);
        let words: Vec<&str> = out.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(words, ["a", "b", "c", "d"]);
        let xs: Vec<f32> = all_x(&out_items("<html><body><p>a <b>b</b> c<i>d</i></p></body></html>"));
        assert!(xs[1] > xs[0] && xs[2] > xs[1] && xs[3] > xs[2]);
    }

    fn out_items(html: &str) -> Vec<DisplayItem> {
        items(html, 800)
    }

    fn all_x(items: &[DisplayItem]) -> Vec<f32> {
        items
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Text { x, .. } => Some(*x),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn wrapping_follows_the_given_measure() {
        let narrow = |t: &str| t.chars().count() as f32 * 2.0;
        let wide = |t: &str| t.chars().count() as f32 * 20.0;
        let text = "one two three four five six";
        assert_eq!(wrap_text(text, 100.0, &narrow).len(), 1);
        assert!(wrap_text(text, 100.0, &wide).len() > 3);
    }

    #[test]
    fn a_space_after_a_link_is_kept() {
        let html = "<html><body><p>Go <a href='x'>here</a> or <b>bold</b> <i>it</i>.</p></body></html>";
        let all = items(html, 800);
        let texts: Vec<(String, f32)> = all
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Text { content, x, .. } => Some((content.clone(), *x)),
                _ => None,
            })
            .collect();
        let width = |t: &str| t.chars().count() as f32 * 16.0 * 0.55;
        let ends = |i: usize| texts[i].1 + width(&texts[i].0);
        assert_eq!(texts.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["Go", "here", "or", "bold", "it", "."]);
        assert!(texts[2].1 > ends(1) + 1.0, "space after the link: {texts:?}");
        assert!(texts[4].1 > ends(3) + 1.0, "space between inline elements: {texts:?}");
    }

    #[test]
    fn br_starts_a_new_line() {
        let out = texts("<html><body><p>one<br>two</p></body></html>", 800);
        assert_eq!(out.len(), 2);
        assert!(out[1].1 > out[0].1);
    }

    #[test]
    fn wrap_splits_words_longer_than_a_line() {
        let ten = |t: &str| t.chars().count() as f32 * 10.0;
        let lines = wrap_text("abcdefghij", 40.0, &ten);
        assert_eq!(lines, ["abcd", "efgh", "ij"]);
    }
}
