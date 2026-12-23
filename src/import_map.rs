//! Import maps: what bare module names (`import 'react'`) stand for.

use crate::dom::{Node, NodeType};
use crate::networking::Uri;
use crate::url::Url;

/// Names and the addresses they stand for, longest name first. `None` blocks a name.
type Entries = Vec<(String, Option<String>)>;

/// The merged `<script type="importmap">` elements of a page.
#[derive(Clone, Debug, Default)]
pub struct ImportMap {
    imports: Entries,
    /// Entries for the modules under an address, longest address first.
    scopes: Vec<(String, Entries)>,
}

impl ImportMap {
    /// The import maps in a document.
    pub fn of(document: &Node, base: &Uri) -> Self {
        fn collect(node: &Node, base: &Uri, map: &mut ImportMap) {
            if node.is_element("script") {
                if node.get_attribute("type").is_some_and(|kind| kind.trim().eq_ignore_ascii_case("importmap")) {
                    let text: String = node.children().iter().filter_map(|c| if let NodeType::Text(text) = c.node_type() { Some(text.as_str()) } else { None }).collect();
                    map.add(&text, base);
                }
                return;
            }
            node.children().iter().for_each(|child| collect(child, base, map));
        }
        let mut map = Self::default();
        collect(document, base, &mut map);
        map
    }

    /// Adds one map's JSON text.
    pub fn add(&mut self, text: &str, base: &Uri) {
        let Some(Json::Object(members)) = Json::parse(text) else {
            log::warn!(target: "javascript", "an import map is not valid JSON");
            return;
        };
        for (name, value) in members {
            match (name.as_str(), value) {
                ("imports", Json::Object(members)) => merge(&mut self.imports, entries(members, base)),
                ("scopes", Json::Object(scopes)) => {
                    for (scope, value) in scopes {
                        let (Json::Object(members), Ok(scope)) = (value, base.resolve_reference(&scope)) else { continue };
                        match self.scopes.iter_mut().find(|(at, _)| *at == scope) {
                            Some((_, known)) => merge(known, entries(members, base)),
                            None => self.scopes.push((scope, entries(members, base))),
                        }
                    }
                    self.scopes.sort_by(|a, b| b.0.cmp(&a.0));
                }
                _ => {}
            }
        }
    }

    /// The address of a module specifier used in the module at `importer`.
    pub fn resolve(&self, specifier: &str, importer: &str) -> Option<String> {
        let address = address_of(specifier, Url::parse(importer).ok().as_ref());
        let name = address.as_deref().unwrap_or(specifier);
        let scoped = self.scopes.iter().filter(|(scope, _)| scope == importer || scope.ends_with('/') && importer.starts_with(scope.as_str()));
        for entries in scoped.map(|(_, entries)| entries).chain([&self.imports]) {
            if let Some(found) = lookup(entries, name) {
                return found;
            }
        }
        address
    }
}

/// A specifier that is an address by itself: a full one, or one relative to the importing module
/// (`./`, `../`, `/`).
fn address_of(specifier: &str, base: Option<&Url>) -> Option<String> {
    let relative = specifier.starts_with("./") || specifier.starts_with("../") || specifier.starts_with('/');
    let absolute = specifier.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    if relative || absolute { Url::parse_with_base(specifier, base).ok().map(|url| url.to_string()) } else { None }
}

fn lookup(entries: &Entries, name: &str) -> Option<Option<String>> {
    entries.iter().find_map(|(key, address)| {
        if key == name {
            return Some(address.clone());
        }
        let rest = name.strip_prefix(key.as_str()).filter(|_| key.ends_with('/'))?;
        Some(address.as_ref().map(|address| format!("{address}{rest}")))
    })
}

fn entries(members: Vec<(String, Json)>, base: &Uri) -> Entries {
    let base = Url::parse(&base.to_string()).ok();
    let base = base.as_ref();
    members
        .into_iter()
        .map(|(name, value)| {
            let address = if let Json::Text(text) = value { address_of(&text, base) } else { None };
            (address_of(&name, base).unwrap_or(name), address)
        })
        .collect()
}

/// Adds entries for names that have none yet.
fn merge(known: &mut Entries, new: Entries) {
    for entry in new {
        if !known.iter().any(|(name, _)| *name == entry.0) {
            known.push(entry);
        }
    }
    known.sort_by(|a, b| b.0.cmp(&a.0));
}

