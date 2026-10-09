mod css;
mod dom;
mod html;
pub mod logger;
mod networking;
pub mod rendering;
#[cfg(feature = "legacy-js")]
mod javascript;
mod script;

use log::{debug, info, trace};
use std::error::Error;

pub struct Browser {
    config: BrowserConfig,
    networking: networking::NetworkManager,
    renderer: rendering::Renderer,
    script: Box<dyn script::ScriptEngine>,
    title: Option<String>,
    console: Option<std::sync::mpsc::Sender<(String, String)>>,
}

#[derive(Clone)]
pub struct BrowserConfig {
    pub headless: bool,
    pub debug: bool,
    pub enable_javascript: bool,
}

impl Browser {
    pub fn new(config: BrowserConfig) -> Result<Self, Box<dyn Error>> {
        let config_clone = config.clone();
        let mut browser = Self {
            config,
            networking: networking::NetworkManager::new()?,
            renderer: rendering::Renderer::new(config_clone.headless)?,
            script: script::default_engine(),
            title: None,
            console: None,
        };
        
        // In headless mode, use a reasonable default viewport size for layout calculations
        // This is needed for proper text extraction and layout, even without visual rendering
        if config_clone.headless {
            // Use a standard desktop viewport size for headless mode
            browser.set_viewport_size(1920, 1080);
        }
        // In GUI mode, viewport will be set by the GUI when window size is known
        
        Ok(browser)
    }

    pub fn set_viewport_size(&mut self, width: u32, height: u32) {
        self.renderer.set_viewport_size(width, height);
    }

    /// Measures text the way the embedder will draw it; without this,
    /// layout guesses widths from character counts.
    pub fn set_text_measure(&mut self, measure: std::sync::Arc<dyn rendering::TextMeasure>) {
        self.renderer.set_text_measure(measure);
    }

    /// Script errors go to the console as well, as `("error", message)`.
    fn report_script_error(&self, message: &str) {
        if let Some(console) = &self.console {
            let _ = console.send(("error".to_string(), message.to_string()));
        }
    }

    /// The `<title>` of the last loaded page, whitespace collapsed.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Forwards `console.*` calls from page scripts as `(level, message)`.
    pub fn set_console_log_sender(&mut self, sender: std::sync::mpsc::Sender<(String, String)>) {
        self.console = Some(sender.clone());
        self.script.set_console_sender(sender);
    }
    
