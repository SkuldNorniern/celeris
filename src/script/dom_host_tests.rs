use super::*;

fn fixture() -> (
    Box<dyn ScriptEngine>,
    Rc<RefCell<dom::Node>>,
    std::sync::mpsc::Receiver<(String, String)>,
) {
    let mut parser = crate::html::parser::Parser::new(
        "<html id='root'><body><p id='target'>original</p><p id='target'>second</p><p id=''>empty</p></body></html>".into(),
    );
    let root = Rc::new(RefCell::new(parser.parse().root().unwrap().clone()));
    let mut engine = default_engine();
    let (tx, rx) = std::sync::mpsc::channel();
    engine.set_console_sender(tx);
    engine.begin_page();
    engine.bind_document(root.clone());
    (engine, root, rx)
}

#[test]
fn lookup_preserves_identity_across_scripts_and_attribute_changes() {
    let (mut engine, root, rx) = fixture();
    engine.run_script("var saved = document.getElementById('target'); saved.marker = 42; saved.setAttribute('ID', 'changed'); saved.setAttribute('data-n', 7);", "first.js").unwrap();
    engine.run_script("console.log(saved === document.getElementById('changed'), saved.marker, saved.getAttribute('DATA-N'), document.getElementById('missing') === null, document.getElementById('') === null, saved === document.getElementById('target'));", "second.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "true 42 7 true true false");
    let mut root = root.borrow_mut();
    let changed = root.find_and_modify_child_by_id("changed").unwrap();
    assert_eq!(changed.get_attribute("data-n"), Some("7"));
    drop(root);
    engine.run_script("saved.removeAttribute('data-n'); console.log(saved.hasAttribute('data-n'), saved.getAttribute('data-n') === null);", "third.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "false true");
}

#[test]
fn an_event_for_a_dropped_node_goes_nowhere() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script("console.log(document.__celeris_wrap(987654) === null); __celeris_schedule_event(987654, 'animationend', 'fade', 1, '');", "late.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "true");
    std::thread::sleep(std::time::Duration::from_millis(5));
    engine.pump_due();
    assert!(rx.try_recv().is_err());
}

#[test]
fn document_owner_document_is_null() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script("console.log(document.ownerDocument === null, (document.ownerDocument || document) === document);", "owner.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "true true");
}

#[test]
fn attributes_expose_named_and_indexed_entries() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script("var p = document.getElementById('target'); p.setAttribute('data-x', '1'); console.log(p.getAttributeNames().join(','), p.attributes.length, p.attributes['data-x'].value, p.attributes[0].name, p.attributes.missing === undefined);", "attrs.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "id,data-x 2 1 id true");
}

#[test]
fn document_node_members_have_document_values() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script("console.log(document.nodeType, document.nodeName, document.parentNode === null, document.parentElement === null, document.isConnected);", "docnode.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "9 #document true true true");
}

#[test]
fn invalid_receivers_and_arguments_throw_without_mutating() {
    let (mut engine, root, rx) = fixture();
    engine
        .run_script("var element = document.getElementById('target');", "setup")
        .unwrap();
    for source in [
        "document.getElementById.call({}, 'target')",
        "element.setAttribute.call({}, 'id', 'wrong')",
        "element.getAttribute.call(document, 'id')",
        "element.setAttribute('id')",
        "element.setAttribute('id', Symbol('x'))",
    ] {
        engine
            .run_script(
                &format!(
                    "try {{ {source}; console.log('missed'); }} catch(e) {{ console.log(e.name); }}"
                ),
                "invalid",
            )
            .unwrap();
        assert_eq!(rx.try_recv().unwrap().1, "TypeError", "{source}");
    }
    engine.run_script("try { element.setAttribute('bad name', 'x'); } catch(e) { console.log(e.name, e.code); }", "invalid name").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "InvalidCharacterError 5");
    assert!(
        root.borrow_mut()
            .find_and_modify_child_by_id("wrong")
            .is_none()
    );
}

#[test]
fn text_insertion_uses_tree_order_and_keeps_literal_unicode_text() {
    let (mut engine, root, rx) = fixture();
    engine.run_script(r#"
        var element = document.getElementById('target');
        element.insertAdjacentText('beforebegin', 'before');
        element.insertAdjacentText('AFTERBEGIN', '<b>\uD55C\uAD6D\uC5B4</b>');
        element.insertAdjacentText('beforeend', 'last');
        element.insertAdjacentText('afterend', 'after');
        try { element.insertAdjacentText('wrong', 'lost'); } catch(e) { console.log(e.name, e.code); }
    "#, "text.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "SyntaxError 12");
    fn text(node: &dom::Node) -> String {
        match node.node_type() {
            dom::NodeType::Text(value) => value.clone(),
            _ => node.children().iter().map(text).collect(),
        }
    }
    assert_eq!(
        text(&root.borrow()),
        "before<b>\u{d55c}\u{ad6d}\u{c5b4}</b>originallastaftersecondempty"
    );
}

#[test]
fn replacing_the_page_discards_wrappers_and_old_document_bindings() {
    let (mut engine, _, rx) = fixture();
    engine
        .run_script("var old = document.getElementById('target');", "old")
        .unwrap();
    engine.begin_page();
    engine
        .run_script("console.log(typeof old, typeof document);", "new")
        .unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "undefined undefined");
}

fn page(html: &str) -> (
    Box<dyn ScriptEngine>,
    Rc<RefCell<dom::Node>>,
    std::sync::mpsc::Receiver<(String, String)>,
) {
    let mut parser = crate::html::parser::Parser::new(html.into());
    let root = Rc::new(RefCell::new(parser.parse().root().unwrap().clone()));
    let mut engine = default_engine();
    let (tx, rx) = std::sync::mpsc::channel();
    engine.set_console_sender(tx);
    engine.begin_page();
    engine.bind_document(root.clone());
    (engine, root, rx)
}

/// A page at an https origin, for APIs that refuse opaque origins.
fn secure_fixture() -> (
    Box<dyn ScriptEngine>,
    Rc<RefCell<dom::Node>>,
    std::sync::mpsc::Receiver<(String, String)>,
) {
    let mut parser = crate::html::parser::Parser::new("<html id='root'><body></body></html>".into());
    let root = Rc::new(RefCell::new(parser.parse().root().unwrap().clone()));
    let mut engine = default_engine();
    let (tx, rx) = std::sync::mpsc::channel();
    engine.set_console_sender(tx);
    engine.begin_page();
    engine.set_page("https://example.com/", (800, 600));
    engine.bind_document(root.clone());
    (engine, root, rx)
}

fn logs(rx: &std::sync::mpsc::Receiver<(String, String)>) -> Vec<String> {
    rx.try_iter().map(|(_, message)| message).collect()
}

