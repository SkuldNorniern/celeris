use super::*;
use crate::BrowserConfig;

type Console = std::sync::mpsc::Receiver<(String, String)>;

fn page(html: &str) -> (Browser, Console) {
    let mut browser = Browser::new(BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    browser.set_console_log_sender(tx);
    let url = format!("data:text/html,{}", html.replace('%', "%25").replace('#', "%23"));
    tokio::runtime::Runtime::new().unwrap().block_on(browser.load_url(&url)).unwrap();
    (browser, rx)
}

fn said(rx: &Console) -> Vec<String> {
    rx.try_iter().map(|(level, text)| format!("{level}: {text}")).collect()
}

fn row<'a>(rows: &'a [NodeRow], name: &str) -> &'a NodeRow {
    rows.iter().find(|row| matches!(&row.kind, RowKind::Element { tag, .. } if tag == name)).unwrap()
}

/// Every element, unfolded.
fn all(browser: &Browser) -> HashSet<usize> {
    let mut open = HashSet::new();
    loop {
        let ids: HashSet<usize> = browser.inspect_tree(&open).iter().map(|row| row.id).collect();
        if ids == open {
            return open;
        }
        open = ids;
    }
}

#[test]
fn the_console_keeps_levels_and_shows_what_values_hold() {
    let (_browser, rx) = page(
        "<script>console.log('a', 1, {user: 'eira', tabs: [1, 2, 3]}); console.warn('careful %s, %d', 'you', 4.6); console.error(new TypeError('no'));\
         console.info(null, undefined, -0, 'x'); console.log([1, , 3], new Map([['k', 1]]), function named() {}); console.group('g'); console.log('in'); console.groupEnd(); console.log('out');\
         var round = {}; round.self = round; console.log(round); console.log({get trap() { throw 1; }}); console.assert(false, 'why'); console.count(); console.count();</script>",
    );
    let lines = said(&rx);
    let first = |at: usize| lines[at].lines().next().unwrap().to_string();
    assert_eq!(first(0), "log: a 1 {user: 'eira', tabs: (3) [1, 2, 3]}");
    assert!(lines[0].contains("\n  user: 'eira'\n  tabs: (3) ["), "{}", lines[0]);
    assert_eq!(lines[1], "warn: careful you, 4");
    assert!(lines[2].starts_with("error: TypeError: no"), "{}", lines[2]);
    assert_eq!(lines[3], "info: null undefined -0 x");
    assert_eq!(first(4), "log: (3) [1, empty, 3] Map(1) {'k' => 1} ƒ named");
    assert_eq!(&lines[5..8], ["log: g", "log:   in", "log: out"]);
    assert!(lines[8].contains("[Circular]"), "{}", lines[8]);
    assert!(lines[9].contains("trap: (...)"), "{}", lines[9]);
    assert_eq!(&lines[10..], ["error: Assertion failed: why", "log: default: 1", "log: default: 2"]);
}

#[test]
fn the_prompt_answers_and_remembers() {
    let (mut browser, rx) = page("<title>T</title><p id=p>hi</p>");
    let node = row(&browser.inspect_tree(&all(&browser)), "p").id;
    said(&rx);
    let mut ask = |source: &str| {
        browser.run_in_console(source, Some(node));
        said(&rx).join("|").lines().next().unwrap_or_default().to_string()
    };
    assert_eq!(ask("document.title"), "result: 'T'");
    assert_eq!(ask("let kept = 41"), "result: undefined");
    assert_eq!(ask("kept + 1;"), "result: 42");
    assert_eq!(ask("{a: 1}"), "result: {a: 1}");
    assert_eq!(ask("$0.textContent + $('p').id + $$('p').length"), "result: 'hip1'");
    assert_eq!(ask("await Promise.resolve(7)"), "result: 7");
    assert!(ask("nope.x").starts_with("error: Uncaught ReferenceError"));
    assert!(ask("if (").starts_with("error: Uncaught SyntaxError"));
    browser.evaluate_script("console.log(typeof $0)", "page").unwrap();
    assert_eq!(said(&rx), ["log: undefined"], "the helpers are the prompt's only");
}

