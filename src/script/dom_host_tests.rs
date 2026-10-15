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
        "element.setAttribute('id', {})",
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