    pub async fn load_url(&mut self, url: &str) -> Result<(crate::rendering::DisplayList, String), Box<dyn Error>> {
        println!("\n[*] Loading: {}", url);
        info!(target: "browser", "Starting request for URL: {}", url);

        let response = self.networking.fetch(url).await?;
        println!("[+] Status: {}", response.status.code);

        let raw_content = String::from_utf8_lossy(&response.body);

        // Print raw content only in headless mode (for debugging)
        if self.config.headless {
            println!("\n[+] Raw HTML Content:");
            println!("{}", "=".repeat(80));
            println!("{}", raw_content);
            println!("{}", "=".repeat(80));
        }

        // Use the full HTML content as-is - the parser should handle DOCTYPE, comments, etc.
        let html_content = raw_content.to_string();

        log::trace!(target: "browser", "Parsed HTML content (first 500 chars): {}",
            html_content.chars().take(500).collect::<String>());
        if html_content.len() > 500 {
            log::trace!(target: "browser", "HTML content truncated (total length: {} chars)", html_content.len());
        }

        debug!(target: "browser", "Starting HTML parsing");
        let mut parser = html::parser::Parser::new(html_content);
        let dom = parser.parse();

        let dom_root = dom.root().ok_or("No root node found")?;
        self.title = self
            .find_first_element(dom_root, "title")
            .map(|t| {
                let text: String = t
                    .children()
                    .iter()
                    .filter_map(|c| match c.node_type() {
                        dom::NodeType::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            })
            .filter(|t| !t.is_empty());
        let root_node = self
            .find_first_element(dom_root, "html")
            .unwrap_or(dom_root);
        
        // Wrap DOM root in Rc<RefCell<>> for shared mutable access
        use std::rc::Rc;
        use std::cell::RefCell;
        let shared_dom_root = Rc::new(RefCell::new(root_node.clone()));

        if self.config.enable_javascript {
            self.script.bind_document(Rc::clone(&shared_dom_root));

            self.execute_inline_scripts(&*shared_dom_root.borrow());
            if let Ok(base_uri) = crate::networking::Uri::parse(url) {
                self.execute_external_scripts(&*shared_dom_root.borrow(), &base_uri, false).await;
                self.execute_external_scripts(&*shared_dom_root.borrow(), &base_uri, true).await;
            }
            if let Err(e) = self.script.dom_content_loaded() {
                log::warn!(target: "javascript", "Error firing DOMContentLoaded: {}", e);
            }
        }

        // Use the shared DOM root for rendering (may have been modified by JS)
        let root = shared_dom_root.borrow();
        

        // Add debug information about the root node
        log::trace!(target: "browser", "DOM Root Node Info - Tag: {:?}, Children count: {}", root.node_type(), root.children().len());

        // Print first level children
        for (i, child) in root.children().iter().enumerate() {
            log::trace!(target: "browser", "Child {}: {:?}", i, child.node_type());
        }

        // Continue with DOM structure printing
        log::trace!(target: "browser", "Parsed DOM Structure:");
        self.print_dom_structure(&*root, 0);

        debug!(target: "browser", "Found root node with {} children", root.children().len());

        // Parse CSS
        let base_uri = crate::networking::Uri::parse(url).ok();
        let stylesheet = self.load_stylesheets(&*root, base_uri.as_ref()).await;
        log::info!(target: "browser", "Loaded stylesheet with {} rules", stylesheet.rules().len());
        let style_engine = css::style::StyleEngine::new(stylesheet);
        let styled_dom = style_engine.apply_styles(&*root);

        // Create display list and render using RenderTree
        // Log viewport size before layout
        log::info!(target: "browser", "About to compute layout, viewport should be set");
        let render_tree = self.renderer.build_render_tree(&styled_dom);
        let display_list = render_tree.build_display_list();
        self.renderer.paint(&display_list)?;

        // Print text content (trace level)
        log::trace!(target: "browser", "Page Content:");
        self.extract_content(&*root);

        Ok((display_list, self.extract_text_content(&*root)))
    }
    
    pub fn extract_text_content(&self, node: &dom::Node) -> String {
        let mut text = String::new();
        self.extract_text_content_recursive(node, &mut text);
        text
    }
    
    fn extract_text_content_recursive(&self, node: &dom::Node, text: &mut String) {
        match node.node_type() {
            dom::NodeType::Element { tag_name, .. } => {
                // Skip non-content elements
                if matches!(tag_name.as_str(), "script" | "style" | "meta" | "link" | "head") {
                    return;
                }
                
                // Process children
                for child in node.children() {
                    self.extract_text_content_recursive(child, text);
                }
                
                // Add newlines after block elements
                if matches!(
                    tag_name.as_str(),
                    "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" |
                    "article" | "section" | "header" | "footer" | "br" |
                    "ul" | "ol" | "li" | "table" | "tr" | "form"
                ) {
                    text.push('\n');
                }
            }
            dom::NodeType::Text(content) => {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    let decoded = html::entities::decode_html_entities(trimmed);
                    if !decoded.trim().is_empty() {
                        if !text.is_empty() && !text.ends_with('\n') && !text.ends_with(' ') {
                            text.push(' ');
                        }
                        text.push_str(&decoded);
                    }
                }
            }
            _ => {}
        }
    }

    fn find_first_element<'a>(&self, node: &'a dom::Node, tag_name: &str) -> Option<&'a dom::Node> {
        match node.node_type() {
            dom::NodeType::Element { tag_name: t, .. } if t.eq_ignore_ascii_case(tag_name) => {
                return Some(node);
            }
            _ => {}
        }

        for child in node.children() {
            if let Some(found) = self.find_first_element(child, tag_name) {
                return Some(found);
            }
        }