#[test]
fn the_tree_unfolds_and_tells_the_way_to_a_node() {
    let (mut browser, _rx) = page("<body class=home><main id=m><p>one</p><!-- note --><p>two</p></main></body>");
    assert_eq!(browser.inspect_tree(&HashSet::new()).len(), 1);
    let rows = browser.inspect_tree(&all(&browser));
    let RowKind::Element { attributes, parts, open, .. } = &row(&rows, "main").kind else { panic!() };
    assert_eq!((attributes.as_slice(), *parts, *open), (&[("id".to_string(), "m".to_string())][..], true, true));
    assert!(rows.iter().any(|row| row.kind == RowKind::Comment("note".into())));
    assert!(rows.iter().any(|row| row.kind == RowKind::End("main".into())));
    let RowKind::Element { text, .. } = &row(&rows, "p").kind else { panic!() };
    assert_eq!(text.as_deref(), Some("one"));
    let path: Vec<String> = browser.inspect_node(row(&rows, "p").id).unwrap().path.into_iter().map(|(_, label)| label).collect();
    assert_eq!(path, ["html", "body.home", "main#m", "p"]);
    assert_eq!(browser.inspect_find("main p").len(), 2);
    assert_eq!(browser.inspect_find("two").len(), 1);
}

#[test]
fn rules_come_strongest_first_with_the_lost_ones_marked() {
    let (mut browser, _rx) = page(
        "<style>body{color:red;margin:0} p{color:blue;padding:4px} .a{color:green} p{margin:3px !important} @media print{p{color:pink}}</style><p class=a style='margin:9px'>x</p>",
    );
    let id = row(&browser.inspect_tree(&all(&browser)), "p").id;
    let facts = browser.inspect_node(id).unwrap();
    let selectors: Vec<&str> = facts.rules.iter().map(|rule| rule.selector.as_str()).collect();
    assert_eq!(selectors, [".a", "p", "p", "body"]);
    assert_eq!(facts.rules[3].from.as_deref(), Some("body"));
    assert!(facts.rules[3].declarations.iter().all(|d| d.property == "color" && d.lost));
    assert!(!facts.rules[0].declarations[0].lost);
    assert!(facts.rules[2].declarations.iter().find(|d| d.property == "color").unwrap().lost);
    assert!(facts.inline.iter().all(|d| d.lost), "{:?}", facts.inline);
    assert_eq!((facts.margin[0], facts.padding[0]), (3.0, 4.0));
    assert!(facts.computed.iter().any(|(name, value)| name == "color" && value == "rgb(0, 128, 0)"));

    browser.inspect_edit(id, &NodeEdit::Style("color".into(), "navy !important".into()));
    let facts = browser.inspect_node(id).unwrap();
    assert!(facts.inline.iter().any(|d| d.property == "color" && d.important && !d.lost));
    browser.inspect_edit(id, &NodeEdit::Attribute("class".into(), None));
    assert_eq!(browser.inspect_node(id).unwrap().rules.len(), 3);
    browser.inspect_edit(id, &NodeEdit::Remove);
    assert!(browser.inspect_node(id).is_none());
}

#[test]
fn requests_are_logged_for_their_page_only() {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/a.js?x=1", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in server.incoming().take(1) {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 2048]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nCache-Control: max-age=60\r\nContent-Length: 5\r\nConnection: close\r\n\r\nvar a");
        }
    });
    let network = crate::Network::new();
    let config = BrowserConfig { headless: true, debug: false, enable_javascript: true };
    let mut one = Browser::with_network(config.clone(), network.clone()).unwrap();
    let two = Browser::with_network(config, network).unwrap();
    one.set_inspected(true);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(one.fetch_bytes(&address)).unwrap();
    runtime.block_on(two.fetch_bytes(&address)).unwrap();
    let entry = one.requests().remove(0);
    assert_eq!((entry.status, entry.kind, entry.size, entry.cached), (200, "script", 5, false));
    assert!(entry.ended.is_some_and(|ended| ended >= entry.started));
    assert!(entry.received.iter().any(|(name, _)| name == "content-type"));
    assert_eq!(one.request_reply(entry.id).as_deref(), Some("var a"));
    let other = two.requests();
    assert!(other.len() == 1 && other[0].cached && other[0].received.is_empty(), "the cache is shared, the log is not");
    one.set_inspected(false);
    assert_eq!(one.request_reply(entry.id), None);
}