#[test]
fn a_template_set_again_gives_its_new_contents() {
    let (mut engine, _root, rx) = page("<html><body></body></html>");
    engine.run_script(r#"
        var t = document.createElement('template');
        t.innerHTML = '<p>one</p>';
        var content = t.content, first = content.removeChild(content.firstChild);
        t.innerHTML = '<div><pre><!></pre></div><!>';
        console.log(first.outerHTML, t.content === content, content.childNodes.length, content.firstChild.nodeName, t.innerHTML, t.childNodes.length);
        t.innerHTML = '';
        console.log(content.firstChild, t.innerHTML === '');
    "#, "template.js").unwrap();
    assert_eq!(logs(&rx), ["<p>one</p> true 2 DIV <div><pre><!----></pre></div><!----> 0", "null true"]);
}

#[test]
fn custom_properties_keep_their_case() {
    let (mut engine, _root, rx) = page("<html><body><p id='p' style='--Ab: 1; COLOR: red'></p></body></html>");
    engine.run_script(r#"
        var s = document.getElementById('p').style;
        s.setProperty('--aB', '2'); s.setProperty('TOP', '1px');
        console.log(s.cssText, s.getPropertyValue('--Ab'), s.getPropertyValue('--ab') === '', s.removeProperty('--aB'), s.getPropertyValue('--Ab'));
    "#, "case.js").unwrap();
    assert_eq!(logs(&rx), ["--Ab: 1; color: red; --aB: 2; top: 1px; 1 true 2 1"]);
}

#[test]
fn scripts_build_and_edit_the_tree() {
    let (mut engine, root, rx) = page("<html><head><title>T</title></head><body><h1 id='h'>Old &amp; plain</h1><ul id='list'></ul><p class='a b'>x</p></body></html>");
    engine.run_script(r#"
        var h = document.getElementById('h');
        console.log(h.textContent, h.tagName, h.nodeType, h.parentNode === document.body);
        h.textContent = 'New <b>';
        var list = document.getElementById('list');
        ['one', 'two'].forEach(function (word) {
            var li = document.createElement('li');
            li.textContent = word;
            li.className = 'item';
            list.appendChild(li);
        });
        console.log(list.children.length, list.firstElementChild.textContent, list.lastChild.textContent);
        console.log(document.querySelectorAll('li.item').length, document.querySelector('ul > li').textContent);
        var p = document.querySelector('p.a');
        p.classList.add('c'); p.classList.remove('a'); p.classList.toggle('b');
        p.style.color = 'green'; p.style.fontSize = '20px';
        console.log(p.className, p.getAttribute('style'), p.style.color);
        list.innerHTML = '<li>three</li><li>four</li>';
        console.log(list.childElementCount, list.innerHTML);
        list.lastChild.remove();
        var fragment = document.createDocumentFragment();
        fragment.appendChild(document.createTextNode('frag'));
        document.body.appendChild(fragment);
        console.log(document.title, document.body.lastChild.textContent, p.closest('body').tagName);
    "#, "build.js").unwrap();
    assert_eq!(logs(&rx), [
        "Old & plain H1 1 true",
        "2 one two",
        "2 one",
        "c color: green; font-size: 20px; green",
        "2 <li>three</li><li>four</li>",
        "T frag BODY",
    ]);
    let mut text = String::new();
    super::dom_tree::text_content(&root.borrow(), &mut text);
    assert!(text.contains("New <b>") && text.contains("three") && !text.contains("four") && text.ends_with("frag"), "{text}");
}

#[test]
fn listeners_and_timers_run_when_the_page_loads() {
    let (mut engine, _root, rx) = page("<html><body><div id='outer'><button id='b'>go</button></div></body></html>");
    engine.run_script(r#"
        document.addEventListener('DOMContentLoaded', function (e) { console.log('ready', document.readyState, e.type); });
        window.addEventListener('load', function () { console.log('load'); });
        setTimeout(function (n) { console.log('timeout', n); }, 10, 7);
        setTimeout(function () { console.log('first'); }, 0);
        var outer = document.getElementById('outer');
        outer.addEventListener('click', function (e) { console.log('bubbled to', this.id, 'from', e.target.id); });
        var button = document.getElementById('b');
        button.onclick = function () { console.log('onclick'); };
        button.addEventListener('click', function (e) { e.stopPropagation(); console.log('stopped'); }, { once: true });
        button.dispatchEvent(new Event('click', { bubbles: true }));
        button.dispatchEvent(new Event('click', { bubbles: true }));
    "#, "events.js").unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(logs(&rx), [
        "onclick", "stopped",
        "onclick", "bubbled to outer from b",
        "ready interactive DOMContentLoaded", "load", "first", "timeout 7",
    ]);
}

#[test]
fn events_capture_down_then_bubble_up() {
    let (mut engine, _root, rx) = page("<html><body><div id='outer'><button id='b'>go</button></div></body></html>");
    engine.run_script(r#"
        var outer = document.getElementById('outer'), button = document.getElementById('b');
        function say(name) { return function (e) { console.log(name, e.eventPhase); }; }
        window.addEventListener('x', say('window capture'), true);
        outer.addEventListener('x', say('outer capture'), { capture: true });
        outer.addEventListener('x', say('outer bubble'));
        button.addEventListener('x', say('button'));
        button.dispatchEvent(new Event('x', { bubbles: true }));
        console.log('--');
        button.dispatchEvent(new Event('x'));
        console.log('--');
        var same = say('same');
        button.addEventListener('y', same); button.addEventListener('y', same); button.addEventListener('y', same, true);
        button.removeEventListener('y', same, true);
        var second = function () { console.log('second'); };
        button.addEventListener('y', function () { button.removeEventListener('y', second); });
        button.addEventListener('y', second);
        button.dispatchEvent(new Event('y'));
    "#, "phases.js").unwrap();
    assert_eq!(logs(&rx), [
        "window capture 1", "outer capture 1", "button 2", "outer bubble 3", "--",
        "window capture 1", "outer capture 1", "button 2", "--",
        "same 2",
    ]);
}

#[test]
fn many_listeners_add_and_fire_in_linear_time() {
    let (mut engine, _root, rx) = page("<html><body></body></html>");
    let started = std::time::Instant::now();
    engine.run_script(r#"
        var hits = 0;
        for (var i = 0; i < 5000; i++) {
            var el = document.createElement('i');
            el.addEventListener('x', function () { hits++; });
            el.dispatchEvent(new Event('x'));
        }
        console.log(hits);
    "#, "many.js").unwrap();
    assert_eq!(logs(&rx), ["5000"]);
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

#[test]
fn children_removed_by_text_or_html_assignment_can_be_reinserted() {
    let (mut engine, _root, rx) = page("<html><body></body></html>");
    engine.run_script(r#"
        var box = document.createElement('div');
        box.innerHTML = '<b>1</b><i>2</i>';
        var kept = [].slice.call(box.childNodes);
        box.textContent = '';
        var fragment = document.createDocumentFragment();
        fragment.appendChild(kept[0]);
        fragment.appendChild(kept[1]);
        document.body.appendChild(fragment);
        var doc = document.implementation.createHTMLDocument('');
        doc.body.innerHTML = '<form></form><form></form>';
        console.log(document.body.innerHTML, box.childNodes.length, doc.body.childNodes.length);
    "#, "reinsert.js").unwrap();
    assert_eq!(logs(&rx), ["<b>1</b><i>2</i> 0 2"]);
}

#[test]
fn the_document_is_a_node() {
    let (mut engine, _root, rx) = page("<html><body><p id='a'>x</p></body></html>");
    engine.run_script(r#"
        var kids = document.childNodes;
        var copy = [].slice.call(kids);
        [].push.apply(copy, kids);
        console.log(kids.length > 0, copy.length === kids.length * 2, document.firstChild === document.documentElement || document.firstChild.nodeType !== 1);
    "#, "doc.js").unwrap();
    assert_eq!(logs(&rx), ["true true true"]);
}

#[test]
fn microtasks_run_after_each_script_and_each_task() {
    let (mut engine, _root, rx) = page("<html><body></body></html>");
    engine.run_script(r#"
        setTimeout(function () {
            console.log('timer 1');
            Promise.resolve().then(function () { console.log('micro from timer 1'); });
        }, 0);
        setTimeout(function () { console.log('timer 2'); }, 0);
        queueMicrotask(function () { console.log('queued'); });
        Promise.resolve().then(function () { console.log('then'); });
        (async function () { await null; console.log('awaited'); })();
        console.log('script');
    "#, "tasks.js").unwrap();
    engine.run_script("console.log('next script');", "next.js").unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(logs(&rx), [
        "script", "queued", "then", "awaited", "next script",
        "timer 1", "micro from timer 1", "timer 2",
    ]);
}

#[test]
fn web_platform_globals_describe_the_page() {
    let mut parser = crate::html::parser::Parser::new("<html><body></body></html>".into());
    let root = Rc::new(RefCell::new(parser.parse().root().unwrap().clone()));
    let mut engine = default_engine();
    let (tx, rx) = std::sync::mpsc::channel();
    engine.set_console_sender(tx);
    engine.begin_page();
    engine.set_page("https://example.com/a/b?q=1#top", (800, 600));
    engine.set_cookie_access(std::sync::Arc::new(crate::Network::new()));
    engine.bind_document(root);
    if let Ok(message) = rx.try_recv() {
        panic!("prelude: {:?}", message);
    }
    let checks = [
        ("location.hostname + ' ' + location.pathname + ' ' + location.search + ' ' + location.hash", "example.com /a/b ?q=1 #top"),
        ("new URL('../c?x=1 2', location.href).href", "https://example.com/c?x=1%202"),
        ("new URL('//cdn.example.org/s.js', 'https://a.test/').origin", "https://cdn.example.org"),
        ("new URLSearchParams('a=1&b=x+y&a=3').getAll('a').join() + ' ' + new URLSearchParams({k: 'v w'}).toString()", "1,3 k=v+w"),
        ("var u = new URL('https://h.test/p'); u.searchParams.set('q', 'z'); u.href", "https://h.test/p?q=z"),
        ("navigator.userAgent.indexOf('Mozilla/5.0') + ' ' + typeof navigator.language", "0 string"),
        ("navigator.languages.indexOf('en') >= 0 && navigator.hardwareConcurrency > 0 && navigator.userAgentData.brands.length", "2"),
        ("innerWidth + 'x' + innerHeight + ' ' + matchMedia('(min-width: 700px)').matches + ' ' + matchMedia('(max-width: 700px)').matches", "800x600 true false"),
        ("localStorage.setItem('k', 1); localStorage.getItem('k') + ' ' + localStorage.length", "1 1"),
        ("navigator.storage + ' ' + typeof navigator.storage.getDirectory + ' ' + (navigator.storage.estimate() instanceof Promise) + ' ' + navigator.permissions", "[object StorageManager] function true [object Permissions]"),
        ("document.cookie = 'a=1; path=/'; document.cookie = 'b=2'; document.cookie", "b=2; a=1"),
        ("atob(btoa('hello')) + ' ' + new TextDecoder().decode(new TextEncoder().encode('한글'))", "hello 한글"),
        ("var r = crypto.getRandomValues(new Uint8Array(32)); crypto.randomUUID().length + ' ' + (r.length === 32) + ' ' + /^[0-9a-f-]{36}$/.test(crypto.randomUUID())", "36 true true"),
        ("var e = new TextEncoder().encode('é'); e.length + ' ' + e[0] + ' ' + (e instanceof Uint8Array)", "2 195 true"),
        ("history.pushState({n: 1}, '', '/next'); location.pathname + ' ' + history.state.n + ' ' + history.length", "/next 1 2"),
    ];
    for (check, expected) in checks {
        // Statements first, the value to print last.
        let (statements, value) = check.rsplit_once(';').unwrap_or(("", check));
        let source = format!("console.log((function () {{ {statements}; return ({value}); }})());");
        engine.run_script(&source, "check").unwrap_or_else(|e| panic!("{check}: {e}"));
        assert_eq!(rx.try_recv().unwrap().1, expected, "{}", check);
    }
    assert_eq!(
        engine.take_page_requests(),
        [PageRequest::UrlChanged { url: "https://example.com/next".into(), replace: false }]
    );
    engine.run_script("location.hash = 'h'; location.href = '/other?x'; location.replace('https://b.test/'); history.go(-5);", "navigate").unwrap();
    assert_eq!(
        engine.take_page_requests(),
        [
            PageRequest::UrlChanged { url: "https://example.com/next#h".into(), replace: false },
            PageRequest::Navigate { url: "https://example.com/other?x".into(), replace: false },
            PageRequest::Navigate { url: "https://b.test/".into(), replace: true },
            PageRequest::Traverse { delta: -3 },
        ]
    );
    let error = engine.run_script("history.pushState(null, '', 'https://elsewhere.test/');", "cross origin").unwrap_err();
    assert!(error.contains("SecurityError"), "{error}");
}

#[test]
fn current_script_names_the_running_element() {
    let mut parser = crate::html::parser::Parser::new("<html><body><script id='s' src='app.js'></script></body></html>".into());
    let root = Rc::new(RefCell::new(parser.parse().root().unwrap().clone()));
    let script_id = {
        let mut root = root.borrow_mut();
        root.find_and_modify_child_by_id("s").map(|node| node.id()).unwrap()
    };
    let mut engine = default_engine();
    let (tx, rx) = std::sync::mpsc::channel();
    engine.set_console_sender(tx);
    engine.begin_page();
    engine.set_page("https://site.test/dir/page.html", (800, 600));
    engine.bind_document(root);
    engine.set_current_script(Some(script_id));
    engine.run_script("console.log(document.currentScript.id, document.currentScript.getAttribute('src'), document.currentScript.src);", "app.js").unwrap();
    engine.set_current_script(None);
    engine.run_script("console.log(document.currentScript);", "later").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "s app.js https://site.test/dir/app.js");
    assert_eq!(rx.try_recv().unwrap().1, "null");
}

#[test]
fn legacy_event_creation_and_namespaced_elements() {
    let (mut engine, _root, rx) = page("<html><body><div id='d'></div></body></html>");
    engine.run_script(r#"
        var d = document.getElementById('d');
        var seen = [];
        d.addEventListener('foo', function (e) { seen.push(e.type + ':' + e.bubbles + ':' + (e.detail || '')); });
        document.body.addEventListener('foo', function () { seen.push('body'); });
        var e = document.createEvent('Event');
        e.initEvent('foo', true, true);
        d.dispatchEvent(e);
        var c = document.createEvent('CustomEvent');
        c.initCustomEvent('foo', false, false, 'x');
        d.dispatchEvent(c);
        console.log(seen.join(' '), e instanceof Event, c instanceof CustomEvent);
        var svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        d.appendChild(svg);
        console.log(d.firstChild === svg, d.children.length);
    "#, "events.js").unwrap();
    assert_eq!(logs(&rx), ["foo:true: body foo:false:x true true", "true 1"]);
}

#[test]
fn tree_walkers_canvas_state_and_css_supports() {
    let (mut engine, _root, rx) = page("<html><body><div id='d'><p>a<b>b</b></p><!--c--><span>s</span></div></body></html>");
    engine.run_script(r#"
        var d = document.getElementById('d');
        var w = document.createTreeWalker(d, NodeFilter.SHOW_ELEMENT);
        var names = [];
        for (var n = w.nextNode(); n; n = w.nextNode()) names.push(n.tagName);
        var texts = [];
        var it = document.createNodeIterator(d, NodeFilter.SHOW_TEXT);
        for (var t = it.nextNode(); t; t = it.nextNode()) texts.push(t.data || t.textContent);
        console.log(names.join(','), texts.join(','), w.previousNode().tagName);
        var canvas = document.createElement('canvas');
        var ctx = canvas.getContext('2d');
        ctx.fillStyle = 'red'; var a = ctx.fillStyle;
        ctx.fillStyle = 'not a color'; var b = ctx.fillStyle;
        ctx.save(); ctx.strokeStyle = 'rgba(0, 0, 255, 0.5)'; ctx.translate(5, 6); var c = ctx.strokeStyle + ' ' + ctx.getTransform().e;
        ctx.restore();
        console.log(a, b, c, ctx.strokeStyle, ctx.getTransform().e, canvas.getContext('webgl'), document.createElement('div').getContext);
        console.log(CSS.supports('display', 'grid'), CSS.supports('(display: grid) and (color: red)'), CSS.supports('display', 'bogus'), CSS.supports('selector(:has(a))'));
    "#, "walk.js").unwrap();
    assert_eq!(logs(&rx), [
        "P,B,SPAN a,b,s B",
        "#ff0000 #ff0000 rgba(0, 0, 255, 0.502) 5 #000000 0 null undefined",
        "true true false true",
    ]);
}

#[test]
fn window_is_a_global_window_interface() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script("console.log(typeof Window, window instanceof Window, window instanceof EventTarget, typeof Window.prototype.addEventListener);", "window.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "function true true function");
}

#[test]
fn template_content_moves_its_children_into_a_fragment() {
    let (mut engine, _root, rx) = fixture();
    engine
        .run_script(
            "var t = document.createElement('template'); t.innerHTML = '<b>x</b>'; var c = t.content; console.log(c.childNodes.length, c.firstChild.tagName, t.childNodes.length, t.content === c);",
            "template.js",
        )
        .unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "1 B 0 true");
}

#[test]
fn attach_shadow_exposes_open_roots_and_hosts() {
    let (mut engine, _root, rx) = fixture();
    engine
        .run_script(
            "var h = document.createElement('div'); var s = h.attachShadow({ mode: 'open' }); console.log(h.shadowRoot === s, s.host === h, s.mode); var c = document.createElement('div'); c.attachShadow({ mode: 'closed' }); console.log(c.shadowRoot);",
            "shadow.js",
        )
        .unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "true true open");
    assert_eq!(rx.try_recv().unwrap().1, "null");
}

#[test]
fn abort_without_reason_gives_an_abort_error() {
    let (mut engine, _root, rx) = fixture();
    engine
        .run_script(
            "var c = new AbortController(); var seen = []; c.signal.addEventListener('abort', function () { seen.push('listener'); }); c.abort(); console.log(c.signal.aborted, c.signal.reason instanceof DOMException, c.signal.reason.name, seen.join(',')); var d = new AbortController(); d.abort('stop'); console.log(d.signal.reason);",
            "abort.js",
        )
        .unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "true true AbortError listener");
    assert_eq!(rx.try_recv().unwrap().1, "stop");
}

#[test]
fn posted_messages_and_zero_timers_run_before_dom_content_loaded() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script(r#"
        var channel = new MessageChannel();
        var flushed = false;
        channel.port1.onmessage = function (event) { flushed = event.data === 'flush'; console.log('message', event.data); };
        channel.port2.postMessage('flush');
        setTimeout(function () { console.log('timer', flushed); }, 0);
        document.addEventListener('DOMContentLoaded', function () { console.log('dcl', flushed); });
    "#, "messages.js").unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(logs(&rx), ["message flush", "dcl true", "timer true"]);
}

#[test]
fn abort_signal_is_a_class_with_static_helpers() {
    let (mut engine, _root, rx) = fixture();
    engine
        .run_script(
            "var c = new AbortController(); console.log(c.signal instanceof AbortSignal, typeof AbortSignal.abort, typeof AbortSignal.timeout, typeof AbortSignal.any); var seen = []; c.signal.onabort = function () { seen.push('on'); }; c.abort(new Error('stop')); console.log(c.signal.aborted, c.signal.reason.message, seen.join(',')); var s = AbortSignal.abort(); console.log(s.aborted, s.reason.name); var any = AbortSignal.any([new AbortController().signal, c.signal]); console.log(any.aborted, any.reason.message);",
            "signal.js",
        )
        .unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "true function function function");
    assert_eq!(rx.try_recv().unwrap().1, "true stop on");
    assert_eq!(rx.try_recv().unwrap().1, "true AbortError");
    assert_eq!(rx.try_recv().unwrap().1, "true stop");
}

#[test]
fn broadcast_channel_peers_hear_each_other_and_gap_stubs_exist() {
    let (mut engine, _root, rx) = fixture();
    engine
        .run_script(
            r#"var a = new BroadcastChannel('news'), b = new BroadcastChannel('news'), other = new BroadcastChannel('x'); var got = []; b.onmessage = function (e) { got.push('b:' + e.data); }; a.onmessage = function () { got.push('a'); }; other.onmessage = function () { got.push('x'); }; a.postMessage('hi'); setTimeout(function () { console.log('bc', got.join(',')); b.close(); a.postMessage('again'); setTimeout(function () { console.log('closed', got.join(',')); }, 0); }, 0); console.log('sw', typeof navigator.serviceWorker.register, 'serviceWorker' in navigator); console.log('notif', Notification.permission, new Notification('t', { body: 'b' }).body);"#,
            "gaps.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "sw function true");
    assert_eq!(rx.try_recv().unwrap().1, "notif default b");
    assert_eq!(rx.try_recv().unwrap().1, "bc b:hi");
    assert_eq!(rx.try_recv().unwrap().1, "closed b:hi");
}

#[test]
fn indexed_db_upgrades_indexes_and_walks_cursors() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var req = indexedDB.open('app', 1);
req.onupgradeneeded = function (e) {
  var s = req.result.createObjectStore('notes', { keyPath: 'id', autoIncrement: true });
  s.createIndex('by_tag', 'tag', { multiEntry: true });
  s.add({ tag: ['x', 'y'], text: 'a' });
  s.add({ tag: ['y'], text: 'b' });
  console.log('upgrade ' + e.oldVersion + '->' + e.newVersion);
};
req.onsuccess = function () {
  var db = req.result;
  console.log('open v' + db.version + ' stores ' + db.objectStoreNames.join(','));
  var read = db.transaction('notes', 'readonly');
  var tagged = read.objectStore('notes').index('by_tag').getAll('y');
  var count = read.objectStore('notes').count();
  read.oncomplete = function () {
    console.log('y ' + tagged.result.map(function (r) { return r.text; }).join(','));
    console.log('count ' + count.result);
    var write = db.transaction('notes', 'readwrite');
    write.objectStore('notes').put({ id: 1, tag: ['z'], text: 'A' });
    write.objectStore('notes').delete(2);
    write.oncomplete = function () {
      var check = db.transaction('notes').objectStore('notes');
      var keys = check.getAllKeys();
      var walk = check.openCursor();
      var seen = [];
      walk.onsuccess = function () {
        var cursor = walk.result;
        if (!cursor) {
          console.log('walk ' + seen.join(',') + ' keys ' + keys.result.join(','));
          return;
        }
        seen.push(cursor.key + ':' + cursor.value.text);
        cursor.continue();
      };
    };
  };
};"##,
            "idb-flow.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "upgrade 0->1");
    assert_eq!(rx.try_recv().unwrap().1, "open v1 stores notes");
    assert_eq!(rx.try_recv().unwrap().1, "y a,b");
    assert_eq!(rx.try_recv().unwrap().1, "count 2");
    assert_eq!(rx.try_recv().unwrap().1, "walk 1:A keys 1");
}

#[test]
fn indexed_db_reports_dom_errors_and_read_only_writes() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var req = indexedDB.open('errs', 1);
req.onupgradeneeded = function () { req.result.createObjectStore('s', { keyPath: 'k' }).add({ k: 'a' }); };
req.onsuccess = function () {
  var db = req.result;
  var t = db.transaction('s', 'readonly');
  try { t.objectStore('s').put({ k: 'b' }); } catch (e) { console.log('ro ' + e.name); }
  try { t.objectStore('nope'); } catch (e) { console.log('nf ' + e.name); }
  var w = db.transaction('s', 'readwrite');
  var dup = w.objectStore('s').add({ k: 'a' });
  dup.onerror = function (ev) { console.log('dup ' + dup.error.name); ev.preventDefault(); };
  w.oncomplete = function () { console.log('done ' + db.version); };
};"##,
            "idb-errors.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "ro ReadOnlyError");
    assert_eq!(rx.try_recv().unwrap().1, "nf NotFoundError");
    assert_eq!(rx.try_recv().unwrap().1, "dup ConstraintError");
    assert_eq!(rx.try_recv().unwrap().1, "done 1");
}

#[test]
fn indexed_db_orders_keys_by_spec_type_rank() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var req = indexedDB.open('keys', 1);
req.onupgradeneeded = function () {
  var s = req.result.createObjectStore('k');
  [['b', 'v'], [2, 'v'], [[1], 'v'], ['a', 'v'], [1, 'v'], [new Date(5), 'v'], [new Uint8Array([7]).buffer, 'v']]
    .forEach(function (pair) { s.add(pair[1], pair[0]); });
};
function name(k) {
  if (k instanceof Date) return 'D';
  if (k instanceof ArrayBuffer) return 'B';
  if (Array.isArray(k)) return 'A' + k[0];
  return String(k);
}
req.onsuccess = function () {
  var store = req.result.transaction('k').objectStore('k');
  var walk = store.openCursor();
  var seen = [];
  walk.onsuccess = function () {
    var cursor = walk.result;
    if (cursor) { seen.push(name(cursor.key)); cursor.continue(); return; }
    console.log('keys ' + seen.join(','));
    var range = store.count(IDBKeyRange.bound(1, 2));
    range.onsuccess = function () { console.log('range ' + range.result); };
    var back = store.openCursor(null, 'prev');
    var reversed = [];
    back.onsuccess = function () {
      var c = back.result;
      if (!c || reversed.length === 2) { console.log('back ' + reversed.join(',')); return; }
      reversed.push(name(c.key));
      c.continue();
    };
  };
};"##,
            "idb-keys.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "keys 1,2,D,a,b,B,A1");
    assert_eq!(rx.try_recv().unwrap().1, "range 2");
    assert_eq!(rx.try_recv().unwrap().1, "back A1,B");
}

#[test]
fn indexed_db_records_survive_a_new_engine_on_the_same_profile() {
    let dir = std::env::temp_dir().join(format!("celeris-idb-js-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let (mut engine, _root, rx) = secure_fixture();
        engine.set_indexed_db(std::sync::Arc::new(crate::indexed_db::IndexedDb::in_directory(dir.clone())));
        engine
            .run_script(
                r##"var req = indexedDB.open('keep', 1);
req.onupgradeneeded = function () { req.result.createObjectStore('k').add({ n: 7 }, 'a'); };
req.onsuccess = function () { req.result.close(); console.log('wrote'); };"##,
                "idb-write.js",
            )
            .unwrap();
        engine.dom_content_loaded().unwrap();
        assert_eq!(rx.try_recv().unwrap().1, "wrote");
    }
    {
        let (mut engine, _root, rx) = secure_fixture();
        engine.set_indexed_db(std::sync::Arc::new(crate::indexed_db::IndexedDb::in_directory(dir.clone())));
        engine
            .run_script(
                r##"var req = indexedDB.open('keep');
req.onsuccess = function () {
  var get = req.result.transaction('k').objectStore('k').get('a');
  get.onsuccess = function () { console.log('read ' + get.result.n); };
};"##,
                "idb-read.js",
            )
            .unwrap();
        engine.dom_content_loaded().unwrap();
        assert_eq!(rx.try_recv().unwrap().1, "read 7");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The next log line once the engine has pumped for a while (workers report
/// from their own threads).
fn next_log_while_pumping(engine: &mut Box<dyn ScriptEngine>, rx: &std::sync::mpsc::Receiver<(String, String)>) -> String {
    for _ in 0..6000 {
        engine.pump_due();
        if let Ok((_, message)) = rx.try_recv() {
            return message;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("no log from the page within 30 seconds");
}

#[test]
fn dedicated_workers_echo_messages_on_their_own_thread() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var source = "onmessage = function (e) { postMessage('echo ' + e.data.n); };";
var w = new Worker('data:text/javascript,' + encodeURIComponent(source));
w.onmessage = function (e) { console.log('main got ' + e.data); w.terminate(); };
w.postMessage({ n: 4 });"##,
            "worker-echo.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "main got echo 4");
}

#[test]
fn worker_scripts_import_others_and_report_errors() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var source = "importScripts('data:text/javascript,var%20added%20%3D%202%3B'); postMessage(added * 10);";
var w = new Worker('data:text/javascript,' + encodeURIComponent(source));
w.onmessage = function (e) { console.log('main got ' + e.data); };
var failing = new Worker('data:text/javascript,' + encodeURIComponent("throw new Error('boom');"));
failing.onerror = function (e) { console.log('error ' + e.message); failing.terminate(); };"##,
            "worker-import.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let mut got = vec![next_log_while_pumping(&mut engine, &rx), next_log_while_pumping(&mut engine, &rx)];
    got.sort();
    assert_eq!(got[0], "error Error: boom");
    assert_eq!(got[1], "main got 20");
}

#[test]
fn an_aborted_indexed_db_transaction_takes_back_its_writes() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var req = indexedDB.open('rollback', 1);
req.onupgradeneeded = function () { req.result.createObjectStore('s').add('kept', 1); };
req.onsuccess = function () {
  var db = req.result;
  var t = db.transaction('s', 'readwrite');
  t.objectStore('s').put('changed', 1);
  t.objectStore('s').add('extra', 2);
  t.abort();
  t.onabort = function () {
    var read = db.transaction('s');
    var all = read.objectStore('s').getAll();
    read.oncomplete = function () { console.log('after ' + all.result.join(',')); };
  };
};"##,
            "idb-rollback.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "after kept");
}

#[test]
fn an_aborted_indexed_db_upgrade_leaves_the_old_schema_and_version() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var first = indexedDB.open('rollback-upgrade', 1);
first.onupgradeneeded = function () { first.result.createObjectStore('a'); };
first.onsuccess = function () {
  first.result.close();
  var second = indexedDB.open('rollback-upgrade', 2);
  second.onupgradeneeded = function () { second.result.createObjectStore('b'); second.transaction.abort(); };
  second.onerror = function () {
    var third = indexedDB.open('rollback-upgrade');
    third.onsuccess = function () { console.log('stores ' + third.result.version + ' ' + third.result.objectStoreNames.join(',')); };
  };
};"##,
            "idb-upgrade-rollback.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "stores 1 a");
}

#[test]
fn dollar_keys_in_page_data_are_not_read_as_tags() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var req = indexedDB.open('dollar', 1);
req.onupgradeneeded = function () { req.result.createObjectStore('s'); };
req.onsuccess = function () {
  var db = req.result;
  var w = db.transaction('s', 'readwrite');
  w.objectStore('s').put({ '$date': 5, nested: { '$bin': 'x', '$$both': true }, when: new Date(7) }, 'k');
  w.oncomplete = function () {
    var get = db.transaction('s').objectStore('s').get('k');
    get.onsuccess = function () {
      var v = get.result;
      console.log('dollar ' + typeof v.$date + ' ' + v.$date + ' ' + v.nested.$bin + ' ' + v.nested.$$both + ' ' + v.when.getTime());
    };
  };
};"##,
            "idb-dollar.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "dollar number 5 x true 7");
}

#[test]
fn a_version_change_asks_open_connections_to_close() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var first = indexedDB.open('vc1', 1);
first.onupgradeneeded = function () { first.result.createObjectStore('s'); };
first.onsuccess = function () {
  var old = first.result;
  old.onversionchange = function (e) { console.log('vc ' + e.oldVersion + ' ' + e.newVersion); old.close(); };
  var second = indexedDB.open('vc1', 2);
  second.onsuccess = function () { console.log('upgraded ' + second.result.version); };
};"##,
            "idb-versionchange.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "vc 1 2");
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "upgraded 2");
}

#[test]
fn a_blocked_upgrade_waits_for_the_connections_to_close() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var first = indexedDB.open('vc2', 1);
first.onupgradeneeded = function () { first.result.createObjectStore('s'); };
first.onsuccess = function () {
  var old = first.result;
  old.onversionchange = function () { console.log('vc still open'); setTimeout(function () { old.close(); }, 5); };
  var second = indexedDB.open('vc2', 2);
  second.onblocked = function () { console.log('blocked'); };
  second.onsuccess = function () { console.log('upgraded ' + second.result.version); };
};"##,
            "idb-blocked.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "vc still open");
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "blocked");
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "upgraded 2");
}

