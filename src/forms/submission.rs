//! What a form submission sends: its entries, how each `enctype` writes them, and the
//! `Origin` and `Referer` that go along.

use crate::dom::Node;
use crate::url::Url;

/// The body of a form sent with `method=post`, and what the request says about it.
#[derive(Clone, PartialEq, Eq)]
pub struct FormPost {
    pub content_type: String,
    pub body: Vec<u8>,
    /// The `Origin` header: the page's origin, or `null`.
    pub origin: String,
    /// The `Referer` header, when the page's policy allows one.
    pub referrer: Option<String>,
}

/// Logs show how much was sent, never what: forms carry passwords.
impl std::fmt::Debug for FormPost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FormPost").field("content_type", &self.content_type).field("bytes", &self.body.len()).finish_non_exhaustive()
    }
}

/// One name and value of a form. `file` marks a file input, which so far is always empty.
pub(crate) struct Entry {
    pub name: String,
    pub value: String,
    pub file: bool,
}

/// The form a control belongs to: the one its `form` attribute names, else the one around it.
pub(crate) fn form_of(root: &Node, id: usize) -> Option<usize> {
    fn walk<'a>(node: &'a Node, id: usize, form: Option<usize>) -> Option<(&'a Node, Option<usize>)> {
        let form = if node.is_element("form") { Some(node.id()) } else { form };
        if node.id() == id {
            return Some((node, form));
        }
        node.children().iter().find_map(|child| walk(child, id, form))
    }
    let (control, around) = walk(root, id, None)?;
    match control.get_attribute("form") {
        Some(name) => crate::element_with_id(root, name).filter(|n| n.is_element("form")).map(Node::id),
        None => around,
    }
}

/// The entries of `form`: its named, enabled controls in tree order, wherever they are in the
/// document; check boxes and radio buttons only when checked; of the buttons only `submitter`.
pub(crate) fn entries(root: &Node, form: &Node, submitter: usize) -> Vec<Entry> {
    struct Walk<'a> {
        form: usize,
        name: Option<&'a str>,
        submitter: usize,
        out: Vec<Entry>,
    }
    fn walk(node: &Node, inside: bool, disabled: bool, of: &mut Walk<'_>) {
        let inside = if node.is_element("form") { node.id() == of.form } else { inside };
        let owned = match node.get_attribute("form") {
            Some(name) => of.name == Some(name),
            None => inside,
        };
        if owned && !disabled && node.get_attribute("disabled").is_none() {
            control(node, of.submitter, &mut of.out);
        }
        if node.is_element("datalist") {
            return;
        }
        // A disabled fieldset turns off all it holds but its first legend.
        let turned_off = node.is_element("fieldset") && node.get_attribute("disabled").is_some();
        let legend = node.children().iter().find(|child| child.is_element("legend")).map(Node::id);
        for child in node.children() {
            walk(child, inside, disabled || turned_off && legend != Some(child.id()), of);
        }
    }
    let mut of = Walk { form: form.id(), name: form.get_attribute("id").filter(|id| !id.is_empty()), submitter, out: Vec::new() };
    walk(root, false, false, &mut of);
    of.out
}

fn control(node: &Node, submitter: usize, out: &mut Vec<Entry>) {
    let name = node.get_attribute("name").unwrap_or("");
    let mut push = |name: &str, value: String| out.push(Entry { name: name.to_string(), value, file: false });
    if node.tag_name().is_some_and(|tag| tag.contains('-')) {
        for (own, value) in super::entries_of(node.id()) {
            let name = own.as_deref().unwrap_or(name);
            if !name.is_empty() {
                push(name, value);
            }
        }
        return;
    }
    if node.is_element("input") {
        let kind = super::input_type(node);
        if kind == "image" {
            if node.id() == submitter {
                let of = |axis: &str| if name.is_empty() { axis.to_string() } else { format!("{name}.{axis}") };
                push(&of("x"), "0".into());
                push(&of("y"), "0".into());
            }
            return;
        }
        if name.is_empty() {
            return;
        }
        let value = node.get_attribute("value");
        match kind.as_str() {
            "checkbox" | "radio" if node.get_attribute("checked").is_none() => {}
            "checkbox" | "radio" => push(name, value.unwrap_or("on").to_string()),
            "submit" if node.id() == submitter => push(name, value.unwrap_or("").to_string()),
            "submit" | "button" | "reset" => {}
            "file" => out.push(Entry { name: name.to_string(), value: String::new(), file: true }),
            "hidden" if name.eq_ignore_ascii_case("_charset_") => push(name, "UTF-8".into()),
            _ => push(name, value.unwrap_or("").to_string()),
        }
    } else if name.is_empty() {
    } else if node.is_element("textarea") {
        push(name, super::value_of(node));
    } else if node.is_element("select") {
        chosen_options(node).into_iter().for_each(|value| push(name, value));
    } else if node.is_element("button") && node.id() == submitter {
        push(name, node.get_attribute("value").unwrap_or("").to_string());
    }
}

/// The values of a `<select>`'s chosen options; the first option's when none is marked and only
/// one can be.
fn chosen_options(select: &Node) -> Vec<String> {
    fn options<'a>(node: &'a Node, off: bool, out: &mut Vec<(&'a Node, bool)>) {
        for child in node.children() {
            let off = off || child.get_attribute("disabled").is_some();
            if child.is_element("option") {
                out.push((child, off));
            } else {
                options(child, off, out);
            }
        }
    }
    let mut all = Vec::new();
    options(select, false, &mut all);
    let mut chosen: Vec<_> = all.iter().filter(|(option, _)| option.get_attribute("selected").is_some()).collect();
    if select.get_attribute("multiple").is_none() {
        chosen.truncate(1);
        chosen = chosen.pop().or_else(|| all.iter().find(|(_, off)| !off)).into_iter().collect();
    }
    chosen.into_iter().filter(|(_, off)| !off).map(|(option, _)| super::option_value(option)).collect()
}

