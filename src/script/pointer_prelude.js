// Pointer input for the page. The host calls:
//   __celeris_click(node, x, y)         a press and release on the node under the pointer
//   __celeris_pointer_move(node, x, y)  the pointer over the node (0 for none)
//   __celeris_wheel(node, x, y, dx, dy) a wheel turn over the node
// A click dispatches pointerdown, mousedown (which moves focus to the nearest focusable
// element unless prevented), pointerup, mouseup and click, each bubbling from the node with
// its coordinates. Moving the pointer fires the over, out, enter and leave pairs, and the
// element's hover, press and focus are published to the host for :hover, :active and :focus.
// A click that no listener prevents leaves a link's address in `__celeris_click_navigate`;
// the host then runs the default action of form controls. Disabled form controls get no
// pointer events.
(function () {
  var FORM_CONTROLS = ['BUTTON', 'INPUT', 'SELECT', 'TEXTAREA', 'OPTION'];
  var focused = null;
  var hovered = null;
  var pressed = null;
  var keyboardFocus = false;

  function linkOf(element) {
    var node = element;
    while (node && node.nodeType === 1) {
      if (node.tagName === 'A' && node.getAttribute('href') !== null) return node;
      node = node.parentNode;
    }
    return null;
  }

  function isDisabled(element) {
    return FORM_CONTROLS.indexOf(element.tagName) >= 0 && element.hasAttribute('disabled');
  }

  function isFocusable(element) {
    if (element.nodeType !== 1 || isDisabled(element)) return false;
    var tag = element.tagName;
    if (tag === 'INPUT' && (element.getAttribute('type') || '').toLowerCase() === 'hidden') return false;
    if (element.hasAttribute('tabindex')) return true;
    if (tag === 'A') return element.hasAttribute('href');
    if (tag === 'BUTTON' || tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') return true;
    var editable = element.getAttribute('contenteditable');
    return editable === 'true' || editable === '' || editable === 'plaintext-only';
  }

  // The element a press on `element` focuses: itself or its nearest focusable ancestor.
  function focusTargetOf(element) {
    var node = element;
    while (node && node.nodeType === 1) {
      if (isFocusable(node)) return node;
      node = node.parentNode;
    }
    return null;
  }

  // The element and its ancestors, nearest first.
  function chainOf(element) {
    var chain = [];
    var node = element;
    while (node && node.nodeType === 1) {
      chain.push(node);
      node = node.parentNode;
    }
    return chain;
  }

  function idOf(element) {
    return element ? element.__celeris_node() : 0;
  }

  // Tells the host what is hovered, pressed and focused, so the cascade can match them.
  function publish() {
    window.__celeris_focused = idOf(focused);
    publishSelection();
    document.__celerisSetState(idOf(hovered), idOf(pressed), idOf(focused), keyboardFocus);
  }

  function fire(target, type, bubbles) {
    target.dispatchEvent(new Event(type, { bubbles: bubbles, cancelable: false }));
  }

  // Moves focus to `element` (or away from the focused element when null), firing
  // blur and focusout on the old one, then focus and focusin on the new one.
  function setFocus(element) {
    if (element === focused) return;
    var previous = focused;
    focused = element;
    // Leaving a field commits its composition, as the IME does.
    if (composing !== null && composing.target === previous) {
      var ended = composing;
      composing = null;
      ended.target.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, cancelable: false, data: '' }));
    }
    if (previous) {
      fire(previous, 'blur', false);
      fire(previous, 'focusout', true);
    }
    if (element) {
      fire(element, 'focus', false);
      fire(element, 'focusin', true);
    }
    publish();
  }

  // Buttons as the DOM numbers them (0 primary, 1 middle, 2 secondary) and the bit each
  // holds in `buttons`.
  function buttonBit(button) {
    return button === 1 ? 4 : button === 2 ? 2 : 1;
  }

  // The host gives points of the page in window pixels; events carry CSS pixels.
  function inPage(value) { return value / (window.devicePixelRatio || 1); }

  function pointerEvent(type, target, x, y, buttons, detail, bubbles, button) {
    var event = new PointerEvent(type, {
      bubbles: bubbles, cancelable: bubbles,
      clientX: inPage(x) - window.scrollX, clientY: inPage(y) - window.scrollY, pageX: inPage(x), pageY: inPage(y),
      screenX: inPage(x) - window.scrollX, screenY: inPage(y) - window.scrollY,
      button: button || 0, buttons: buttons, detail: detail, view: window,
      pointerId: 1, pointerType: 'mouse', isPrimary: true,
    });
    target.dispatchEvent(event);
    return event;
  }

  function mouseEvent(type, target, x, y, buttons, detail, bubbles, button) {
    var event = new MouseEvent(type, {
      bubbles: bubbles, cancelable: bubbles,
      clientX: inPage(x) - window.scrollX, clientY: inPage(y) - window.scrollY, pageX: inPage(x), pageY: inPage(y),
      screenX: inPage(x) - window.scrollX, screenY: inPage(y) - window.scrollY,
      button: button || 0, buttons: buttons, detail: detail, view: window,
    });
    target.dispatchEvent(event);
    return event;
  }

  // The press: :active applies, pointerdown and mousedown fire, and focus moves unless
  // mousedown is prevented. __celeris_pointer_prevented reports it. The release (below) sends
  // the click when it lands on the press's element or a related one.
  var pressTarget = null;

  window.__celeris_pointer_down = function (node, x, y, button) {
    __celeris_pointer_prevented = false;
    pressTarget = null;
    var target = node ? document.__celeris_wrap(node) : null;
    if (!target || isDisabled(target)) return;
    var b = button | 0;
    pressTarget = target;
    pressed = target;
    keyboardFocus = false;
    publish();
    pointerEvent('pointerdown', target, x, y, buttonBit(b), 1, true, b);
    var pressedMouse = mouseEvent('mousedown', target, x, y, buttonBit(b), 1, true, b);
    __celeris_pointer_prevented = pressedMouse.defaultPrevented;
    if (!pressedMouse.defaultPrevented) setFocus(focusTargetOf(target));
  };

  // The release: :active ends, pointerup and mouseup fire on the element under the pointer, and
  // click fires on the nearest common ancestor of the press and release elements. The results
  // are in __celeris_click_prevented, __celeris_click_navigate (a link's address, when not
  // prevented) and __celeris_click_target (the click's node id, 0 when no click fired).
  window.__celeris_pointer_up = function (node, x, y, button) {
    __celeris_click_prevented = false;
    __celeris_click_navigate = '';
    __celeris_click_target = 0;
    __celeris_click_open = '';
    var start = pressTarget;
    pressTarget = null;
    var target = node ? document.__celeris_wrap(node) : null;
    pressed = null;
    publish();
    if (!target) return;
    var b = button | 0;
    pointerEvent('pointerup', target, x, y, 0, 1, true, b);
    mouseEvent('mouseup', target, x, y, 0, 1, true, b);
    var clickTarget = start ? commonAncestor(start, target) : null;
    if (!clickTarget || isDisabled(clickTarget)) return;
    // Only the primary button clicks; the others send auxclick, which has no default action.
    if (b !== 0) {
      mouseEvent('auxclick', clickTarget, x, y, 0, 1, true, b);
      return;
    }
    var click = mouseEvent('click', clickTarget, x, y, 0, 1, true, 0);
    __celeris_click_prevented = click.defaultPrevented;
    if (click.defaultPrevented) return;
    __celeris_click_target = idOf(clickTarget);
    var link = linkOf(clickTarget);
    if (link) {
      var href = new URL(link.getAttribute('href'), document.baseURI).href;
      if (opensNewTab(link.getAttribute('target'))) __celeris_click_open = href;
      else __celeris_click_navigate = href;
    }
  };

  // Clipboard requests the host reads back after a key: { kind: 'copy' | 'cut' | 'paste', text }.
  window.__celeris_clipboard_kind = '';
  window.__celeris_clipboard_text = '';
  function clipboardEvent(type, target, text) {
    var data = {};
    var transfer = {
      getData: function (format) { var key = String(format).toLowerCase(); return data[key] === undefined ? '' : data[key]; },
      setData: function (format, value) { data[String(format).toLowerCase()] = String(value); },
      clearData: function () { data = {}; },
      get types() { return Object.keys(data); }
    };
    var event = new Event(type, { bubbles: true, cancelable: true });
    event.clipboardData = transfer;
    target.dispatchEvent(event);
    return { prevented: event.defaultPrevented, text: data['text/plain'] };
  }
  // Moves the caret (or the focus of a selection) by a key: arrows, Home and End; with Shift it extends.
  function moveCaretByKey(target, key, extend) {
    if (isFieldElement(target)) {
      var value = valueOf(target);
      var c = caretOf(target);
      var backward = c.direction === 'backward';
      var collapsed = c.start === c.end;
      // The moving end: the focus of a selection (or the caret). Its anchor stays put when extending.
      var base = extend ? (backward ? c.start : c.end) : (key === 'ArrowLeft' ? c.start : c.end);
      var anchor = extend ? (backward ? c.end : c.start) : null;
      var at;
      if (key === 'Home') at = 0;
      else if (key === 'End') at = value.length;
      else if (!extend && !collapsed) at = key === 'ArrowLeft' ? c.start : c.end;
      else at = key === 'ArrowLeft' ? base - 1 : base + 1;
      at = Math.max(0, Math.min(value.length, at));
      if (extend) {
        setCaret(target, Math.min(anchor, at), Math.max(anchor, at), at < anchor ? 'backward' : 'forward');
      } else {
        setCaret(target, at, at, 'none');
      }
      return true;
    }
    var range = window.__celeris_selection_range ? window.__celeris_selection_range() : null;
    if (!range || (!extend && !takesTyping(range.endContainer))) return false;
    var node = range.endContainer;
    var offset = range.endOffset;
    if (node.nodeType === 3) {
      if (key === 'Home') offset = 0;
      else if (key === 'End') offset = node.data.length;
      else if (key === 'ArrowLeft') offset = Math.max(0, offset - 1);
      else if (key === 'ArrowRight') offset = Math.min(node.data.length, offset + 1);
    }
    var next = new Range();
    if (extend) {
      next.setStart(range.startContainer, range.startOffset);
      next.setEnd(node, offset);
    } else {
      next.setStart(node, offset);
      next.setEnd(node, offset);
    }
    window.__celeris_set_selection_range(next);
    return true;
  }
  function selectAllIn(target) {
    if (isFieldElement(target)) { setCaret(target, 0, valueOf(target).length, 'forward'); return; }
    var range = new Range();
    range.selectNodeContents(target);
    window.__celeris_set_selection_range(range);
  }
  // The previous text node before a position inside a host (in document order), or null.
  function previousText(node, host) {
    var current = node;
    while (current && current !== host) {
      var prev = current.previousSibling;
      while (prev) {
        var inner = prev;
        while (inner.lastChild) inner = inner.lastChild;
        if (inner.nodeType === 3) return inner;
        prev = prev.previousSibling;
      }
      current = current.parentNode;
    }
    return null;
  }
  // Handles the editing keys for the focused element; true when it acted.
  function editingKey(target, key, mods, type) {
    var shift = (mods & 8) !== 0;
    var ctrl = (mods & 6) !== 0;
    if (type !== 'keydown') return false;
    if (ctrl && (key === 'a' || key === 'A')) {
      var host = isFieldElement(target) || isTextField(target) ? target : (document.body || target);
      selectAllIn(host);
      publishSelection();
      return true;
    }
    if (ctrl && (key === 'z' || key === 'Z' || key === 'y' || key === 'Y') && isFieldElement(target)) {
      var redoing = key === 'y' || key === 'Y' || shift;
      if (stepFieldHistory(target, redoing)) {
        publishSelection();
        return true;
      }
    }
    if (ctrl && (key === 'c' || key === 'C' || key === 'x' || key === 'X')) {
      var kind = (key === 'c' || key === 'C') ? 'copy' : 'cut';
      var selected = isFieldElement(target) ? valueOf(target).slice(caretOf(target).start, caretOf(target).end) : (window.__celeris_selection_range && window.__celeris_selection_range() ? selectedBlockText(window.__celeris_selection_range()) : '');
      var result = clipboardEvent(kind, target, selected);
      if (!result.prevented) {
        var text = result.text !== undefined ? result.text : selected;
        window.__celeris_clipboard_kind = kind;
        window.__celeris_clipboard_text = text;
        if (kind === 'cut' && selected && isTextField(target)) {
          var cut = caretOf(target);
          if (cut.start !== cut.end) {
            recordFieldEdit(target, 'deleteByCut');
            var value = valueOf(target);
            if (beforeInput(target, 'deleteByCut', null)) {
              setValue(target, value.slice(0, cut.start) + value.slice(cut.end));
              setCaret(target, cut.start, cut.start, 'none');
              fireInput(target, null, 'deleteByCut', false);
            }
          }
        } else if (kind === 'cut' && selected) {
          var sel = window.__celeris_selection_range && window.__celeris_selection_range();
          if (sel && isTextField(sel.startContainer.nodeType === 1 ? sel.startContainer : sel.startContainer.parentNode)) {
            sel.deleteContents();
          }
        }
      }
      publishSelection();
      return true;
    }
    if (ctrl && (key === 'v' || key === 'V')) {
      var pasted = clipboardEvent('paste', target, '');
      if (!pasted.prevented) { window.__celeris_clipboard_kind = 'paste'; window.__celeris_clipboard_text = ''; }
      return true;
    }
    if (key === 'ArrowLeft' || key === 'ArrowRight' || key === 'Home' || key === 'End') {
      if (ctrl) return false;
      var moved = moveCaretByKey(target, key, shift);
      publishSelection();
      return moved;
    }
    if (key === 'Delete' && !ctrl) {
      if (isFieldElement(target) && isTextField(target)) {
        var del = caretOf(target);
        var len = valueOf(target);
        var end = del.start === del.end ? Math.min(len.length, del.end + 1) : del.end;
        if (end === del.start) return true;
        if (!beforeInput(target, 'deleteContentForward', null)) return true;
        setValue(target, len.slice(0, del.start) + len.slice(end));
        setCaret(target, del.start, del.start, 'none');
        fireInput(target, null, 'deleteContentForward', false);
        publishSelection();
        return true;
      }
    }
    return false;
  }

  // Caret placement from the page's text positions (the host calls these with a text node or a
  // field, and a character offset). The anchor is where the press began; a drag extends from it.
  var caretAnchor = null;
  function wordBounds(text, offset) {
    var start = offset, end = offset;
    while (start > 0 && !/\s/.test(text.charAt(start - 1))) start--;
    while (end < text.length && !/\s/.test(text.charAt(end))) end++;
    return { start: start, end: end };
  }
  // The selection as the painter needs it: "startNode,startOffset,endNode,endOffset,collapsed".
  // Node ids follow document order, so a position compares by (node, offset).
  window.__celeris_geometry = function () {
    var range = window.__celeris_selection_range ? window.__celeris_selection_range() : null;
    var field = focusedField();
    if (field) {
      var c = caretOf(field);
      if (c.start === c.end && field.hasAttribute('readonly')) return '';
      var fid = idOf(field);
      return [fid, c.start, fid, c.end, c.start === c.end ? 1 : 0].join(',');
    }
    if (!range || (range.collapsed && !takesTyping(range.startContainer))) return '';
    return [idOf(range.startContainer), range.startOffset, idOf(range.endContainer), range.endOffset, range.collapsed ? 1 : 0].join(',');
  };
  // Whether `node` is in the editable host that has the focus: typed text goes in there.
  function takesTyping(node) {
    return !!focused && isTextField(focused) && focused.contains(node) && inEditable(node);
  }
  function inEditable(node) {
    for (var element = node; element; element = element.parentNode) {
      if (element.nodeType !== 1) continue;
      var editable = element.getAttribute('contenteditable');
      if (editable !== null && editable !== 'inherit') return editable !== 'false';
    }
    return false;
  }
  // The focused field, when it holds text (not a checkbox or a button).
  function focusedField() {
    if (!focused || !isFieldElement(focused)) return null;
    return isTextField(focused) || focused.hasAttribute('readonly') ? focused : null;
  }
  // Publishes the selection for the host: the caret (node id and offset) when collapsed where text
  // can be typed, and the selected text.
  function publishSelection() {
    var range = window.__celeris_selection_range ? window.__celeris_selection_range() : null;
    var field = focusedField();
    if (field) {
      var c = caretOf(field);
      window.__celeris_caret_node = idOf(field);
      window.__celeris_caret_offset = c.start;
      window.__celeris_selected_text = field.value ? String(field.value).slice(c.start, c.end) : '';
      return;
    }
    if (!range) {
      window.__celeris_caret_node = 0;
      window.__celeris_caret_offset = 0;
      window.__celeris_selected_text = '';
      return;
    }
    window.__celeris_caret_node = range.collapsed && takesTyping(range.startContainer) ? idOf(range.startContainer) : 0;
    window.__celeris_caret_offset = range.startOffset;
    window.__celeris_selected_text = selectedBlockText(range);
  }
  // The selection as copied: block boundaries and <br> become line breaks, as in a browser's copy.
  function selectedBlockText(range) {
    var blocks = {address: 1, article: 1, aside: 1, blockquote: 1, dd: 1, div: 1, dl: 1, dt: 1, fieldset: 1, figcaption: 1,
      figure: 1, footer: 1, form: 1, h1: 1, h2: 1, h3: 1, h4: 1, h5: 1, h6: 1, header: 1, hr: 1, li: 1, main: 1, nav: 1,
      ol: 1, p: 1, pre: 1, section: 1, table: 1, tr: 1, ul: 1};
    var out = '';
    var newline = function () {
      if (out.length && out.charAt(out.length - 1) !== '\n') out += '\n';
    };
    var walk = function (node) {
      var kids = node.childNodes;
      for (var i = 0; i < kids.length; i++) {
        var child = kids[i];
        if (!range.intersectsNode(child)) continue;
        if (child.nodeType === 3) {
          var from = child === range.startContainer ? range.startOffset : 0;
          var to = child === range.endContainer ? range.endOffset : child.data.length;
          out += child.data.slice(from, to);
        } else if (child.nodeType === 1) {
          var tag = String(child.tagName || '').toLowerCase();
          if (tag === 'br') {
            out += '\n';
            continue;
          }
          var block = blocks[tag] === 1;
          if (block) newline();
          walk(child);
          if (block) newline();
        }
      }
    };
    var root = range.commonAncestorContainer;
    if (root.nodeType === 3) return root.data.slice(range.startOffset, range.endOffset);
    walk(root);
    return out.replace(/\n+$/, '');
  }
  // `node` is the text nearest the press, 0 when there is none.
  window.__celeris_place_caret = function (node, offset, clicks) {
    var target = node ? document.__celeris_wrap(node) : null;
    // A press in a field stays there, also when the nearest text is outside it.
    var field = focusedField();
    if (field && field === pressTarget && target !== field) {
      target = field;
      offset = valueOf(field).length;
    }
    if (!target) {
      // A press away from any text ends the selection.
      caretAnchor = null;
      var old = window.__celeris_selection_range ? window.__celeris_selection_range() : null;
      if (old && !old.collapsed && !inEditable(old.startContainer)) window.__celeris_set_selection_range(null);
      publishSelection();
      return;
    }
    caretAnchor = { node: target, offset: offset };
    if (isFieldElement(target)) {
      var value = valueOf(target);
      // Two clicks select a word; three select the whole field.
      var bounds = clicks >= 3 ? { start: 0, end: value.length } : clicks >= 2 ? wordBounds(value, offset) : { start: offset, end: offset };
      setCaret(target, bounds.start, bounds.end, 'none');
    } else if (target.nodeType === 3) {
      var bounds2 = clicks >= 3 ? { start: 0, end: target.data.length } : clicks >= 2 ? wordBounds(target.data, offset) : { start: offset, end: offset };
      var range = new Range();
      range.setStart(target, bounds2.start);
      range.setEnd(target, bounds2.end);
      window.__celeris_set_selection_range(range);
    } else {
      window.__celeris_caret(target, offset);
    }
    publishSelection();
  };
  window.__celeris_extend_selection = function (node, offset) {
    var target = node ? document.__celeris_wrap(node) : null;
    if (!target || !caretAnchor) return;
    if (isFieldElement(caretAnchor.node) && caretAnchor.node === target) {
      var fieldCaret = caretAnchor.offset;
      setCaret(target, Math.min(fieldCaret, offset), Math.max(fieldCaret, offset), offset < fieldCaret ? 'backward' : 'forward');
    } else if (!isFieldElement(caretAnchor.node) && !isFieldElement(target)) {
      var range = new Range();
      var a = { node: caretAnchor.node, offset: caretAnchor.offset };
      var f = { node: target, offset: offset };
      var first = a, second = f;
      var order = (function () {
        var r = new Range();
        r.setStart(a.node, a.offset);
        r.setEnd(a.node, a.offset);
        return r;
      })();
      if (order.comparePoint(f.node, f.offset) < 0) { first = f; second = a; }
      range.setStart(first.node, first.offset);
      range.setEnd(second.node, second.offset);
      window.__celeris_set_selection_range(range);
    }
    publishSelection();
  };

  // A press and release on one element: the convenience for a plain click.
  window.__celeris_click = function (node, x, y) {
    window.__celeris_pointer_down(node, x, y, 0);
    window.__celeris_pointer_up(node, x, y, 0);
  };

  // The context menu request: a cancelable contextmenu MouseEvent (button 2) at the target.
  // __celeris_context_prevented reports whether the page cancelled it, and
  // __celeris_context_link is the absolute address of the nearest link ('' when none).
  window.__celeris_context_menu = function (node, x, y) {
    __celeris_context_prevented = false;
    __celeris_context_link = '';
    var target = node ? document.__celeris_wrap(node) : null;
    if (!target) return;
    var event = mouseEvent('contextmenu', target, x, y, 2, 1, true, 2);
    __celeris_context_prevented = event.defaultPrevented;
    var link = linkOf(target);
    if (link) __celeris_context_link = new URL(link.getAttribute('href'), document.baseURI).href;
  };

  // The nearest element that is `a` or contains it and also contains `b`, or null.
  function commonAncestor(a, b) {
    var chain = chainOf(a);
    for (var node = b; node; node = node.parentNode) {
      if (chain.indexOf(node) >= 0) return node;
    }
    return null;
  }

  window.__celeris_pointer_move = function (node, x, y) {
    var target = node ? document.__celeris_wrap(node) : null;
    if (target !== hovered) {
      var previous = hovered;
      var before = chainOf(previous);
      var after = chainOf(target);
      if (previous) {
        pointerEvent('pointerout', previous, x, y, 0, 0, true);
        mouseEvent('mouseout', previous, x, y, 0, 0, true);
      }
      before.forEach(function (element) {
        if (after.indexOf(element) < 0) {
          pointerEvent('pointerleave', element, x, y, 0, 0, false);
          mouseEvent('mouseleave', element, x, y, 0, 0, false);
        }
      });
      hovered = target;
      if (target) {
        pointerEvent('pointerover', target, x, y, 0, 0, true);
        mouseEvent('mouseover', target, x, y, 0, 0, true);
        after.slice().reverse().forEach(function (element) {
          if (before.indexOf(element) < 0) {
            pointerEvent('pointerenter', element, x, y, 0, 0, false);
            mouseEvent('mouseenter', element, x, y, 0, 0, false);
          }
        });
      }
      publish();
    }
    if (target) {
      pointerEvent('pointermove', target, x, y, 0, 0, true);
      mouseEvent('mousemove', target, x, y, 0, 0, true);
    }
  };

  window.__celeris_wheel = function (node, x, y, dx, dy) {
    __celeris_wheel_prevented = false;
    var target = node ? document.__celeris_wrap(node) : null;
    if (!target) return;
    var wheel = new WheelEvent('wheel', {
      bubbles: true, cancelable: true, clientX: inPage(x) - window.scrollX, clientY: inPage(y) - window.scrollY,
      deltaX: dx, deltaY: dy, deltaMode: 0, view: window,
    });
    target.dispatchEvent(wheel);
    __celeris_wheel_prevented = wheel.defaultPrevented;
  };

  // Element focus, which the page can call too.
  var elementProto = window.Element.prototype;
  elementProto.focus = function () {
    setFocus(isFocusable(this) ? this : null);
  };
  // Form submission from script. requestSubmit() fires submit and, unless a listener prevents
  // it, asks the host to navigate; submit() asks without the event. The host reads the request
  // in __celeris_form_request (the form's node id) and clears it.
  window.__celeris_form_request = 0;
  // Motion events the host schedules (animationstart/end, transitionend): fired after `delay` ms.
  window.__celeris_schedule_event = function (node, type, name, elapsed, pseudo) {
    setTimeout(function () {
      var target = document.__celeris_wrap(node);
      if (!target) return;
      var event = type.indexOf('animation') === 0
        ? new AnimationEvent(type, { bubbles: true, animationName: name, elapsedTime: elapsed, pseudoElement: pseudo })
        : new TransitionEvent(type, { bubbles: true, propertyName: name, elapsedTime: elapsed, pseudoElement: pseudo });
      target.dispatchEvent(event);
    }, 0);
  };
  // The host focuses a control (the first invalid one, on a native submit).
  window.__celeris_focus_node = function (node) {
    var element = document.__celeris_wrap(node);
    if (element && element.focus) element.focus();
  };
  elementProto.requestSubmit = function () {
    if (this.tagName !== 'FORM') throw new TypeError('requestSubmit is only defined on form elements');
    if (!this.hasAttribute('novalidate') && !this.checkValidity()) return;
    var event = new Event('submit', { bubbles: true, cancelable: true });
    this.dispatchEvent(event);
    if (!event.defaultPrevented) window.__celeris_form_request = idOf(this);
  };
  // form.elements: the form's listed controls, with namedItem() by name or id.
  Object.defineProperty(elementProto, 'elements', {
    configurable: true,
    get: function () {
      if (this.tagName !== 'FORM') return undefined;
      var controls = Array.prototype.slice.call(this.querySelectorAll('input,select,textarea,button,fieldset,output,object'));
      Object.defineProperty(controls, 'namedItem', {
        value: function (name) {
          for (var i = 0; i < controls.length; i++) {
            if (controls[i].getAttribute('name') === name || controls[i].id === name) return controls[i];
          }
          return null;
        }
      });
      return controls;
    }
  });
  elementProto.submit = function () {
    if (this.tagName === 'FORM') window.__celeris_form_request = idOf(this);
  };

  // Constraint validation. A form's controls are checked with the host's rules (required,
  // pattern, type=email|url|number, min, max); each failing control gets a cancelable
  // "invalid" event. reportValidity() also focuses the first failing control.
  var VALIDATED = 'input,select,textarea';
  function invalidOf(form) {
    if (form.hasAttribute('novalidate')) return [];
    return Array.prototype.slice.call(form.querySelectorAll(VALIDATED)).filter(function (c) {
      return c.__celerisIsInvalid();
    });
  }
  function fireInvalid(control) {
    control.dispatchEvent(new Event('invalid', { cancelable: true }));
  }
  function validate(element, report) {
    var bad = element.tagName === 'FORM' ? invalidOf(element) : (element.__celerisIsInvalid() ? [element] : []);
    bad.forEach(fireInvalid);
    if (report && bad.length) bad[0].focus();
    return bad.length === 0;
  }
  elementProto.checkValidity = function () { return validate(this, false); };
  elementProto.reportValidity = function () { return validate(this, true); };
  Object.defineProperty(elementProto, 'willValidate', {
    configurable: true,
    get: function () {
      if (!/^(INPUT|SELECT|TEXTAREA)$/.test(this.tagName) || this.disabled || this.readOnly) return false;
      return !/^(hidden|submit|reset|button|image|color|range|file)$/.test(this.type || 'text');
    }
  });
  Object.defineProperty(elementProto, 'validity', {
    configurable: true,
    get: function () {
      var valid = !this.__celerisIsInvalid();
      var empty = this.tagName === 'INPUT' && (this.type === 'checkbox' || this.type === 'radio') ? !this.checked : !this.value;
      return { valid: valid, valueMissing: this.hasAttribute('required') && empty, customError: false };
    }
  });
  Object.defineProperty(elementProto, 'validationMessage', {
    configurable: true,
    get: function () {
      return this.__celerisValidationMessage();
    }
  });

  // element.click(): a click event on the element. Its activation behavior (following a
  // link, toggling a checkbox) is not run from script yet.
  // element.click(): a click event, and a link the element is in follows its href (or opens a tab)
  // unless the click was prevented, as a click from the pointer does.
  elementProto.click = function () {
    if (isDisabled(this)) return;
    var event = mouseEvent('click', this, 0, 0, 0, 1, true);
    if (event.defaultPrevented) return;
    var link = linkOf(this);
    if (!link) return;
    var href = new URL(link.getAttribute('href'), document.baseURI).href;
    if (opensNewTab(link.getAttribute('target'))) __celeris_open_tab(href, false);
    else __celeris_navigate(href, false);
  };
  elementProto.blur = function () {
    if (focused === this) setFocus(null);
  };
  // Keyboard and text input. The host calls:
  //   __celeris_key(type, key, code, mods)   'keydown' or 'keyup'; mods: 1 alt, 2 ctrl, 4 meta, 8 shift
  //   __celeris_text(text)                   committed text that did not come from key events (paste)
  //   __celeris_composition(phase, text)     IME: 'start', 'update' or 'end'
  // A key event goes to the focused element, or the body. Default actions: Tab moves focus,
  // a printable key types into a text field (after keypress), Backspace deletes, Enter in a
  // text field asks the host to submit its form, Enter on a link or button asks the host to
  // click it, and Space on a button or checkbox asks for a click on keyup. Those requests come
  // back in __celeris_key_submit and __celeris_key_activate (node ids, 0 for none), and
  // __celeris_key_prevented says whether the page prevented the key event.
  var composing = null;

  // Whether a link or form target names a window other than the current one.
  function opensNewTab(target) {
    var name = target === null ? '' : target.trim();
    return name !== '' && ['_self', '_parent', '_top'].indexOf(name) < 0;
  }

  function isTextField(element) {
    if (!element || element.nodeType !== 1 || isDisabled(element)) return false;
    if (element.hasAttribute('readonly')) return false;
    if (element.tagName === 'TEXTAREA') return true;
    if (element.tagName === 'INPUT') {
      var type = (element.getAttribute('type') || 'text').toLowerCase();
      return ['text', 'search', 'url', 'tel', 'email', 'password', 'number'].indexOf(type) >= 0;
    }
    var editable = element.getAttribute('contenteditable');
    return editable === 'true' || editable === '' || editable === 'plaintext-only';
  }

  function valueOf(element) {
    return element.tagName === 'INPUT' || element.tagName === 'TEXTAREA' ? element.value || '' : element.textContent || '';
  }

  function setValue(element, value) {
    if (element.tagName === 'INPUT' || element.tagName === 'TEXTAREA') element.value = value;
    else element.textContent = value;
  }

  function fireInput(target, data, inputType, isComposing) {
    target.dispatchEvent(new InputEvent('input', { bubbles: true, cancelable: false, data: data, inputType: inputType, isComposing: isComposing }));
  }

  // beforeinput: cancelable, sent before the edit. Returns false when the page prevented it.
  function beforeInput(target, inputType, data) {
    var event = new InputEvent('beforeinput', { bubbles: true, cancelable: true, data: data, inputType: inputType, isComposing: false });
    target.dispatchEvent(event);
    return !event.defaultPrevented;
  }

  function isFieldElement(element) {
    return element.tagName === 'INPUT' || element.tagName === 'TEXTAREA';
  }

  // Text fields keep their caret (selectionStart and selectionEnd); a field never edited has it at the end.
  function caretOf(element) {
    var length = valueOf(element).length;
    var caret = element.__celerisCaret || { start: length, end: length, direction: 'none' };
    var start = Math.min(caret.start, length);
    var end = Math.min(caret.end, length);
    return { start: start, end: end, direction: caret.direction };
  }

  function setCaret(element, start, end, direction) {
    element.__celerisCaret = { start: start, end: end, direction: direction || 'none' };
  }

  // The editable host's selection, when it lies inside the host; otherwise null.
  function selectionIn(host) {
    var range = window.__celeris_selection_range ? window.__celeris_selection_range() : null;
    if (!range || !host.contains(range.startContainer) || !host.contains(range.endContainer)) return null;
    return range;
  }

  // Puts the caret at the end of an editable host that has no selection inside it.
  function caretAtEnd(host) {
    var last = host;
    while (last.lastChild) last = last.lastChild;
    var offset = last.nodeType === 3 ? last.data.length : last.childNodes.length;
    window.__celeris_caret(last, offset);
    return window.__celeris_selection_range();
  }

  // Undo and redo for page fields: each edit keeps the field's state before it. Typing one run
  // of text is one step, as in a browser.
  var fieldHistory = new WeakMap();
  function recordFieldEdit(target, inputType) {
    var entry = fieldHistory.get(target) || { undo: [], redo: [], lastType: '' };
    fieldHistory.set(target, entry);
    entry.redo = [];
    if (!(inputType === 'insertText' && entry.lastType === 'insertText')) {
      var caret = caretOf(target);
      entry.undo.push({ value: valueOf(target), start: caret.start, end: caret.end });
      if (entry.undo.length > 200) entry.undo.shift();
    }
    entry.lastType = inputType;
  }
  function stepFieldHistory(target, redo) {
    var entry = fieldHistory.get(target);
    if (!entry) return false;
    var from = redo ? entry.redo : entry.undo;
    var to = redo ? entry.undo : entry.redo;
    var state = from.pop();
    if (!state) return false;
    var caret = caretOf(target);
    to.push({ value: valueOf(target), start: caret.start, end: caret.end });
    entry.lastType = '';
    setValue(target, state.value);
    setCaret(target, state.start, state.end);
    fireInput(target, null, redo ? 'historyRedo' : 'historyUndo', false);
    return true;
  }

  function insertIntoField(target, text, inputType) {
    if (!beforeInput(target, inputType, text)) return;
    recordFieldEdit(target, inputType);
    var value = valueOf(target);
    var caret = caretOf(target);
    setValue(target, value.slice(0, caret.start) + text + value.slice(caret.end));
    setCaret(target, caret.start + text.length, caret.start + text.length);
    fireInput(target, text, inputType, false);
  }

  function insertIntoEditable(host, text, inputType) {
    var range = selectionIn(host) || caretAtEnd(host);
    if (!beforeInput(host, inputType, text)) return;
    range = selectionIn(host) || range;
    if (!range.collapsed) range.deleteContents();
    var node = range.startContainer;
    var offset = range.startOffset;
    var nextNode, nextOffset;
    if (node.nodeType === 3) {
      node.data = node.data.slice(0, offset) + text + node.data.slice(offset);
      nextNode = node;
      nextOffset = offset + text.length;
    } else {
      var created = document.createTextNode(text);
      node.insertBefore(created, node.childNodes[offset] || null);
      nextNode = created;
      nextOffset = text.length;
    }
    window.__celeris_caret(nextNode, nextOffset);
    fireInput(host, text, inputType, false);
  }

  function insertText(target, text, inputType) {
    if (!isTextField(target)) return;
    if (isFieldElement(target)) insertIntoField(target, text, inputType);
    else insertIntoEditable(target, text, inputType);
  }

  function deleteFromField(target) {
    var value = valueOf(target);
    var caret = caretOf(target);
    var from = caret.start === caret.end ? Math.max(0, caret.start - 1) : caret.start;
    if (from === caret.end) return;
    if (!beforeInput(target, 'deleteContentBackward', null)) return;
    recordFieldEdit(target, 'deleteContentBackward');
    setValue(target, value.slice(0, from) + value.slice(caret.end));
    setCaret(target, from, from);
    fireInput(target, null, 'deleteContentBackward', false);
  }

  function deleteFromEditable(host) {
    var range = selectionIn(host) || caretAtEnd(host);
    if (!range) return;
    if (range.collapsed) {
      // The character before the caret: in its text node, or the last character of the previous text node.
      var node = range.startContainer;
      var offset = range.startOffset;
      if (node.nodeType !== 3) {
        var before = node.childNodes[offset - 1];
        if (!before) return;
        node = before;
        offset = before.nodeType === 3 ? before.data.length : before.childNodes.length;
      }
      if (node.nodeType === 3 && offset === 0) {
        var previous = previousText(node, host);
        if (!previous || previous.data.length === 0) return;
        node = previous;
        offset = previous.data.length;
      }
      if (node.nodeType !== 3 || offset === 0) return;
      if (!beforeInput(host, 'deleteContentBackward', null)) return;
      node.data = node.data.slice(0, offset - 1) + node.data.slice(offset);
      window.__celeris_caret(node, offset - 1);
    } else {
      if (!beforeInput(host, 'deleteContentBackward', null)) return;
      range.deleteContents();
    }
    fireInput(host, null, 'deleteContentBackward', false);
  }

  function deleteBackward(target) {
    if (!isTextField(target)) return;
    if (isFieldElement(target)) deleteFromField(target);
    else deleteFromEditable(target);
  }

  // Enter in an editable host starts a new block after the caret's block.
  function insertParagraph(host) {
    if (!beforeInput(host, 'insertParagraph', null)) return;
    var range = selectionIn(host) || caretAtEnd(host);
    var block = range.startContainer;
    while (block.parentNode && block.parentNode !== host) block = block.parentNode;
    var fresh = document.createElement('div');
    fresh.appendChild(document.createElement('br'));
    if (block.parentNode === host) host.insertBefore(fresh, block.nextSibling);
    else host.appendChild(fresh);
    window.__celeris_caret(fresh, 0);
    fireInput(host, null, 'insertParagraph', false);
  }

  function tabbable(element) {
    if (!isFocusable(element)) return false;
    var index = element.getAttribute('tabindex');
    return index === null || parseInt(index, 10) >= 0;
  }

  function moveFocus(backward) {
    var list = Array.prototype.filter.call(document.querySelectorAll('*'), tabbable);
    if (!list.length) return;
    var index = list.indexOf(focused);
    var next;
    if (index < 0) next = backward ? list[list.length - 1] : list[0];
    else next = list[(index + (backward ? list.length - 1 : 1)) % list.length];
    setFocus(next);
  }

  var NAMED_KEY_CODES = {
    Backspace: 8, Tab: 9, Enter: 13, Shift: 16, Control: 17, Alt: 18, Pause: 19, CapsLock: 20, Escape: 27,
    ' ': 32, PageUp: 33, PageDown: 34, End: 35, Home: 36, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39,
    ArrowDown: 40, Insert: 45, Delete: 46, Meta: 91
  };
  // The legacy key code: the named key's, or the character's upper-case code for letters and digits.
  function keyCodeOf(key) {
    if (NAMED_KEY_CODES[key] !== undefined) return NAMED_KEY_CODES[key];
    if (key.length === 1) return key.toUpperCase().charCodeAt(0);
    return 0;
  }

  function keyEvent(type, target, key, code, mods) {
    var code2 = keyCodeOf(key);
    var event = new KeyboardEvent(type, {
      bubbles: true, cancelable: true, key: key, code: code,
      altKey: (mods & 1) !== 0, ctrlKey: (mods & 2) !== 0, metaKey: (mods & 4) !== 0, shiftKey: (mods & 8) !== 0,
      repeat: false, isComposing: composing !== null, keyCode: code2, which: code2,
    });
    target.dispatchEvent(event);
    return event;
  }

  function resetKeyResults() {
    __celeris_key_prevented = false;
    __celeris_key_submit = 0;
    __celeris_key_activate = 0;
  }

  // A <select>'s choice: option `index` becomes the selected one (the others are deselected), and
  // input and change fire. False when the node is not a select or the index is not an option.
  window.__celeris_select_index = function (node, index) {
    var select = document.__celeris_wrap(node);
    if (!select || select.tagName !== 'SELECT') return false;
    var options = Array.prototype.slice.call(select.querySelectorAll('option'));
    if (index < 0 || index >= options.length || options[index].disabled) return false;
    options.forEach(function (option, i) { option.selected = i === index; });
    select.dispatchEvent(new Event('input', { bubbles: true }));
    select.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
  };
  window.__celeris_key = function (type, key, code, mods) {
    resetKeyResults();
    keyboardFocus = true;
    var target = focused || document.body;
    var event = keyEvent(type, target, key, code, mods);
    if (event.defaultPrevented) {
      __celeris_key_prevented = true;
      publish();
      return;
    }
    if (editingKey(target, key, mods, type)) {
      publish();
      return;
    }
    var tag = target.tagName;
    var kind = (target.getAttribute('type') || '').toLowerCase();
    var isButton = tag === 'BUTTON' || (tag === 'INPUT' && ['button', 'submit', 'reset', 'checkbox', 'radio', 'image'].indexOf(kind) >= 0);
    if (type === 'keydown') {
      if (key === 'Tab') {
        moveFocus((mods & 8) !== 0);
      } else if (key === 'Enter' && composing !== null) {
        // Enter while composing commits the composition; it does not submit the form.
        var ended = composing;
        composing = null;
        ended.target.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, cancelable: false, data: '' }));
      } else if (key === 'Enter') {
        if (tag === 'A' && target.hasAttribute('href')) __celeris_key_activate = idOf(target);
        else if (isButton) __celeris_key_activate = idOf(target);
        else if (tag === 'INPUT' && isTextField(target)) __celeris_key_submit = idOf(target);
        else if (tag === 'TEXTAREA') insertText(target, '\n', 'insertLineBreak');
        else if (isTextField(target)) insertParagraph(target);
      } else if ((key === 'ArrowDown' || key === 'ArrowUp') && tag === 'SELECT') {
        var options = Array.prototype.slice.call(target.querySelectorAll('option'));
        var current = 0;
        options.forEach(function (option, i) { if (option.selected) current = i; });
        var next = Math.max(0, Math.min(options.length - 1, current + (key === 'ArrowDown' ? 1 : -1)));
        if (next !== current) window.__celeris_select_index(idOf(target), next);
      } else if (key === 'Backspace') {
        deleteBackward(target);
      } else if (key.length === 1 && (mods & 6) === 0 && composing === null) {
        var press = keyEvent('keypress', target, key, code, mods);
        if (!press.defaultPrevented) insertText(target, key, 'insertText');
      }
    } else if (key === ' ' && isButton) {
      __celeris_key_activate = idOf(target);
    }
    publish();
  };

  // Committed text that did not come through key events, such as a paste.
  // defaultValue, the value a page wrote, apart from the one typed; and form.reset(), back to it.
  if (window.HTMLInputElement) {
    Object.defineProperty(window.HTMLInputElement.prototype, 'defaultValue', {
      configurable: true, enumerable: true,
      get: function () { return this.getAttribute('value') || ''; },
      set: function (value) { this.setAttribute('value', String(value)); }
    });
  }
  // A textarea's default is the text it was written with; its value is painted as that text, so the
  // default is noted before the value first differs.
  if (window.HTMLTextAreaElement) {
    var areaProto = window.HTMLTextAreaElement.prototype;
    var defaults = new WeakMap();
    var areaValue;
    for (var owner = areaProto; owner && !areaValue; owner = Object.getPrototypeOf(owner)) areaValue = Object.getOwnPropertyDescriptor(owner, 'value');
    if (areaValue && areaValue.set) {
      Object.defineProperty(areaProto, 'value', {
        configurable: true, enumerable: true, get: areaValue.get,
        set: function (value) {
          if (!defaults.has(this)) defaults.set(this, this.textContent);
          areaValue.set.call(this, value === null ? '' : value);
        }
      });
    }
    Object.defineProperty(areaProto, 'defaultValue', {
      configurable: true, enumerable: true,
      get: function () { return defaults.has(this) ? defaults.get(this) : this.textContent; },
      set: function (value) {
        var typed = defaults.has(this) && defaults.get(this) !== this.textContent;
        defaults.set(this, String(value));
        if (!typed) this.textContent = String(value);
      }
    });
  }
  ['HTMLInputElement', 'HTMLTextAreaElement', 'HTMLSelectElement', 'HTMLButtonElement'].forEach(function (name) {
    if (!window[name]) return;
    Object.defineProperty(window[name].prototype, 'form', {
      configurable: true, enumerable: true,
      get: function () {
        var id = this.getAttribute('form');
        return id ? document.getElementById(id) : this.closest('form');
      }
    });
  });
  if (window.HTMLFormElement) {
    window.HTMLFormElement.prototype.reset = function () {
      if (!this.dispatchEvent(new Event('reset', { bubbles: true, cancelable: true }))) return;
      Array.prototype.forEach.call(this.elements || [], function (control) {
        if (control.tagName === 'INPUT' && !/^(checkbox|radio|file|submit|button|reset|image|hidden)$/i.test(control.type)) control.value = control.defaultValue;
        else if (control.tagName === 'TEXTAREA') control.value = control.defaultValue;
      });
    };
  }

  // selectionStart, selectionEnd, selectionDirection, setSelectionRange and select on text fields.
  [window.HTMLInputElement, window.HTMLTextAreaElement].forEach(function (ctor) {
    if (!ctor) return;
    var proto = ctor.prototype;
    Object.defineProperty(proto, 'selectionStart', {
      configurable: true,
      get: function () { return caretOf(this).start; },
      set: function (value) { var c = caretOf(this); setCaret(this, Number(value), Math.max(Number(value), c.end), c.direction); }
    });
    Object.defineProperty(proto, 'selectionEnd', {
      configurable: true,
      get: function () { return caretOf(this).end; },
      set: function (value) { var c = caretOf(this); setCaret(this, Math.min(c.start, Number(value)), Number(value), c.direction); }
    });
    Object.defineProperty(proto, 'selectionDirection', {
      configurable: true,
      get: function () { return caretOf(this).direction; },
      set: function (value) { var c = caretOf(this); setCaret(this, c.start, c.end, String(value)); }
    });
    proto.setSelectionRange = function (start, end, direction) {
      var length = valueOf(this).length;
      var s = Math.max(0, Math.min(Number(start) || 0, length));
      var e = Math.max(s, Math.min(end === undefined ? length : Number(end) || 0, length));
      setCaret(this, s, e, direction === undefined ? 'none' : String(direction));
    };
    proto.select = function () {
      this.setSelectionRange(0, valueOf(this).length);
    };
  });

  window.__celeris_text = function (text) {
    resetKeyResults();
    if (composing !== null) return;
    insertText(focused || document.body, text, 'insertText');
    publish();
  };

  function beginComposition(target) {
    composing = { target: target, base: valueOf(target) };
    target.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, cancelable: false, data: '' }));
  }

  // IME composition: each update replaces the composing text after the text the field had
  // when composition began; 'end' commits it and ends the composition.
  window.__celeris_composition = function (phase, text) {
    resetKeyResults();
    var target = focused || document.body;
    if (composing === null) beginComposition(target);
    if (phase === 'start') return publish();
    var state = composing;
    var data = text || '';
    if (phase === 'end') composing = null;
    state.target.dispatchEvent(new CompositionEvent(phase === 'end' ? 'compositionend' : 'compositionupdate', { bubbles: true, cancelable: false, data: data }));
    if (isTextField(state.target)) {
      setValue(state.target, state.base + data);
      var end = (state.base + data).length;
      setCaret(state.target, end, end);
      fireInput(state.target, data, 'insertCompositionText', phase !== 'end');
    }
    publish();
  };

  Object.defineProperty(document, 'activeElement', {
    configurable: true,
    get: function () { return focused || document.body; },
  });
})();