#[test]
fn text_decoder_streams_join_split_characters() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var source = new ReadableStream({ start: function (c) { c.enqueue(new Uint8Array([0xe2, 0x82])); c.enqueue(new Uint8Array([0xac, 0x41])); c.close(); } });
var out = [];
var reader = source.pipeThrough(new TextDecoderStream()).getReader();
function pump() {
  reader.read().then(function (r) {
    if (r.done) { console.log('text ' + out.join('')); return; }
    out.push(r.value);
    pump();
  });
}
pump();"##,
            "streams-text.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "text \u{20ac}A");
}

#[test]
fn transforms_pipe_into_writable_sinks() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var collected = [];
var sink = new WritableStream({
  write: function (chunk) { collected.push(chunk); },
  close: function () { console.log('sink ' + collected.join(',')); }
});
new ReadableStream({ start: function (c) { c.enqueue('a'); c.enqueue('b'); c.close(); } })
  .pipeThrough(new TransformStream({ transform: function (chunk, ctrl) { ctrl.enqueue(chunk.toUpperCase()); } }))
  .pipeTo(sink);"##,
            "streams-pipe.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "sink A,B");
}

#[test]
fn structured_clone_and_digests_match_known_values() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var a = { x: [1, { y: new Date(0) }] };
var b = structuredClone(a);
console.log('clone ' + (b !== a) + ' ' + (b.x[1].y instanceof Date) + ' ' + (b.x[1].y.getTime()));
crypto.subtle.digest('SHA-256', new TextEncoder().encode('abc')).then(function (buffer) {
  var hex = Array.prototype.map.call(new Uint8Array(buffer), function (x) { return (x < 16 ? '0' : '') + x.toString(16); }).join('');
  console.log('sha256 ' + hex);
});"##,
            "clone-digest.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "clone true true 0");
    assert_eq!(rx.try_recv().unwrap().1, "sha256 ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}

#[test]
fn compression_streams_round_trip_through_pipes() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var text = 'zlib over a stream. '.repeat(200);
var bytes = new TextEncoder().encode(text);
var parts = [];
for (var i = 0; i < bytes.length; i += 333) parts.push(bytes.slice(i, i + 333));
var source = new ReadableStream({ start: function (c) { parts.forEach(function (p) { c.enqueue(p); }); c.close(); } });
var packed = source.pipeThrough(new CompressionStream('gzip')).pipeThrough(new DecompressionStream('gzip')).pipeThrough(new TextDecoderStream());
var reader = packed.getReader();
var out = '';
function pump() {
  reader.read().then(function (r) {
    if (r.done) { console.log('same ' + (out === text) + ' ' + out.length); return; }
    out += r.value;
    pump();
  });
}
pump();"##,
            "compression.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "same true 4000");
}