        None
    }

    fn extract_content(&self, node: &dom::Node) {
        match node.node_type() {
            dom::NodeType::Element {
                tag_name,
                attributes,
                ..
            } => {
                trace!(target: "browser", "Processing element: {} with {} children", 
                    tag_name, node.children().len());

                // Skip non-content elements
                if matches!(tag_name.as_str(), "script" | "style" | "meta" | "link") {
                    debug!(target: "browser", "Skipping non-content element: {}", tag_name);
                    return;
                }

                // Handle title specially
                if tag_name == "title" {
                    if let Some(first_child) = node.children().first() {
                        if let dom::NodeType::Text(text) = first_child.node_type() {
                            println!("\nTitle: {}\n", text.trim());
                        }
                    }
                }

                // Process children
                for child in node.children().iter() {
                    self.extract_content(child);
                }

                // Add newlines after block elements
                if matches!(
                    tag_name.as_str(),
                    "div"
                        | "p"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "article"
                        | "section"
                        | "header"
                        | "footer"
                        | "br"
                        | "ul"
                        | "ol"
                        | "li"
                        | "table"
                        | "tr"
                        | "form"
                ) {
                    log::trace!(target: "browser", "Block element: {}", tag_name);
                }
            }
            dom::NodeType::Text(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    log::trace!(target: "browser", "Processing text node: {}", text);
                }
            }
            dom::NodeType::Comment(_) => {
                debug!(target: "browser", "Skipping comment node");
            }
        }
    }

    fn print_dom_structure(&self, node: &dom::Node, indent: usize) {
        let indent_str = " ".repeat(indent);

        match node.node_type() {
            dom::NodeType::Element {
                tag_name,
                attributes,
                ..
            } => {
                log::trace!(target: "browser", "{}Element: <{}>", indent_str, tag_name);
                if !attributes.is_empty() {
                    log::trace!(target: "browser", "{}Attributes: {:?}", indent_str + "  ", attributes);
                }

                // Process all children
                for child in node.children().iter() {
                    self.print_dom_structure(child, indent + 2);
                }
            }
            dom::NodeType::Text(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    log::trace!(target: "browser", "{}Text: \"{}\"", indent_str, text);
                }
            }
            dom::NodeType::Comment(comment) => {
                log::trace!(target: "browser", "{}Comment: \"{}\"", indent_str, comment);
            }
        }
    }

    fn execute_inline_scripts(&mut self, node: &dom::Node) {
        match node.node_type() {
            dom::NodeType::Element { tag_name, attributes, .. } => {
                if tag_name == "script" {
                    if !is_javascript_script_tag(attributes) {
                        // e.g. application/ld+json, module, etc.
                        return;
                    }

                    // Check if it's an inline script (no src attribute)
                    if !attributes.iter().any(|attr| attr.name == "src") {
                        // Get the script content from children
                        if let Some(text_node) = node.children().first() {
                            if let dom::NodeType::Text(script) = text_node.node_type() {
                                debug!(target: "browser", "Executing inline JavaScript");
                                if let Err(e) = self.script.run_script(script, "inline script") {
                                    log::warn!(target: "javascript", "Inline script error: {}", e);
                                    self.report_script_error(&e);
                                }
                            }
                        }
                    }
                }

                // Recursively process children
                for child in node.children() {
                    self.execute_inline_scripts(child);
                }
            }
            _ => {}
        }
    }

    async fn execute_external_scripts(&mut self, node: &dom::Node, base_uri: &crate::networking::Uri, defer_only: bool) {
        const MAX_EXTERNAL_SCRIPT_BYTES: usize = 256 * 1024; // Keep initial JS support lightweight.

        match node.node_type() {
            dom::NodeType::Element { tag_name, attributes, .. } => {
                if tag_name == "script" {
                    if !is_javascript_script_tag(attributes) {
                        return;
                    }

                    // Check for defer attribute
                    let has_defer = attributes.iter().any(|attr| attr.name == "defer");
                    
                    // Skip if we're only processing defer scripts and this doesn't have defer
                    // Or if we're processing non-defer scripts and this has defer
                    if defer_only != has_defer {
                        // Recursively process children
                        for child in node.children() {
                            Box::pin(self.execute_external_scripts(child, base_uri, defer_only)).await;
                        }
                        return;
                    }

                    if let Some(src) = attributes.iter().find(|attr| attr.name == "src") {
                        let resolved = match base_uri.resolve_reference(&src.value) {
                            Ok(u) => u,
                            Err(e) => {
                                log::warn!(
                                    target: "browser",
                                    "Failed to resolve script src '{}' against '{}': {}",
                                    src.value,
                                    base_uri,
                                    e
                                );
                                return;
                            }
                        };

                        debug!(target: "browser", "Loading external JavaScript from {}", resolved);
                        
                        match self.networking.fetch(&resolved).await {
                            Ok(response) => {
                                if response.body.len() > MAX_EXTERNAL_SCRIPT_BYTES {
                                    log::warn!(
                                        target: "javascript",
                                        "Skipping large external script ({} bytes): {}",
                                        response.body.len(),
                                        resolved
                                    );
                                    return;
                                }

                                let script = String::from_utf8_lossy(&response.body);
                                log::info!(target: "browser", "Executing external script from {} ({} bytes)", resolved, script.len());
                                if let Err(e) = self.script.run_script(&script, &resolved) {
                                    log::warn!(target: "javascript", "External script error: {}", e);
                                    self.report_script_error(&e);
                                } else {
                                    log::info!(target: "browser", "External script from {} executed successfully", resolved);
                                }
                            }
                            Err(e) => {
                                log::warn!(
                                    target: "browser",
                                    "Failed to load external script {}: {}",
                                    resolved,
                                    e
                                );
                            }
                        }
                    }
                }

                // Use Box::pin for recursive async calls
                for child in node.children() {
                    Box::pin(self.execute_external_scripts(child, base_uri, defer_only)).await;
                }
            }
            _ => {}
        }
    }
}

