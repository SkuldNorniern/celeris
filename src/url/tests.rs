use super::*;

fn href(input: &str, base: Option<&str>) -> Option<String> {
    let base = base.map(|b| Url::parse(b).expect("base parses"));
    Url::parse_with_base(input, base.as_ref()).ok().map(|url| url.to_string())
}

#[test]
fn absolute_urls_normalize() {
    assert_eq!(href("HTTPS://Example.COM:443/a/./b/../c?x=1 2#f g", None).as_deref(), Some("https://example.com/a/c?x=1%202#f%20g"));
    assert_eq!(href("http://example.com", None).as_deref(), Some("http://example.com/"));
    assert_eq!(href("http://user:pa ss@h.test:8080/p", None).as_deref(), Some("http://user:pa%20ss@h.test:8080/p"));
    assert_eq!(href("http://h.test/a\\b", None).as_deref(), Some("http://h.test/a/b"));
    assert_eq!(href("mailto:Someone@Example.com", None).as_deref(), Some("mailto:Someone@Example.com"));
    assert_eq!(href("data:text/plain,hi there", None).as_deref(), Some("data:text/plain,hi there"));
    assert_eq!(href("data:a b\u{e9} ?q r#f g", None).as_deref(), Some("data:a b%C3%A9%20?q%20r#f%20g"));
    assert_eq!(href("about:blank", None).as_deref(), Some("about:blank"));
}

#[test]
fn relative_references_resolve() {
    let base = Some("https://example.com/a/b?q=1#top");
    assert_eq!(href("../c?x=1 2", base).as_deref(), Some("https://example.com/c?x=1%202"));
    assert_eq!(href("//cdn.example.org/s.js", base).as_deref(), Some("https://cdn.example.org/s.js"));
    assert_eq!(href("?z", base).as_deref(), Some("https://example.com/a/b?z"));
    assert_eq!(href("#h", base).as_deref(), Some("https://example.com/a/b?q=1#h"));
    assert_eq!(href("", base).as_deref(), Some("https://example.com/a/b?q=1"));
    assert_eq!(href("/x/%2e%2E/y", base).as_deref(), Some("https://example.com/y"));
    assert_eq!(href("c", base).as_deref(), Some("https://example.com/a/c"));
}

#[test]
fn invalid_input_fails() {
    assert!(href("http://", None).is_none());
    assert!(href("no scheme", None).is_none());
    assert!(href("http://exa mple.com/", None).is_none());
    assert!(href("http://h.test:99999/", None).is_none());
    assert!(href("#frag", Some("mailto:a@b")).is_some());
    assert!(href("x", Some("mailto:a@b")).is_none());
}

#[test]
fn hosts_parse_by_kind() {
    assert_eq!(href("http://0x7f.1/", None).as_deref(), Some("http://127.0.0.1/"));
    assert_eq!(href("http://[0:0:0:0:0:0:0:1]/", None).as_deref(), Some("http://[::1]/"));
    assert_eq!(href("http://[2001:db8::ff00:42:8329]/", None).as_deref(), Some("http://[2001:db8::ff00:42:8329]/"));
    assert_eq!(href("http://[::ffff:192.168.0.1]/", None).as_deref(), Some("http://[::ffff:c0a8:1]/"));
    assert_eq!(href("http://한국.kr/", None).as_deref(), Some("http://xn--3e0b707e.kr/"));
    assert_eq!(href("http://bücher.de/", None).as_deref(), Some("http://xn--bcher-kva.de/"));
    assert!(href("http://1.2.3.256/", None).is_none());
}

#[test]
fn file_urls() {
    assert_eq!(href("file:///C:/dir/f.txt", None).as_deref(), Some("file:///C:/dir/f.txt"));
    assert_eq!(href("file://localhost/etc/hosts", None).as_deref(), Some("file:///etc/hosts"));
    assert_eq!(href("..", Some("file:///C:/a/b")).as_deref(), Some("file:///C:/"));
}

#[test]
fn components_read_back() {
    let url = Url::parse("https://u:p@example.com:8443/a/b?q=1#top").expect("parses");
    assert_eq!(url.protocol(), "https:");
    assert_eq!(url.host(), "example.com:8443");
    assert_eq!(url.hostname(), "example.com");
    assert_eq!(url.port(), Some(8443));
    assert_eq!(url.pathname(), "/a/b");
    assert_eq!(url.search(), "?q=1");
    assert_eq!(url.hash(), "#top");
    assert_eq!(url.origin(), "https://example.com:8443");
    assert_eq!(url.request_target(), "/a/b?q=1");
    assert_eq!(Url::parse("data:x").expect("parses").origin(), "null");
}

#[test]
fn setters_reparse_their_component() {
    let mut url = Url::parse("https://example.com/a?b#c").expect("parses");
    url.set_pathname("/x y/../z");
    url.set_search("q=1 2");
    url.set_hash("frag ment");
    url.set_port("8080");
    url.set_hostname("Other.Test");
    assert_eq!(url.to_string(), "https://other.test:8080/z?q=1%202#frag%20ment");
    url.set_port("443");
    assert_eq!(url.port(), None);
    url.set_protocol("http");
    assert_eq!(url.to_string(), "http://other.test/z?q=1%202#frag%20ment");
    url.set_protocol("mailto");
    assert_eq!(url.scheme(), "http");
    url.set_host("h.test:81");
    assert_eq!(url.host(), "h.test:81");
    url.set_search("");
    url.set_hash("");
    assert_eq!(url.to_string(), "http://h.test:81/z");
}

#[test]
fn percent_encoding_sets() {
    assert_eq!(percent_encode("a b&c=d/é", FORM_URLENCODED), "a+b%26c%3Dd%2F%C3%A9");
    assert_eq!(percent_encode("a b/c", COMPONENT), "a%20b%2Fc");
    assert_eq!(String::from_utf8(percent_decode("%ED%95%9C%zz")).expect("utf8"), "한%zz");
}