#[test]
fn fetch_answers_with_a_response_whose_body_is_a_stream() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"fetch('data:text/plain,hello%20fetch').then(function (response) {
  console.log('status ' + response.status + ' ' + response.ok);
  return response.body.getReader().read().then(function (chunk) {
    console.log('chunk ' + new TextDecoder().decode(chunk.value));
  });
}).then(function () { console.log('done'); }, function (e) { console.log('fetch failed ' + e); });"##,
            "fetch.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "status 200 true");
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "chunk hello fetch");
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "done");
}

#[test]
fn a_ten_megabyte_data_url_body_reaches_the_page_as_bytes() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var size = 10 * 1024 * 1024;
var url = 'data:application/octet-stream,' + 'a'.repeat(size);
fetch(url).then(function (response) { return response.arrayBuffer(); }).then(function (buffer) {
  var view = new Uint8Array(buffer);
  console.log('bytes ' + buffer.byteLength + ' ' + view[0] + ' ' + view[size - 1]);
}, function (e) { console.log('fetch failed ' + e); });"##,
            "big.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "bytes 10485760 97 97");
}

#[test]
fn blobs_files_and_form_data_hold_their_bytes() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var blob = new Blob(['ab', new Uint8Array([99])], { type: 'Text/Plain' });
var file = new File(['xyz'], 'note.txt', { type: 'text/plain' });
var form = new FormData();
form.append('name', 'value');
form.append('upload', file);
console.log('blob ' + blob.size + ' ' + blob.type + ' ' + file.name + ' ' + (form.get('upload') instanceof File) + ' ' + form.getAll('name').length);
blob.text().then(function (t) { console.log('text ' + t + ' ' + blob.slice(1, 3).size); });
var reader = new FileReader();
reader.onload = function () { console.log('read ' + reader.result); };
reader.readAsText(file);
console.log('url ' + URL.createObjectURL(file).indexOf('blob:') + ' ' + [].concat(Array.from(form.keys())).join('|'));"##,
            "blobs.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "blob 3 text/plain note.txt true 1");
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "url 0 name|upload");
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "text abc 2");
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "read xyz");
}