fn is_javascript_script_tag(attributes: &[dom::Attribute]) -> bool {
    // Default is JavaScript if type is omitted.
    let Some(t) = attributes.iter().find(|a| a.name.eq_ignore_ascii_case("type")) else {
        return true;
    };

    let v = t.value.trim();
    if v.is_empty() {
        return true;
    }

    // Keep it strict for now: treat anything non-JS (like application/ld+json) as not executable.
    matches!(
        v,
        "text/javascript"
            | "application/javascript"
            | "text/ecmascript"
            | "application/ecmascript"
    )
}

impl Browser {
    /// Load all stylesheets from inline <style> tags and external <link rel="stylesheet"> tags.
    async fn load_stylesheets(
        &self,
        root: &dom::Node,
        base_uri: Option<&crate::networking::Uri>,
    ) -> css::StyleSheet {
        const CSS_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

        let mut stylesheet = css::StyleSheet::new();
        let mut css_sources = Vec::new();

        // Collect inline styles and external stylesheet URLs
        self.collect_css_sources(root, &mut css_sources);
        log::info!(target: "browser", "Found {} CSS sources", css_sources.len());

        for source in css_sources {
            match source {
                CssSource::Inline(css) => {
                    log::debug!(target: "browser", "Parsing inline CSS ({} chars)", css.len());
                    let mut parser = css::parser::CssParser::new(css.clone());
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parser.parse())) {
                        Ok(parsed) => {
                            log::debug!(target: "browser", "Parsed {} CSS rules from inline styles", parsed.rules().len());
                            for rule in parsed.rules() {
                                stylesheet.add_rule(rule.clone());
                            }
                        }
                        Err(e) => {
                            log::error!(target: "browser", "CSS parsing panic in inline styles: {:?}", e);
                            log::error!(target: "browser", "CSS content preview: {}", &css[..css.len().min(200)]);
                        }
                    }
                }
                CssSource::External(href) => {
                    let Some(base) = base_uri else { continue };
                    let resolved = match base.resolve_reference(&href) {
                        Ok(r) => r,
                        Err(_) => continue,
                    };
                    
                    // Fetch with timeout to avoid hanging on slow/broken CSS resources
                    let fetch_result = tokio::time::timeout(
                        CSS_FETCH_TIMEOUT,
                        self.networking.fetch(&resolved)
                    ).await;
                    
                    let response = match fetch_result {
                        Ok(Ok(r)) => r,
                        Ok(Err(e)) => {
                            log::warn!(target: "browser", "Failed to fetch CSS {}: {}", resolved, e);
                            continue;
                        }
                        Err(_) => {
                            log::warn!(target: "browser", "CSS fetch timed out: {}", resolved);
                            continue;
                        }
                    };
                    
                    let css = String::from_utf8_lossy(&response.body).to_string();
                    log::debug!(target: "browser", "Parsing external CSS from {} ({} chars)", resolved, css.len());
                    let mut parser = css::parser::CssParser::new(css.clone());
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parser.parse())) {
                        Ok(parsed) => {
                            log::debug!(target: "browser", "Parsed {} CSS rules from {}", parsed.rules().len(), resolved);
                            for rule in parsed.rules() {
                                stylesheet.add_rule(rule.clone());
                            }
                        }
                        Err(e) => {
                            log::error!(target: "browser", "CSS parsing panic in {}: {:?}", resolved, e);
                            log::error!(target: "browser", "CSS content preview: {}", &css[..css.len().min(200)]);
                        }
                    }
                }
            }
        }

        stylesheet
    }

    fn collect_css_sources(&self, node: &dom::Node, sources: &mut Vec<CssSource>) {
        match node.node_type() {
            dom::NodeType::Element { tag_name, attributes, .. } => {
                // Inline <style> tags
                if tag_name.eq_ignore_ascii_case("style") {
                    if let Some(text_node) = node.children().first() {
                        if let dom::NodeType::Text(css) = text_node.node_type() {
                            sources.push(CssSource::Inline(css.clone()));
                        }
                    }
                }
                // External <link rel="stylesheet" href="...">
                else if tag_name.eq_ignore_ascii_case("link") {
                    let is_stylesheet = attributes
                        .iter()
                        .any(|a| a.name.eq_ignore_ascii_case("rel") && a.value.eq_ignore_ascii_case("stylesheet"));
                    if is_stylesheet {
                        if let Some(href) = attributes.iter().find(|a| a.name.eq_ignore_ascii_case("href")) {
                            sources.push(CssSource::External(href.value.clone()));
                        }
                    }
                }

                // Recurse into children
                for child in node.children() {
                    self.collect_css_sources(child, sources);
                }
            }
            _ => {}
        }
    }
}

enum CssSource {
    Inline(String),
    External(String),
}
