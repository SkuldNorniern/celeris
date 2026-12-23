pub mod parser;
pub mod selector;
pub mod style;
pub mod container;
pub mod values;
pub mod rules;
pub mod properties;
pub mod test_cases;

// Re-export main types for convenience
pub use rules::{StyleSheet, Rule, Declaration, AtRule, Keyframe};
pub use values::{Value, Color, Unit};
pub use properties::Property;
pub use selector::{Selector, SelectorComponent, Specificity};

// Legacy re-exports for backward compatibility
pub use rules::StyleSheet as CssStyleSheet;
pub use rules::Rule as CssRule;
pub use rules::Declaration as CssDeclaration;

/// Makes the relative `url(...)` references of a stylesheet absolute against the sheet's
/// own address, since its rules are used from the page.
pub fn rebase_urls(css: &str, sheet: &str) -> String {
    let Ok(base) = crate::networking::Uri::parse(sheet) else {
        return css.to_string();
    };
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(at) = rest.find("url(") {
        let (before, after) = rest.split_at(at + 4);
        out.push_str(before);
        let trimmed = after.trim_start();
        let quote = trimmed.chars().next().filter(|c| matches!(c, '"' | '\''));
        let body = &trimmed[quote.map_or(0, char::len_utf8)..];
        let Some(end) = body.find(quote.unwrap_or(')')) else {
            rest = after;
            break;
        };
        let address = body[..end].trim();
        let absolute = ["data:", "http:", "https:", "blob:", "about:", "#"].iter().any(|p| address.starts_with(p));
        match base.resolve_reference(address) {
            Ok(url) if !absolute && !address.is_empty() => {
                out.push('"');
                out.push_str(&url.to_string());
                out.push('"');
                rest = &body[end + usize::from(quote.is_some())..];
            }
            _ => {
                let used = after.len() - body.len() + end;
                out.push_str(&after[..used]);
                rest = &after[used..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod url_tests {
    #[test]
    fn stylesheet_urls_resolve_against_the_sheet() {
        let css = ".a{background:url(../i/a.png)}.b{background:url('b.png') 0 0}.c{background:url(data:image/png;base64,AA)}.d{fill:url(#g)}";
        assert_eq!(
            super::rebase_urls(css, "https://example.test/css/site/main.css"),
            ".a{background:url(\"https://example.test/css/i/a.png\")}.b{background:url(\"https://example.test/css/site/b.png\") 0 0}.c{background:url(data:image/png;base64,AA)}.d{fill:url(#g)}"
        );
    }
}