#[test]
fn media_queries_send_change_when_the_viewport_changes() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var mq = matchMedia('(max-width: 600px)');
console.log('before ' + mq.matches + ' ' + mq.media);
mq.addEventListener('change', function (e) { console.log('change ' + e.matches + ' ' + mq.matches + ' ' + innerWidth); });"##,
            "media.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "before false (max-width: 600px)");
    engine.set_viewport(400, 600);
    assert_eq!(rx.try_recv().unwrap().1, "change true true 400");
    engine.set_viewport(400, 600);
    assert!(rx.try_recv().is_err());
}

#[test]
fn message_channels_deliver_to_handlers_and_listeners() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var channel = new MessageChannel();
channel.port1.onmessage = function (event) { console.log('onmessage ' + event.data); };
channel.port2.addEventListener('message', function (event) { console.log('listener ' + event.data); });
channel.port2.start();
channel.port2.postMessage(7);
channel.port1.postMessage(8);
Promise.resolve(1).then(function () { console.log('promise'); });
queueMicrotask(function () { console.log('microtask'); });"##,
            "channel.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let mut seen = Vec::new();
    for _ in 0..4 {
        seen.push(next_log_while_pumping(&mut engine, &rx));
    }
    assert_eq!(seen[0], "promise");
    assert_eq!(seen[1], "microtask");
    assert!(seen.contains(&"onmessage 7".to_string()), "{seen:?}");
    assert!(seen.contains(&"listener 8".to_string()), "{seen:?}");
}

#[test]
fn unhandled_rejections_fire_an_event_and_report_the_uncaught_ones() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"window.addEventListener('unhandledrejection', function (event) {
  console.log('event ' + event.reason.message + ' ' + event.cancelable);
  if (event.reason.message === 'quiet') event.preventDefault();
});
Promise.reject(new Error('quiet'));
Promise.reject(new TypeError('loud'));"##,
            "rejections.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let mut seen = Vec::new();
    for _ in 0..3 {
        seen.push(next_log_while_pumping(&mut engine, &rx));
    }
    assert!(seen.contains(&"event quiet true".to_string()), "{seen:?}");
    assert!(seen.contains(&"event loud true".to_string()), "{seen:?}");
    assert!(seen.iter().any(|m| m.starts_with("Uncaught (in promise) TypeError: loud")), "{seen:?}");
    assert!(!seen.iter().any(|m| m.contains("Uncaught (in promise) Error: quiet")), "{seen:?}");
}

#[test]
fn a_ten_megabyte_binary_value_round_trips_through_indexed_db() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var req = indexedDB.open('bigbin', 1);
req.onupgradeneeded = function () { req.result.createObjectStore('s'); };
req.onsuccess = function () {
  var db = req.result;
  var big = new Uint8Array(10 * 1024 * 1024);
  big[0] = 7; big[big.length - 1] = 9;
  var w = db.transaction('s', 'readwrite');
  w.objectStore('s').put(big, 'k');
  w.oncomplete = function () {
    var r = db.transaction('s', 'readonly').objectStore('s').get('k');
    r.onsuccess = function () {
      var v = r.result;
      console.log('big ' + v.byteLength + ' ' + v[0] + ' ' + v[v.byteLength - 1]);
    };
  };
};"##,
            "idb-big.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "big 10485760 7 9");
}

#[test]
fn base64_and_latin1_convert_natively_and_round_trip_ten_megabytes() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"console.log('b64 ' + btoa('\u0001\u0002\u0003') + ' ' + atob('AQID').charCodeAt(2));
var text = String.fromCharCode(200).repeat(10 * 1024 * 1024);
var enc = btoa(text);
var back = atob(enc);
console.log('big ' + enc.length + ' ' + back.length + ' ' + back.charCodeAt(12345));"##,
            "b64.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "b64 AQID 3");
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "big 13981016 10485760 200");
}

#[test]
fn a_ten_megabyte_blob_reads_as_data_url_and_binary_string() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var blob = new Blob([new Uint8Array(10 * 1024 * 1024).fill(65)], { type: 'text/plain' });
var fr = new FileReader();
fr.onload = function () {
  var url = fr.result;
  var fr2 = new FileReader();
  fr2.onload = function () { console.log('blob ' + url.slice(0, 22) + ' ' + url.length + ' ' + fr2.result.length + ' ' + fr2.result.charCodeAt(5)); };
  fr2.readAsBinaryString(blob);
};
fr.readAsDataURL(blob);"##,
            "blob-big.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    assert_eq!(next_log_while_pumping(&mut engine, &rx), "blob data:text/plain;base64 13981039 10485760 65");
}

