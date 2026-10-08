use crate::css::style::StyledNode;
use super::DisplayList;

/// Elements whose content is never painted.
const NOT_RENDERED: &[&str] = &[
    "head", "script", "style", "meta", "link", "title", "noscript", "template",
];
/// Page margin on every side, like the default `body` margin.
const PAGE_INSET: f32 = 8.0;
/// Estimated advance of one character, in ems, until real font metrics exist.
const CHAR_WIDTH_EM: f32 = 0.55;
const DEFAULT_IMAGE_SIZE: f32 = 200.0;
const BUTTON_WIDTH: f32 = 120.0;
const BUTTON_HEIGHT: f32 = 32.0;

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Greedy word wrap at `max_width`, breaking words that do not fit a line.
fn wrap_text(text: &str, max_width: f32, char_width: f32) -> Vec<String> {
    let max_chars = ((max_width / char_width).floor() as usize).max(1);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut line_len = 0;
    for word in text.split(' ') {
        let mut word: Vec<char> = word.chars().collect();
        while word.len() > max_chars {
            if line_len > 0 {
                lines.push(std::mem::take(&mut line));
                line_len = 0;
            }
            let rest = word.split_off(max_chars);
            lines.push(word.into_iter().collect());
            word = rest;
        }
        let needed = if line_len == 0 { word.len() } else { line_len + 1 + word.len() };
        if needed > max_chars && line_len > 0 {
            lines.push(std::mem::take(&mut line));
            line_len = 0;
        }
        if line_len > 0 {
            line.push(' ');
            line_len += 1;
        }
        line.extend(word.iter());
        line_len += word.len();
    }
    if line_len > 0 {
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
                let char_width = computed.font_size * CHAR_WIDTH_EM;
                let lines = wrap_text(&decoded, (right_edge - x).max(char_width), char_width);
                let width = lines
                    .iter()
                    .map(|l| l.chars().count() as f32 * char_width)
                    .fold(0.0f32, f32::max);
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

        for child in styled_node.node.children() {
            let styled_child = crate::css::style::StyledNode::new(child.clone());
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
        match self.node.node.node_type() {
            crate::dom::NodeType::Text(_) => {
                for (i, line) in self.lines.iter().enumerate() {
                    display_list.add_item(super::DisplayItem::Text {
                        content: line.clone(),
                        x: self.bounds.x,
                        y: self.bounds.y + i as f32 * self.line_height,
                        color: super::Color { r: 0, g: 0, b: 0, a: 255 },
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

    #[test]
    fn wrap_splits_words_longer_than_a_line() {
        let lines = wrap_text("abcdefghij", 40.0, 10.0);
        assert_eq!(lines, ["abcd", "efgh", "ij"]);
    }
}