/// JSON as far as an import map uses it: objects and strings; other values are only skipped.
enum Json {
    Object(Vec<(String, Json)>),
    Text(String),
    Other,
}

impl Json {
    fn parse(text: &str) -> Option<Self> {
        let mut rest = text.trim_start_matches('\u{feff}').trim_start();
        let value = Self::value(&mut rest, 0)?;
        rest.trim_start().is_empty().then_some(value)
    }

    fn value(rest: &mut &str, depth: u8) -> Option<Self> {
        *rest = rest.trim_start();
        if depth > 8 {
            return None;
        }
        match rest.chars().next()? {
            '"' => Self::text(rest).map(Self::Text),
            open @ ('{' | '[') => {
                *rest = rest[1..].trim_start();
                let close = if open == '{' { '}' } else { ']' };
                let mut members = Vec::new();
                while !rest.starts_with(close) {
                    let mut name = String::new();
                    if open == '{' {
                        name = Self::text(rest)?;
                        *rest = rest.trim_start().strip_prefix(':')?;
                    }
                    members.push((name, Self::value(rest, depth + 1)?));
                    *rest = rest.trim_start();
                    match rest.strip_prefix(',') {
                        Some(after) => *rest = after.trim_start(),
                        None if rest.starts_with(close) => {}
                        None => return None,
                    }
                }
                *rest = &rest[1..];
                Some(if open == '{' { Self::Object(members) } else { Self::Other })
            }
            _ => {
                let end = rest.find([',', '}', ']']).unwrap_or(rest.len());
                *rest = &rest[end..];
                Some(Self::Other)
            }
        }
    }

    fn text(rest: &mut &str) -> Option<String> {
        let mut chars = rest.strip_prefix('"')?.char_indices();
        let mut units: Vec<u16> = Vec::new();
        while let Some((at, c)) = chars.next() {
            let plain = match c {
                '"' => {
                    *rest = &rest[at + 2..];
                    return Some(String::from_utf16_lossy(&units));
                }
                '\\' => match chars.next()?.1 {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'u' => {
                        let mut unit = 0;
                        for _ in 0..4 {
                            unit = unit * 16 + chars.next()?.1.to_digit(16)? as u16;
                        }
                        units.push(unit);
                        continue;
                    }
                    other => other,
                },
                c => c,
            };
            units.extend_from_slice(plain.encode_utf16(&mut [0; 2]));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_scopes_and_folders_resolve() {
        let html = r#"<html><head><script type="importmap">{"imports": {"react": "/js/react.js", "lib/": "https://cdn.test/lib/", "lib/a": "./a.js", "none": null, "\u0071": "/q.js"},
            "scopes": {"/old/": {"react": "/js/react-old.js"}}, "integrity": {"/x": ["y", 1]}}</script><script type="importmap">{"imports": {"react": "/again.js", "vue": "/vue.js"}}</script></head></html>"#;
        let document = crate::html::parser::Parser::new(html.into()).parse().root().unwrap().clone();
        let map = ImportMap::of(&document, &Uri::parse("https://site.test/app/index.html").unwrap());
        let at = |name: &str, from: &str| map.resolve(name, from);
        let main = "https://site.test/app/main.js";
        assert_eq!(at("react", main).as_deref(), Some("https://site.test/js/react.js"));
        assert_eq!(at("react", "https://site.test/old/x.js").as_deref(), Some("https://site.test/js/react-old.js"));
        assert_eq!(at("lib/b/c.js", main).as_deref(), Some("https://cdn.test/lib/b/c.js"));
        assert_eq!(at("lib/a", main).as_deref(), Some("https://site.test/app/a.js"));
        assert_eq!(at("q", main).as_deref(), Some("https://site.test/q.js"));
        assert_eq!(at("vue", main).as_deref(), Some("https://site.test/vue.js"));
        assert_eq!(at("./b.js", main).as_deref(), Some("https://site.test/app/b.js"));
        assert_eq!(at("none", main), None);
        assert_eq!(at("other", main), None);
        assert_eq!(at("vue", "data:text/javascript,1").as_deref(), Some("https://site.test/vue.js"));
    }
}