#[test]
fn compare_document_position_covers_every_node_kind() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var host = document.getElementById('root');
var a = document.createElement('p'), b = document.createElement('span'), t = document.createTextNode('x'), c = document.createComment('c');
host.appendChild(a); a.appendChild(b); host.appendChild(t); host.appendChild(c);
var lone = document.createElement('div');
console.log('pos doc-root ' + document.compareDocumentPosition(host));
console.log('pos a-b ' + a.compareDocumentPosition(b) + ' b-a ' + b.compareDocumentPosition(a));
console.log('pos a-t ' + a.compareDocumentPosition(t) + ' t-c ' + t.compareDocumentPosition(c));
console.log('pos lone ' + (lone.compareDocumentPosition(a) & 1) + ' ' + (a.compareDocumentPosition(lone) & 1));
console.log('pos text-self ' + t.compareDocumentPosition(t));
console.log('contains ' + host.contains(b) + ' ' + b.contains(host) + ' ' + host.contains(host));
console.log('root ' + (b.getRootNode() === document) + ' ' + (lone.getRootNode() === lone));
console.log('equal ' + a.isEqualNode(a.cloneNode(true)) + ' ' + a.isEqualNode(b) + ' ' + t.isEqualNode(document.createTextNode('x')));
console.log('same ' + a.isSameNode(a) + ' ' + a.isSameNode(b));"##,
            "tree.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let mut seen = Vec::new();
    for _ in 0..9 {
        seen.push(next_log_while_pumping(&mut engine, &rx));
    }
    assert!(seen.contains(&"pos doc-root 20".to_string()), "{seen:?}");
    assert!(seen.contains(&"pos a-b 20 b-a 10".to_string()), "{seen:?}");
    assert!(seen.contains(&"pos a-t 4 t-c 4".to_string()), "{seen:?}");
    assert!(seen.contains(&"pos lone 1 1".to_string()), "{seen:?}");
    assert!(seen.contains(&"pos text-self 0".to_string()), "{seen:?}");
    assert!(seen.contains(&"contains true false true".to_string()), "{seen:?}");
    assert!(seen.contains(&"root true true".to_string()), "{seen:?}");
    assert!(seen.contains(&"equal true false true".to_string()), "{seen:?}");
    assert!(seen.contains(&"same true false".to_string()), "{seen:?}");
}

#[test]
fn promises_returned_from_then_callbacks_are_adopted() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"Promise.resolve().then(function () {
  return new Promise(function (res) { setTimeout(function () { res(5); }, 0); });
}).then(function (v) { console.log('timer-adopt ' + v); });
Promise.resolve().then(function () {
  return fetch('data:application/octet-stream,abc').then(function (r) { return r.arrayBuffer(); });
}).then(function (b) { console.log('fetch-adopt ' + b.byteLength); });
Promise.resolve().then(function () {
  return Promise.resolve().then(function () { return 7; });
}).then(function (v) { console.log('nested-adopt ' + v); });
(async function () { var v = await new Promise(function (res) { setTimeout(function () { res(9); }, 0); }); console.log('await-timer ' + v); })();"##,
            "adopt.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let mut seen = Vec::new();
    for _ in 0..4 {
        seen.push(next_log_while_pumping(&mut engine, &rx));
    }
    assert!(seen.contains(&"timer-adopt 5".to_string()), "{seen:?}");
    assert!(seen.contains(&"fetch-adopt 3".to_string()), "{seen:?}");
    assert!(seen.contains(&"nested-adopt 7".to_string()), "{seen:?}");
    assert!(seen.contains(&"await-timer 9".to_string()), "{seen:?}");
}

#[test]
fn await_then_return_inside_a_try_in_a_loop_completes() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"(async function () {
  var n = 0;
  for (;;) try { await Promise.resolve().then(function () { return new Promise(function (r) { setTimeout(function () { r(3); }, 0); }); }); return 'loop-done ' + n; } catch (e) { n++; }
})().then(function (v) { console.log(v); }, function (e) { console.log('failed ' + e); });
(async function () { var x = await Promise.resolve().then(function () { return 4; }); console.log('plain-await ' + x); })();"##,
            "loop.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.push(next_log_while_pumping(&mut engine, &rx));
    }
    assert!(seen.contains(&"loop-done 0".to_string()), "{seen:?}");
    assert!(seen.contains(&"plain-await 4".to_string()), "{seen:?}");
}

#[test]
fn awaited_immediately_invoked_async_function_expression_runs() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"(async function () {
  var ran = 0;
  await async function () { ran = 1; await Promise.resolve(); ran = 2; return 'x'; }();
  console.log('after-iife ' + ran);
})();
(async function () {
  var v = await (async function () { return 'y'; })();
  console.log('await-iife ' + v);
})();"##,
            "iife.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.push(next_log_while_pumping(&mut engine, &rx));
    }
    assert!(seen.contains(&"after-iife 2".to_string()), "{seen:?}");
    assert!(seen.contains(&"await-iife y".to_string()), "{seen:?}");
}

#[test]
fn a_lazily_initialised_promise_getter_runs_its_async_body() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"var Bf = function () {
  let e = window._bfPromise ?? null;
  if (null != e) return e;
  { var t; let e = (async () => {
      var e;
      await async function () {
        let a = 3, s = a;
        for (;;) try { await Promise.resolve().then(function () { return 1; }); console.log('bf import ok'); return; } catch (x) { if (--s === 0) throw x; }
      }(), e = await Promise.resolve(5);
      window._bfValue = e;
      console.log('bf done ' + e);
    })();
    return t = e, window._bfPromise = t, e;
  }
};
Bf().then(function () { console.log('bf resolved'); }, function (x) { console.log('bf rejected ' + x); });"##,
            "bf.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let mut seen = Vec::new();
    for _ in 0..3 {
        seen.push(next_log_while_pumping(&mut engine, &rx));
    }
    assert!(seen.contains(&"bf done 5".to_string()), "{seen:?}");
}

#[test]
fn inserted_scripts_run_as_classic_scripts_with_globals_and_current_script() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"setTimeout(function () {
  var s = document.createElement('script');
  s.id = 'dyn-one';
  s.src = 'data:application/javascript,var insertedGlobal = 7; console.log("cur " + (document.currentScript && document.currentScript.id));';
  s.onload = function () { console.log('onload ' + (typeof insertedGlobal !== 'undefined' ? insertedGlobal : 'missing') + ' ' + (window.insertedGlobal === 7)); };
  document.body.appendChild(s);
  var inline = document.createElement('script');
  inline.textContent = 'console.log("inline ran")';
  document.body.appendChild(inline);
}, 30);"##,
            "inserted.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut seen = Vec::new();
    while std::time::Instant::now() < end && !seen.iter().any(|m: &String| m.starts_with("onload")) {
        engine.pump_due();
        for (_, m) in rx.try_iter() {
            seen.push(m);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(seen.contains(&"cur dyn-one".to_string()), "{seen:?}");
    assert!(seen.contains(&"inline ran".to_string()), "{seen:?}");
    assert!(seen.contains(&"onload 7 true".to_string()), "{seen:?}");
}

#[test]
fn ordered_inserted_scripts_run_in_insertion_order() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"setTimeout(function () {
  var a = document.createElement('script');
  a.src = 'data:application/javascript,console.log("first")';
  a.async = false;
  var b = document.createElement('script');
  b.src = 'data:application/javascript,console.log("second")';
  b.async = false;
  document.body.appendChild(a);
  document.body.appendChild(b);
}, 30);"##,
            "ordered.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut seen = Vec::new();
    while std::time::Instant::now() < end && seen.len() < 2 {
        engine.pump_due();
        for (_, m) in rx.try_iter() {
            seen.push(m);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(seen, vec!["first".to_string(), "second".to_string()]);
}

#[test]
fn a_script_appended_after_load_runs_and_fires_load() {
    let (mut engine, _root, rx) = secure_fixture();
    engine
        .run_script(
            r##"setTimeout(function () {
  console.log('state ' + document.readyState);
  var s = document.createElement('script');
  s.src = 'data:application/javascript,console.log("dyn ran")';
  s.onload = function () { console.log('dyn load'); };
  document.body.appendChild(s);
}, 30);"##,
            "dyn.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut seen = Vec::new();
    while std::time::Instant::now() < end && !seen.iter().any(|m: &String| m == "dyn load") {
        engine.pump_due();
        for (_, m) in rx.try_iter() {
            seen.push(m);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(seen.contains(&"state complete".to_string()), "{seen:?}");
    assert!(seen.contains(&"dyn ran".to_string()), "{seen:?}");
    assert!(seen.contains(&"dyn load".to_string()), "{seen:?}");
}

/// Pages with a memory limit share the process: one test's heavy page would be
/// stopped in place of another's, so these tests take turns.
fn memory_tests_alone() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(|held| held.into_inner())
}

#[test]
fn a_page_that_allocates_forever_is_stopped_and_the_browser_lives() {
    let _alone = memory_tests_alone();
    let (mut engine, _root, rx) = page("<html><body></body></html>");
    let base = super::memory::private_bytes().expect("the process reports its memory");
    engine.set_memory_limit(base + (192 << 20));
    let started = std::time::Instant::now();
    let stopped = engine.run_script("var keep = []; while (true) { keep.push({ a: 1, b: [2, 3] }); }", "forever.js");
    let message = stopped.expect_err("an endless allocation must be stopped");
    assert!(message.contains("cancel") || message.contains("memory"), "{message}");
    assert!(engine.take_memory_stop(), "the embedder is told once");
    assert!(!engine.take_memory_stop());
    let refused = engine.run_script("console.log('still running')", "after.js");
    assert!(refused.expect_err("a stopped page stays stopped").contains("memory limit"));
    engine.set_memory_limit(0);
    assert!(engine.run_script("console.log('still stopped')", "after-limit.js").is_err());
    assert!(started.elapsed() < std::time::Duration::from_secs(120));
    assert!(!logs(&rx).iter().any(|line| line.contains("still stopped")));
}

#[test]
fn only_the_heaviest_page_is_stopped_and_the_other_keeps_running() {
    let _alone = memory_tests_alone();
    let (mut heavy, _root, _heavy_rx) = page("<html><body></body></html>");
    let (mut light, _root2, light_rx) = page("<html><body></body></html>");
    let base = super::memory::private_bytes().expect("the process reports its memory");
    heavy.set_memory_limit(base + (192 << 20));
    light.set_memory_limit(base + (192 << 20));
    light.run_script("console.log('light before')", "light-before.js").unwrap();
    let stopped = heavy.run_script("var keep = []; while (true) { keep.push({ a: 1, b: [2, 3] }); }", "heavy.js");
    assert!(stopped.is_err(), "the heavy page's endless allocation must be stopped");
    assert!(heavy.take_memory_stop());
    light.run_script("console.log('light after')", "light-after.js").expect("the light page keeps running");
    assert!(heavy.run_script("console.log('heavy again')", "heavy-after.js").is_err());
    let lines = logs(&light_rx);
    assert!(lines.iter().any(|line| line.contains("light before")), "{lines:?}");
    assert!(lines.iter().any(|line| line.contains("light after")), "{lines:?}");
}

#[test]
fn inline_styles_take_every_property_and_keep_priorities() {
    let (mut engine, _root, rx) = page("<html><body><div id='a' style=\"background:url(data:image/png;base64,AA==);color:red\"></div></body></html>");
    engine
        .run_script(
            "var s = document.getElementById('a').style; console.log(s.length + ' ' + s.color + ' ' + s.background);
             s.cssText = ''; s.gridTemplateColumns = '1fr 2fr'; s.webkitTransform = 'none'; s['border-top-width'] = '2px'; s.opacity = '.5';
             s.setProperty('width', '3px', 'important'); s.webkitLineClamp = '2';
             console.log(s.cssText); console.log(s.item(1) + ' ' + s.transform + ' ' + s.width + ' ' + s.getPropertyPriority('width') + ' [' + s.getPropertyPriority('opacity') + '] ' + s.borderTopWidth);
             console.log(('ontouchstart' in window) + ' ' + typeof document.createElementNS('http://www.w3.org/2000/svg', 'svg').createSVGRect);",
            "style.js",
        )
        .unwrap();
    assert_eq!(logs(&rx), [
        "2 red url(data:image/png;base64,AA==)",
        "grid-template-columns: 1fr 2fr; transform: none; border-top-width: 2px; opacity: 0.5; width: 3px !important; -webkit-line-clamp: 2;",
        "transform none 3px important [] 2px",
        "false function",
    ]);
}

#[test]
fn far_over_the_limit_a_page_is_stopped_even_when_that_is_not_enough() {
    let _alone = memory_tests_alone();
    let (mut engine, _root, rx) = page("<html><body></body></html>");
    // The tests beside this one free memory too, so the limit is one no process is near.
    engine.set_memory_limit(1 << 20);
    assert!(engine.run_script("console.log('ran')", "critical.js").is_err());
    assert!(engine.take_memory_stop());
    assert!(!logs(&rx).iter().any(|line| line.contains("ran")));
}

#[test]
fn a_page_that_grows_the_dom_forever_is_stopped() {
    let _alone = memory_tests_alone();
    let (mut engine, _root, rx) = page("<html><body></body></html>");
    let base = super::memory::private_bytes().expect("the process reports its memory");
    engine.set_memory_limit(base + (48 << 20));
    let stopped = engine.run_script(
        "while (true) { var p = document.createElement('p'); p.textContent = 'x'; document.body.appendChild(p); }",
        "dom-forever.js",
    );
    assert!(stopped.is_err(), "endless DOM growth must be stopped");
    assert!(engine.run_script("console.log('dom stopped')", "dom-after.js").is_err());
    assert!(!logs(&rx).iter().any(|line| line.contains("dom stopped")));
}

#[test]
fn null_text_content_and_inner_html_are_empty() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script("var p = document.getElementById('target'); p.textContent = null; var a = p.childNodes.length; p.innerHTML = '<i>q</i>'; p.innerHTML = null; var b = p.childNodes.length; var t = document.createTextNode('x'); t.textContent = null; console.log(a, b, t.data === '', p.innerHTML === '');", "null-text.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "0 0 true true");
}

#[test]
fn textarea_value_keeps_its_text_node() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script("var t = document.createElement('textarea'); t.appendChild(document.createTextNode('{{v}}')); var kept = t.firstChild; t.value = 'x'; var same = t.firstChild === kept; var e = document.createElement('textarea'); e.value = 'y'; console.log(same, t.textContent, t.value, t.childNodes.length, e.textContent);", "ta-value.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "true x x 1 y");
}

#[test]
fn mutation_observers_deliver_in_creation_order_and_respect_disconnect() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script(r#"
        var log = [];
        var root = document.getElementById('target');
        var a = new MutationObserver(function (r) { log.push('a' + r.length); });
        a.observe(root, { childList: true, subtree: true });
        var b = new MutationObserver(function (r) { log.push('b' + r.length); });
        b.observe(document.body, { childList: true });
        var c = new MutationObserver(function (r) { log.push('c' + r.length); });
        c.observe(document.body, { childList: true, subtree: true });
        var d = new MutationObserver(function () { log.push('d'); });
        d.observe(root, { childList: true });
        d.disconnect();
        root.appendChild(document.createElement('i'));
        var e = new MutationObserver(function () { log.push('e'); });
        e.observe(root, { childList: true });
        root.appendChild(document.createElement('u'));
        var taken = e.takeRecords().length;
        Promise.resolve().then(function () { console.log(log.join(','), taken); });
    "#, "mo-order.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "a2,c2 1");
}