/// `application/x-www-form-urlencoded`, which is also the query a GET form makes.
pub(crate) fn url_encoded(entries: &[Entry]) -> String {
    let mut out = String::new();
    for entry in entries {
        if !out.is_empty() {
            out.push('&');
        }
        percent_encode(&lines(&entry.name), &mut out);
        out.push('=');
        percent_encode(&lines(&entry.value), &mut out);
    }
    out
}

fn percent_encode(text: &str, out: &mut String) {
    use std::fmt::Write;
    for byte in text.bytes() {
        match byte {
            b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => out.push(byte as char),
            b' ' => out.push('+'),
            other => {
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
}

/// Every line break as CR LF, the way forms send them.
fn lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n")
}

/// The body of a POST and its content type, as `enctype` asks.
pub(crate) fn encode(entries: &[Entry], enctype: &str) -> (Vec<u8>, String) {
    match enctype.trim().to_ascii_lowercase().as_str() {
        "multipart/form-data" => {
            let boundary = boundary();
            let quoted = |text: &str| text.replace('\r', "%0D").replace('\n', "%0A").replace('"', "%22");
            let mut out = String::new();
            for entry in entries {
                out.push_str(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"", quoted(&lines(&entry.name))));
                if entry.file {
                    out.push_str("; filename=\"\"\r\nContent-Type: application/octet-stream");
                }
                out.push_str(&format!("\r\n\r\n{}\r\n", lines(&entry.value)));
            }
            out.push_str(&format!("--{boundary}--\r\n"));
            (out.into_bytes(), format!("multipart/form-data; boundary={boundary}"))
        }
        "text/plain" => {
            let text: String = entries.iter().map(|entry| format!("{}={}\r\n", lines(&entry.name), lines(&entry.value))).collect();
            (text.into_bytes(), "text/plain".to_string())
        }
        _ => (url_encoded(entries).into_bytes(), "application/x-www-form-urlencoded".to_string()),
    }
}

fn boundary() -> String {
    let mut random = [0u8; 16];
    // Without randomness the boundary is still one no ordinary text holds.
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut random);
    random.iter().fold("----CelerisFormBoundary".to_string(), |text, byte| format!("{text}{byte:02x}"))
}

/// The `Origin` and `Referer` of a POST from the page at `from` to `to` under the page's referrer
/// `policy`.
pub(crate) fn sender(policy: &str, from: &Url, to: &Url) -> (String, Option<String>) {
    let origin = from.origin();
    if !matches!(from.scheme(), "http" | "https") {
        return ("null".to_string(), None);
    }
    let same = origin == to.origin();
    let downgrade = from.scheme() == "https" && to.scheme() != "https";
    let full = || {
        let mut url = from.clone();
        url.set_hash("");
        url.set_username("");
        url.set_password("");
        url.to_string()
    };
    let bare = format!("{origin}/");
    let referrer = match policy {
        "no-referrer" => None,
        "origin" => Some(bare),
        "unsafe-url" => Some(full()),
        "same-origin" => same.then(full),
        "strict-origin" => (!downgrade).then_some(bare),
        "origin-when-cross-origin" => Some(if same { full() } else { bare }),
        "no-referrer-when-downgrade" => (!downgrade).then(full),
        _ if same => Some(full()),
        _ => (!downgrade).then_some(bare),
    };
    let hidden = match policy {
        "no-referrer" => true,
        "same-origin" => !same,
        "origin" | "unsafe-url" | "origin-when-cross-origin" => false,
        _ => downgrade,
    };
    (if hidden { "null".to_string() } else { origin }, referrer)
}

/// The document's referrer policy: what its last `<meta name=referrer>` says, else empty.
pub(crate) fn referrer_policy(root: &Node) -> String {
    let mut policy = String::new();
    let mut left = vec![root];
    while let Some(node) = left.pop() {
        if node.is_element("meta") && node.get_attribute("name").is_some_and(|name| name.eq_ignore_ascii_case("referrer")) {
            let content = node.get_attribute("content").unwrap_or("").trim().to_ascii_lowercase();
            policy = match content.as_str() {
                "never" => "no-referrer".to_string(),
                "always" => "unsafe-url".to_string(),
                "default" => String::new(),
                "origin-when-crossorigin" => "origin-when-cross-origin".to_string(),
                _ => content,
            };
        }
        left.extend(node.children().iter().rev());
    }
    policy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_referrer_policy_decides_what_the_other_site_learns() {
        let url = |text: &str| Url::parse(text).unwrap();
        let from = url("https://me:pw@a.test/login?x=1#top");
        let sent = |policy: &str, to: &str| sender(policy, &from, &url(to));
        let full = Some("https://a.test/login?x=1".to_string());
        let bare = Some("https://a.test/".to_string());
        let own = "https://a.test".to_string();
        assert_eq!(sent("", "https://a.test/s"), (own.clone(), full.clone()));
        assert_eq!(sent("", "https://b.test/s"), (own.clone(), bare.clone()));
        assert_eq!(sent("", "http://b.test/s"), ("null".into(), None));
        assert_eq!(sent("no-referrer", "https://a.test/s"), ("null".into(), None));
        assert_eq!(sent("same-origin", "https://b.test/s"), ("null".into(), None));
        assert_eq!(sent("origin-when-cross-origin", "http://b.test/s"), (own.clone(), bare));
        assert_eq!(sent("unsafe-url", "http://b.test/s"), (own, full));
    }
}