#[test]
fn attributes_are_iterable() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script("var p = document.getElementById('target'); p.setAttribute('data-x', '1'); var names = []; for (var a of p.attributes) names.push(a.name); console.log(names.join(','), Array.from(p.attributes).length);", "attr-iter.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "id,data-x 2");
}

#[test]
fn attribute_nodes_are_removed_and_set() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script("var p = document.getElementById('target'); p.setAttribute('data-x', '1'); var kept = p.attributes[1]; var list = p.attributes; while (list.length) p.removeAttributeNode(list[0]), list = p.attributes; var a = document.createAttribute('title'); a.value = 'hi'; p.setAttributeNode(a); a.value = 'yo'; console.log(kept.value, kept.ownerElement, p.getAttributeNames().join(), p.getAttribute('title'), a.ownerElement === p, a instanceof Attr);", "attr-node.js").unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "1 null title yo true true");
}

#[test]
fn custom_elements_leave_and_join_in_step_with_the_tree() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script(r#"
        var log = [];
        class A extends HTMLElement {
            constructor() { super(); log.push('new'); }
            connectedCallback() { log.push('in'); this.append(document.createElement('i')); }
            disconnectedCallback() { log.push('out' + this.isConnected); this.innerText = ''; }
        }
        customElements.define('a-a', A);
        function show(name, element) { console.log(name, log.join(), element ? element.childNodes.length : ''); log = []; }
        var home = document.getElementById('target');
        home.textContent = '';
        var a = document.createElement('a-a');
        document.createElement('p').appendChild(a); show('apart', a);
        home.appendChild(a); show('added', a);
        document.body.appendChild(a); show('moved', a);
        var f = document.createDocumentFragment(); f.appendChild(a); show('fragment', a);
        home.appendChild(f); show('from fragment', a);
        home.innerHTML = '<a-a></a-a>'; show('markup', a);
        home.firstChild.remove(); show('removed');
        var t = document.createElement('template'); t.innerHTML = '<b><a-a></a-a></b>';
        t.content.cloneNode(true); show('inert copy');
        var copy = document.importNode(t.content, true); show('imported');
        home.appendChild(copy); show('import added', home.firstChild.firstChild);
        var n = new A(); console.log(n.tagName, n instanceof A); show('made');
        home.replaceChildren(n); show('replaced', n);
    "#, "custom.js").unwrap();
    let logs: Vec<String> = rx.try_iter().map(|(_, text)| text).collect();
    assert_eq!(logs, [
        "apart new 0", "added in 1", "moved outtrue,in 1", "fragment outfalse 0", "from fragment in 1",
        "markup outfalse,new,in 0", "removed outfalse ", "inert copy  ", "imported new ", "import added in 1",
        "A-A true", "made new ", "replaced outfalse,in 1",
    ]);
}

#[test]
fn the_interfaces_are_functions_after_their_parents() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script(r#"
        var up = Object.getPrototypeOf, tag = document.createElement('div');
        console.log(typeof NodeList, typeof Node, typeof HTMLDivElement, NodeList.name, Node.ELEMENT_NODE, HTMLDivElement.prototype.constructor === HTMLDivElement);
        console.log(up(HTMLDivElement) === HTMLElement, up(HTMLElement) === Element, up(Element) === Node, up(Node) === EventTarget, up(HTMLVideoElement) === HTMLMediaElement);
        console.log(tag instanceof HTMLDivElement, tag instanceof Node, tag instanceof EventTarget, tag instanceof NodeList, tag.childNodes instanceof NodeList);
        try { new NodeList(); } catch (e) { console.log(e.message); }
    "#, "interfaces.js").unwrap();
    assert_eq!(rx.try_iter().map(|line| line.1).collect::<Vec<_>>(), [
        "function function function NodeList 1 true",
        "true true true true true",
        "true true true false true",
        "Illegal constructor",
    ]);
}

#[test]
fn node_lists_are_no_arrays() {
    let (mut engine, _root, rx) = fixture();
    engine.run_script(r#"
        var p = document.getElementById('target');
        p.innerHTML = '<i id=a></i><b name=n></b><textarea>first</textarea>';
        var all = p.querySelectorAll('*'), kids = p.children, area = p.lastChild, seen = [];
        all.forEach(function (node, index) { seen.push(node.nodeName + index); });
        console.log(Array.isArray(all), all instanceof Array, all instanceof NodeList, kids instanceof HTMLCollection, p.childNodes instanceof NodeList, String(all), String(kids));
        console.log(seen.join(), [...all].length, Array.from(kids).length, all.item(1) === kids.namedItem('n'), kids.item(9), typeof all.map, [].concat(all).length, [].slice.call(all, 1).length, Array.isArray([].map.call(all, String)));
        area.value = 'typed';
        console.log(area.defaultValue, area.value);
        var rect = new DOMRect(5, 6, -2, 3);
        rect.x = 4;
        console.log(rect.left, rect.right, rect.bottom, rect instanceof DOMRectReadOnly, JSON.stringify(DOMRect.fromRect({ width: 1 })));
    "#, "lists.js").unwrap();
    assert_eq!(rx.try_iter().map(|line| line.1).collect::<Vec<_>>(), [
        "false false true true true [object NodeList] [object HTMLCollection]",
        "I0,B1,TEXTAREA2 3 3 true null undefined 1 2 true",
        "first typed",
        r#"2 4 9 true {"x":0,"y":0,"width":1,"height":0,"top":0,"right":1,"bottom":0,"left":0}"#,
    ]);
}

/// Enough garbage that a collection follows.
const LITTER: &str = "(function () { for (var i = 0; i < 80; i++) { var junk = { text: 'x'.repeat(1 << 20) + i }; } })();";

#[test]
fn what_a_page_can_reach_survives_a_collection() {
    let (mut engine, _root, rx) = page("<html><body><div id='a'><b id='b'>text</b></div></body></html>");
    engine
        .run_script(
            "var clicks = 0; document.getElementById('b').addEventListener('click', function () { clicks++; });
             document.getElementById('a').mark = { v: 1 };
             var inner; (function () { var tree = document.createElement('section'); tree.mark = 'kept'; tree.innerHTML = '<i><u>deep</u></i>'; inner = tree.querySelector('u'); })();
             var list = document.getElementById('a').classList; list.add('x');
             var timer = 0; setTimeout(function () { timer = document.getElementById('a').mark.v; }, 0);
             var watcher = 0; new MutationObserver(function () { watcher++; }).observe(document.body, { childList: true });",
            "keep.js",
        )
        .unwrap();
    for _ in 0..3 {
        engine.run_script(LITTER, "litter.js").unwrap();
    }
    engine.run_script("var fresh = document.createElement('p'); fresh.innerHTML = '<s></s><s></s>'; document.body.appendChild(fresh);", "fresh.js").unwrap();
    engine.run_tasks();
    engine
        .run_script(
            "document.getElementById('b').dispatchEvent(new Event('click'));
             console.log(clicks, document.getElementById('a').mark.v, inner.parentNode.parentNode.mark, inner.textContent, document.body.childNodes.length, list.contains('x'), timer, watcher);",
            "check.js",
        )
        .unwrap();
    assert_eq!(logs(&rx), ["1 1 kept deep 2 true 1 1"]);
}

#[test]
fn a_page_that_drops_what_it_makes_stays_small() {
    let _alone = memory_tests_alone();
    let (mut engine, _root, rx) = page("<html><body><div id='a'></div></body></html>");
    let base = super::memory::private_bytes().expect("the process reports its memory");
    engine.set_memory_limit(base + (512 << 20));
    for _ in 0..80 {
        engine
            .run_script(
                "var a = document.getElementById('a'); a.innerHTML = '<p><b>x</b></p>'.repeat(100);
                 for (var p = a.firstChild; p; p = p.nextSibling) { p.onclick = function () { return p; }; p.data = { text: 'y'.repeat(1 << 17) + p }; }",
                "churn.js",
            )
            .expect("a page that keeps nothing is never stopped");
    }
    engine.run_script("console.log(document.querySelectorAll('p').length)", "count.js").unwrap();
    assert_eq!(logs(&rx), ["100"]);
}

#[test]
fn the_performance_api_records_marks_measures_and_the_navigation() {
    let (mut engine, _root, rx) = page("<html><body></body></html>");
    engine.run_script(r#"
        performance.clearResourceTimings();
        performance.setResourceTimingBufferSize(500);
        performance.addEventListener('resourcetimingbufferfull', function () {});
        console.log(performance instanceof Performance, performance instanceof EventTarget, String(performance));
        new PerformanceObserver(function (list) {
            console.log('seen', list.getEntries().map(function (e) { return e.entryType + ':' + e.name; }).join());
        }).observe({ entryTypes: ['mark', 'measure', 'paint'] });
        new PerformanceObserver(function (list) {
            console.log('navigation', list.getEntries()[0].loadEventEnd > 0);
        }).observe({ type: 'navigation', buffered: true });
        performance.mark('a', { startTime: 5, detail: { x: 1 } });
        performance.mark('b', { startTime: 25 });
        var m = performance.measure('ab', 'a', 'b');
        console.log(m.startTime, m.duration, m instanceof PerformanceMeasure, performance.getEntriesByName('a')[0].detail.x);
        console.log(performance.measure('len', { start: 'a', duration: 7 }).duration, performance.measure('all', 'navigationStart').startTime);
        try { performance.measure('no', 'missing'); } catch (e) { console.log(e.name); }
        performance.clearMarks('a');
        console.log(performance.getEntriesByType('mark').length, performance.getEntriesByType('navigation')[0].type, performance.getEntriesByType('resource').length);
        console.log(performance.timing.loadEventEnd, JSON.parse(JSON.stringify(performance.timing)).navigationStart === performance.timeOrigin);
    "#, "performance.js").unwrap();
    engine.dom_content_loaded().unwrap();
    engine.run_script("console.log(performance.timing.loadEventEnd > performance.timing.navigationStart)", "after.js").unwrap();
    assert_eq!(logs(&rx), [
        "true true [object Performance]", "5 20 true 1", "7 0", "SyntaxError", "1 navigate 0", "0 true",
        "seen measure:all,mark:a,measure:ab,measure:len,mark:b", "navigation true", "true",
    ]);
}

#[test]
fn parsed_documents_own_their_nodes() {
    let (mut engine, _root, rx) = page("<html><head><title>page</title></head><body><p id='live'></p></body></html>");
    engine.run_script(r#"
        class Frame extends HTMLElement {}
        customElements.define('x-frame', Frame);
        var made = new DOMParser().parseFromString("\n<!DOCTYPE html>\n<html lang='ko'><head><title> New  one </title></head><body class='b'><x-frame id='f'><i>x</i></x-frame></body></html>", 'text/html');
        var frame = made.querySelector('x-frame#f');
        console.log(made instanceof Document, made.nodeType, made.nodeName, made !== document, made.title, made.documentElement.lang || made.documentElement.getAttribute('lang'), made.body.className);
        console.log(made.documentElement.parentNode === made, made.body.children.length, made.getElementById('f') === frame, made.getElementById('live'), document.getElementById('f'));
        console.log(frame.ownerDocument === made, frame.firstChild.ownerDocument === made, made.ownerDocument, made.defaultView, frame instanceof Frame);
        var taken = document.importNode(frame, true);
        console.log(taken instanceof Frame, taken.ownerDocument === document, taken.firstChild.ownerDocument === document, frame.ownerDocument === made);
        console.log(frame.cloneNode(true) instanceof Frame, frame.cloneNode(true).ownerDocument === made, made.cloneNode(true).body.innerHTML);
        frame.remove();
        console.log(frame.ownerDocument === made, frame.parentNode);
        document.body.appendChild(frame);
        console.log(frame.ownerDocument === document, frame instanceof Frame);
        frame.remove();
        console.log(frame.ownerDocument === document);
        var own = made.createElement('b'), svg = made.createElementNS('http://www.w3.org/2000/svg', 'svg');
        console.log(own.ownerDocument === made, svg.ownerDocument === made, made.adoptNode ? document.adoptNode(own).ownerDocument === document : '');
        var empty = document.implementation.createHTMLDocument('t');
        console.log(empty.title, empty.head.innerHTML, empty.body.childNodes.length, document.title);
        var xml = new DOMParser().parseFromString('<svg viewBox="0 0 1 1"><path d="M0"/></svg>', 'image/svg+xml');
        console.log(xml.documentElement.nodeName.toLowerCase(), xml.body, xml.querySelectorAll('path').length, xml.contentType);
        try { new DOMParser().parseFromString('', 'nope'); } catch (error) { console.log(error.name); }
    "#, "documents.js").unwrap();
    assert_eq!(logs(&rx), [
        "true 9 #document true New one ko b", "true 1 true null null", "true true null null false",
        "true true true true", "false true <x-frame id=\"f\"><i>x</i></x-frame>", "true null", "true true", "true", "true true true",
        "t <title>t</title> 0 page", "svg null 1 image/svg+xml", "TypeError",
    ]);
}

#[test]
fn page_objects_outlive_a_collection_in_the_middle_of_a_script() {
    let (mut engine, _root, rx) = fixture();
    engine
        .run_script(
            r#"
            document.getElementById('target').marker = { kept: 1 };
            var tree = document.createElement('div');
            tree.appendChild(document.createElement('b')).marker = { kept: 2 };
            var text = 0;
            for (var i = 0; i < 200000; i++) { var node = { list: [i, { i: i }] }; text += node.list[1].i; }
            console.log(document.getElementById('target').marker.kept, tree.firstChild.marker.kept, tree.firstChild.tagName, text);
            "#,
            "long.js",
        )
        .unwrap();
    assert_eq!(rx.try_recv().unwrap().1, "1 2 B 19999900000");
}

#[test]
fn the_callbacks_of_a_frame_are_told_one_time_that_goes_on() {
    let (mut engine, _root, rx) = page("<html><body></body></html>");
    engine
        .run_script(
            r#"var times = [], cancelled = true, late;
requestAnimationFrame(function (t) { times.push(t); cancelAnimationFrame(late); requestAnimationFrame(function (t) { times.push(t); }); });
requestAnimationFrame(function () { throw new Error('one that fails'); });
requestAnimationFrame(function (t) { times.push(t); });
late = requestAnimationFrame(function () { cancelled = false; });
cancelAnimationFrame(requestAnimationFrame(function () { cancelled = false; }));"#,
            "frames.js",
        )
        .unwrap();
    engine.dom_content_loaded().unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut seen = Vec::new();
    while std::time::Instant::now() < end && !seen.iter().any(|m: &String| m.starts_with("true")) {
        engine.pump_due();
        engine.run_script("if (times.length === 3) { console.log(cancelled, times[0] > 0 && times[0] === times[1], times[2] > times[1]); times = []; }", "look.js").unwrap();
        seen.extend(rx.try_iter().map(|(_, m)| m));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(seen.last().map(String::as_str), Some("true true true"), "{seen:?}");
}
