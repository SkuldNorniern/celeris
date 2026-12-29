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
      node = node.__celerisUp;
    }
    return null;
  }

  function isDisabled(element) {
    return FORM_CONTROLS.indexOf(element.tagName) >= 0 && element.matches(':disabled');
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
      node = node.__celerisUp;
    }
    return null;
  }

  // The element and its ancestors, nearest first.
  function chainOf(element) {
    var chain = [];
    var node = element;
    while (node && node.nodeType === 1) {
      chain.push(node);
      node = node.__celerisUp;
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

  function fire(target, type, bubbles, related) {
    target.dispatchEvent(new FocusEvent(type, { bubbles: bubbles, cancelable: false, composed: true, relatedTarget: related, view: window }));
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
      ended.target.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, composed: true, cancelable: false, data: '' }));
    }
    if (previous) {
      fire(previous, 'blur', false, element);
      fire(previous, 'focusout', true, element);
    }
    if (element) {
      fire(element, 'focus', false, previous);
      fire(element, 'focusin', true, previous);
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

  // What the mouse holds between events: the buttons that are down (as in `buttons`), the modifier
  // keys (1 alt, 2 ctrl, 4 meta, 8 shift), the count of the last press, and where it was.
  var held = 0;
  var modifiers = 0;
  var clickCount = 1;
  var lastX = 0, lastY = 0, movedX = 0, movedY = 0;
  // Whether the events come from the user, not from a script's click().
  var fromUser = true;
  window.__celeris_modifiers = function (bits) { modifiers = bits; };

  function pointInit(x, y, buttons, detail, bubbles, button, related) {
    var clientX = inPage(x) - window.scrollX, clientY = inPage(y) - window.scrollY;
    return {
      bubbles: bubbles, cancelable: bubbles, composed: bubbles,
      clientX: clientX, clientY: clientY, pageX: inPage(x), pageY: inPage(y), screenX: clientX, screenY: clientY,
      movementX: movedX, movementY: movedY,
      altKey: (modifiers & 1) !== 0, ctrlKey: (modifiers & 2) !== 0, metaKey: (modifiers & 4) !== 0, shiftKey: (modifiers & 8) !== 0,
      button: button || 0, buttons: buttons, detail: detail, view: window, relatedTarget: related || null,
    };
  }

  function send(event, target) {
    if (fromUser) Object.defineProperty(event, 'isTrusted', { value: true });
    target.dispatchEvent(event);
    return event;
  }

  function pointerEvent(type, target, x, y, buttons, detail, bubbles, button, related) {
    var init = pointInit(x, y, buttons, 0, bubbles, button, related);
    init.pointerId = 1;
    init.pointerType = 'mouse';
    init.isPrimary = true;
    init.pressure = buttons ? 0.5 : 0;
    init.width = init.height = 1;
    if (type === 'pointermove' && !button) init.button = -1;
    return send(new PointerEvent(type, init), target);
  }

  function mouseEvent(type, target, x, y, buttons, detail, bubbles, button, related) {
    return send(new MouseEvent(type, pointInit(x, y, buttons, detail, bubbles, button, related)), target);
  }

  // Pointer capture: while an element holds it, the pointer's events go to that element.
  // `capturing` is what the page asked for; it takes effect at the next pointer event.
  var captured = null;
  var capturing = null;
  function settleCapture(x, y) {
    if (capturing && !capturing.isConnected) capturing = null;
    if (captured === capturing) return;
    var old = captured;
    captured = capturing;
    if (old) pointerEvent('lostpointercapture', old, x, y, held, 0, true);
    if (captured) pointerEvent('gotpointercapture', captured, x, y, held, 0, true);
  }
  window.Element.prototype.setPointerCapture = function (id) {
    if (id !== 1) throw new DOMException('No active pointer with the given id is found.', 'NotFoundError');
    if (held) capturing = this;
  };
  window.Element.prototype.releasePointerCapture = function (id) {
    if (id !== 1) throw new DOMException('No active pointer with the given id is found.', 'NotFoundError');
    if (capturing === this) capturing = null;
  };
  window.Element.prototype.hasPointerCapture = function (id) { return id === 1 && capturing === this; };

  // Sets a control's state as the user does, past a property a page put on the element itself:
  // frameworks watch for script's own writes that way.
  function nativeSet(element, name, value) {
    for (var proto = Object.getPrototypeOf(element); proto; proto = Object.getPrototypeOf(proto)) {
      var property = Object.getOwnPropertyDescriptor(proto, name);
      if (!property) continue;
      if (property.set) { property.set.call(element, value); return; }
      break;
    }
    element[name] = value;
  }

  // The nearest element at or above `element` that does something when clicked.
  function activatable(element) {
    for (var node = element; node && node.nodeType === 1; node = node.__celerisUp) {
      var tag = node.tagName;
      if (tag === 'BUTTON' || tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA' || tag === 'LABEL' || tag === 'SUMMARY') return node;
      if (tag === 'A' && node.hasAttribute('href')) return node;
    }
    return null;
  }
  // Whether a press on `element` meets a disabled control, itself or the button it is inside.
  function meetsDisabled(element) {
    var control = activatable(element);
    return isDisabled(element) || (!!control && isDisabled(control));
  }

  function radiosOf(radio) {
    var name = radio.getAttribute('name');
    if (!name) return [radio];
    var form = radio.closest('form');
    return Array.prototype.filter.call((form || document).querySelectorAll('input'), function (other) {
      return other.type === 'radio' && other.getAttribute('name') === name && other.closest('form') === form;
    });
  }

  // Sends a click made by `dispatch` and does what the clicked control does by itself. A checkbox
  // or radio changes before its click is heard, and changes back when the click is prevented.
  function clickOn(target, dispatch) {
    var control = activatable(target);
    var kind = control && control.tagName === 'INPUT' ? control.type : '';
    var restore = null;
    if (kind === 'checkbox') {
      var was = control.checked;
      nativeSet(control, 'checked', !was);
      restore = function () { nativeSet(control, 'checked', was); };
    } else if (kind === 'radio' && !control.checked) {
      var group = radiosOf(control);
      var before = group.filter(function (radio) { return radio.checked; });
      group.forEach(function (radio) { nativeSet(radio, 'checked', radio === control); });
      restore = function () {
        nativeSet(control, 'checked', false);
        before.forEach(function (radio) { nativeSet(radio, 'checked', true); });
      };
    }
    var event = dispatch();
    if (event.defaultPrevented) {
      if (restore) restore();
      return event;
    }
    if (restore) {
      if (control.isConnected) {
        control.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
        control.dispatchEvent(new Event('change', { bubbles: true }));
      }
    } else if (control && control.type === 'reset' && (kind || control.tagName === 'BUTTON')) {
      if (control.form) control.form.reset();
    } else if (control && (control.tagName === 'BUTTON' || kind === 'button')) {
      window.__celeris_invoke(control);
    } else if (control && control.tagName === 'SUMMARY') {
      var details = control.parentNode;
      if (details && details.tagName === 'DETAILS') details.open = !details.open;
    }
    return event;
  }

  // The host clicks `node` for a key or a label; __celeris_click_prevented tells how it went.
  window.__celeris_activate = function (node) {
    __celeris_click_prevented = false;
    var target = document.__celeris_wrap(node);
    if (!target || isDisabled(target)) { __celeris_click_prevented = true; return; }
    if (target.tagName === 'INPUT' && focused !== target && isFocusable(target)) setFocus(target);
    __celeris_click_prevented = clickOn(target, function () { return mouseEvent('click', target, 0, 0, 0, 0, true); }).defaultPrevented;
  };
  // The submit event of `form`, sent for `submitter`; __celeris_submit_prevented tells how it went.
  window.__celeris_submit_event = function (form, submitter) {
    __celeris_submit_prevented = false;
    var target = document.__celeris_wrap(form);
    if (target) __celeris_submit_prevented = submitEvent(target, document.__celeris_wrap(submitter)).defaultPrevented;
  };
  function submitEvent(form, submitter) {
    var button = submitter && submitter !== form && (submitter.tagName === 'BUTTON' || /^(submit|image)$/.test(submitter.type)) ? submitter : null;
    var event = new SubmitEvent('submit', { bubbles: true, cancelable: true, submitter: button });
    form.dispatchEvent(event);
    return event;
  }

  // <input type=range>: the value is where the pointer is along the track, on the nearest step.
  var slider = null;
  function isRange(element) { return element.tagName === 'INPUT' && element.type === 'range'; }
  function rangeLimits(element) {
    var number = function (name, fallback) {
      var value = parseFloat(element.getAttribute(name));
      return isNaN(value) ? fallback : value;
    };
    var min = number('min', 0);
    var step = element.getAttribute('step') === 'any' ? 0 : number('step', 1);
    return { min: min, max: Math.max(min, number('max', 100)), step: step < 0 ? 1 : step };
  }
  function rangeValue(element) {
    var limits = rangeLimits(element);
    var value = parseFloat(element.value);
    return isNaN(value) ? (limits.min + limits.max) / 2 : value;
  }
  function setRange(element, value) {
    var limits = rangeLimits(element);
    if (limits.step) {
      value = limits.min + Math.round((value - limits.min) / limits.step) * limits.step;
      if (value > limits.max + 1e-9) value -= limits.step;
      var decimals = Math.max((String(limits.step).split('.')[1] || '').length, (String(limits.min).split('.')[1] || '').length);
      value = parseFloat(value.toFixed(decimals));
    }
    value = Math.max(limits.min, Math.min(limits.max, value));
    if (String(value) === String(element.value)) return false;
    nativeSet(element, 'value', String(value));
    element.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
    return true;
  }
  function slideTo(element, x) {
    var box = element.getBoundingClientRect();
    var thumb = Math.min(16, box.height);
    var limits = rangeLimits(element);
    var along = (inPage(x) - window.scrollX - box.left - thumb / 2) / Math.max(1, box.width - thumb);
    setRange(element, limits.min + Math.max(0, Math.min(1, along)) * (limits.max - limits.min));
  }

  // Drag and drop. A press on a link, a picture or a draggable element may become a drag of it.
  var DATA_TYPES = { text: 'text/plain', url: 'text/uri-list' };
  function dataType(format) {
    var type = String(format).toLowerCase();
    return DATA_TYPES[type] || type;
  }
  function DataTransfer() {
    Object.defineProperty(this, '__data', { value: {} });
    this.dropEffect = 'none';
    this.effectAllowed = 'uninitialized';
    this.files = [];
  }
  DataTransfer.prototype.getData = function (format) {
    var value = this.__data[dataType(format)];
    return value === undefined ? '' : value;
  };
  DataTransfer.prototype.setData = function (format, value) { this.__data[dataType(format)] = String(value); };
  DataTransfer.prototype.clearData = function (format) {
    var data = this.__data;
    if (format !== undefined) delete data[dataType(format)];
    else Object.keys(data).forEach(function (type) { delete data[type]; });
  };
  DataTransfer.prototype.setDragImage = function () {};
  Object.defineProperty(DataTransfer.prototype, 'types', { configurable: true, enumerable: true, get: function () { return Object.keys(this.__data); } });
  Object.defineProperty(DataTransfer.prototype, 'items', {
    configurable: true, enumerable: true,
    get: function () {
      var transfer = this;
      var items = this.types.map(function (type) {
        return {
          kind: 'string', type: type, getAsFile: function () { return null; },
          getAsString: function (callback) { var text = transfer.getData(type); setTimeout(function () { callback(text); }, 0); }
        };
      });
      Object.defineProperty(items, 'add', { value: function (value, type) { transfer.setData(type, value); } });
      return items;
    }
  });
  window.DataTransfer = DataTransfer;

  var dragItem = null;
  function dragSourceOf(element) {
    for (var node = element; node && node.nodeType === 1; node = node.__celerisUp) {
      var attribute = node.getAttribute('draggable');
      if (attribute === 'true') return node;
      if (attribute !== 'false' && (node.tagName === 'IMG' || (node.tagName === 'A' && node.hasAttribute('href')))) return node;
    }
    return null;
  }
  function dragEvent(type, target, x, y, related) {
    var event = new DragEvent(type, pointInit(x, y, held, 0, true, 0, related));
    event.dataTransfer = dragItem.data;
    return send(event, target);
  }
  // Moves a drag on. False while the press is not one yet, or when the page refused it.
  function moveDrag(node, x, y) {
    var item = dragItem;
    if (!item.started) {
      if (Math.hypot(inPage(x - item.x), inPage(y - item.y)) < 4) return false;
      item.data = new DataTransfer();
      var link = item.source.tagName === 'A' ? item.source.href : item.source.tagName === 'IMG' ? item.source.src : '';
      if (link) {
        item.data.setData('text/uri-list', link);
        item.data.setData('text/plain', link);
      }
      var begun = dragEvent('dragstart', item.source, item.x, item.y);
      if (begun.defaultPrevented || !item.source.isConnected) {
        dragItem = null;
        return false;
      }
      item.started = true;
      pointerEvent('pointercancel', captured || item.source, x, y, 0, 0, true);
      capturing = null;
      settleCapture(x, y);
      pressed = null;
      publish();
    }
    dragEvent('drag', item.source, x, y);
    var over = node ? document.__celeris_wrap(node) : null;
    if (over !== item.over) {
      var left = item.over;
      item.over = over;
      if (over) dragEvent('dragenter', over, x, y, left);
      if (left) dragEvent('dragleave', left, x, y, over);
    }
    item.data.dropEffect = 'none';
    item.allowed = !!over && dragEvent('dragover', over, x, y).defaultPrevented;
    if (item.allowed && item.data.dropEffect === 'none') item.data.dropEffect = /^(link|move)$/.test(item.data.effectAllowed) ? item.data.effectAllowed : 'copy';
    return true;
  }
  function endDrag(x, y) {
    var item = dragItem;
    if (item.over) dragEvent(item.allowed ? 'drop' : 'dragleave', item.over, x, y);
    if (!item.over || !item.allowed) item.data.dropEffect = 'none';
    dragEvent('dragend', item.source, x, y);
    dragItem = null;
  }

  // The press: :active applies, pointerdown and mousedown fire, and focus moves unless
  // mousedown is prevented. __celeris_pointer_prevented reports it. The release (below) sends
  // the click when it lands on the press's element or a related one.
  var pressTarget = null;
  // The page prevented the press's pointerdown, so no mouse events follow until the release.
  var quietMouse = false;
  window.__celeris_pointer_holds = false;

  window.__celeris_pointer_down = function (node, x, y, button, clicks) {
    window.__celeris_active_at = performance.now();
    __celeris_pointer_prevented = false;
    __celeris_pointer_holds = false;
    window.__celeris_user_active = true;
    pressTarget = null;
    var b = button | 0;
    var first = held === 0;
    held |= buttonBit(b);
    clickCount = clicks || 1;
    movedX = movedY = 0;
    lastX = x;
    lastY = y;
    if (first) { dragItem = null; slider = null; quietMouse = false; }
    var target = node ? document.__celeris_wrap(node) : null;
    if (!target || meetsDisabled(target)) return;
    pressTarget = target;
    pressed = target;
    keyboardFocus = false;
    publish();
    var down = pointerEvent(first ? 'pointerdown' : 'pointermove', target, x, y, held, 0, true, b);
    if (first) quietMouse = down.defaultPrevented;
    __celeris_pointer_prevented = quietMouse || mouseEvent('mousedown', target, x, y, held, clickCount, true, b).defaultPrevented;
    if (__celeris_pointer_prevented) return;
    setFocus(focusTargetOf(target));
    if (b !== 0) return;
    if (isRange(target)) {
      slider = { element: target, value: target.value };
      slideTo(target, x);
    } else {
      var source = dragSourceOf(target);
      if (source) dragItem = { source: source, x: x, y: y, started: false, over: null, allowed: false, data: null };
    }
    // The drag that may follow moves a thing, so it selects no text.
    __celeris_pointer_holds = slider !== null || dragItem !== null;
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
    var b = button | 0;
    held &= ~buttonBit(b);
    movedX = movedY = 0;
    // Let go where the page cannot see: it was last at the last move.
    if (!node && x < 0 && y < 0) { x = lastX; y = lastY; }
    var start = pressTarget;
    pressTarget = null;
    pressed = null;
    if (b === 0 && dragItem) {
      var dragged = dragItem.started;
      if (dragged) endDrag(x, y);
      dragItem = null;
      if (dragged) {
        publish();
        // :hover stood still while the drag went on.
        __celeris_pointer_move(node, x, y);
        return;
      }
    }
    publish();
    settleCapture(x, y);
    var target = captured || (node ? document.__celeris_wrap(node) : start ? document.documentElement : null);
    var holder = captured;
    var quiet = quietMouse;
    if (target && !meetsDisabled(target)) {
      pointerEvent(held ? 'pointermove' : 'pointerup', target, x, y, held, 0, true, b);
      if (!quiet) mouseEvent('mouseup', target, x, y, held, clickCount, true, b);
    }
    if (!held) {
      quietMouse = false;
      capturing = null;
      settleCapture(x, y);
    }
    if (b === 0 && slider) {
      var slid = slider;
      slider = null;
      if (slid.element.value !== slid.value) slid.element.dispatchEvent(new Event('change', { bubbles: true }));
    }
    var clickTarget = start && target && (holder || (node ? commonAncestor(start, target) : null));
    if (!clickTarget || meetsDisabled(clickTarget)) return;
    // Only the primary button clicks; the others send auxclick, which has no default action.
    if (b !== 0) {
      mouseEvent('auxclick', clickTarget, x, y, held, clickCount, true, b);
      return;
    }
    var click = clickOn(clickTarget, function () { return mouseEvent('click', clickTarget, x, y, held, clickCount, true, 0); });
    __celeris_click_prevented = click.defaultPrevented;
    if (!click.defaultPrevented) {
      __celeris_click_target = idOf(clickTarget);
      var link = linkOf(clickTarget);
      if (link && activatable(clickTarget) === link) {
        var href = new URL(link.getAttribute('href'), document.baseURI).href;
        if (opensNewTab(link.getAttribute('target'))) __celeris_click_open = href;
        else if (/#/.test(href) && href.split('#')[0] === location.href.split('#')[0]) location.assign(href);
        else __celeris_click_navigate = href;
      }
    }
    if (clickCount % 2 === 0) mouseEvent('dblclick', clickTarget, x, y, held, clickCount, true, 0);
  };

  // Clipboard requests the host reads back after a key: { kind: 'copy' | 'cut' | 'paste', text }.
  window.__celeris_active_at = -Infinity;
  window.__celeris_clipboard_kind = '';
  window.__celeris_clipboard_text = '';
  function clipboardEvent(type, target, text) {
    var transfer = new DataTransfer();
    var event = new Event(type, { bubbles: true, cancelable: true, composed: true });
    event.clipboardData = transfer;
    target.dispatchEvent(event);
    var set = transfer.types.indexOf('text/plain') >= 0;
    return { prevented: event.defaultPrevented, text: set ? transfer.getData('text/plain') : undefined };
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
  window.Document.prototype.execCommand = function (command, ui, value) {
    var target = focused || document.body;
    switch (String(command).toLowerCase()) {
      case 'copy': case 'cut':
        if (!navigator.userActivation.isActive) return false;
        return editingKey(target, String(command)[0].toLowerCase() === 'c' && String(command).length === 4 ? 'c' : 'x', 2, 'keydown');
      case 'selectall': return editingKey(target, 'a', 2, 'keydown');
      case 'undo': return editingKey(target, 'z', 2, 'keydown');
      case 'redo': return editingKey(target, 'y', 2, 'keydown');
      case 'inserttext':
        if (!isTextField(target)) return false;
        window.__celeris_text(String(value === undefined ? '' : value));
        return true;
      default: return false;
    }
  };
  // Handles the editing keys for the focused element; true when it acted.
  function editingKey(target, key, mods, type) {
    var shift = (mods & 8) !== 0;
    var ctrl = (mods & 6) !== 0;
    if (type !== 'keydown' || isRange(target)) return false;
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
      if (result.prevented) {
        // The page did the copying itself, and says what goes on the clipboard.
        if (result.text !== undefined) { window.__celeris_clipboard_kind = kind; window.__celeris_clipboard_text = result.text; }
      } else {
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
    for (var element = node; element; element = element.__celerisUp) {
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
    // Shift extends the selection there is to the press.
    if ((modifiers & 8) !== 0 && caretAnchor && clicks < 2) {
      window.__celeris_extend_selection(node, offset);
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
  // Where a drag that began beside the text selects from.
  window.__celeris_anchor = function (node, offset) {
    var target = node ? document.__celeris_wrap(node) : null;
    if (!caretAnchor && target) caretAnchor = { node: target, offset: offset };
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
    window.__celeris_pointer_down(node, x, y, 0, 1);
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
    for (var node = b; node; node = node.__celerisUp) {
      if (chain.indexOf(node) >= 0) return node;
    }
    return null;
  }

  window.__celeris_pointer_move = function (node, x, y) {
    if (x >= 0 || y >= 0 || held) {
      movedX = inPage(x - lastX);
      movedY = inPage(y - lastY);
      lastX = x;
      lastY = y;
    }
    if (dragItem && moveDrag(node, x, y)) return;
    settleCapture(x, y);
    // With a button held the page hears of the pointer outside it too.
    var target = captured || (node ? document.__celeris_wrap(node) : held ? document.documentElement : null);
    if (target !== hovered) {
      var previous = hovered;
      var before = chainOf(previous);
      var after = chainOf(target);
      if (previous) {
        pointerEvent('pointerout', previous, x, y, held, 0, true, 0, target);
        if (!quietMouse) mouseEvent('mouseout', previous, x, y, held, 0, true, 0, target);
      }
      before.forEach(function (element) {
        if (after.indexOf(element) < 0) {
          pointerEvent('pointerleave', element, x, y, held, 0, false, 0, target);
          if (!quietMouse) mouseEvent('mouseleave', element, x, y, held, 0, false, 0, target);
        }
      });
      hovered = target;
      if (target) {
        pointerEvent('pointerover', target, x, y, held, 0, true, 0, previous);
        if (!quietMouse) mouseEvent('mouseover', target, x, y, held, 0, true, 0, previous);
        after.slice().reverse().forEach(function (element) {
          if (before.indexOf(element) < 0) {
            pointerEvent('pointerenter', element, x, y, held, 0, false, 0, previous);
            if (!quietMouse) mouseEvent('mouseenter', element, x, y, held, 0, false, 0, previous);
          }
        });
      }
      publish();
    }
    if (target) {
      pointerEvent('pointermove', target, x, y, held, 0, true);
      if (!quietMouse) mouseEvent('mousemove', target, x, y, held, 0, true);
    }
    if (slider) slideTo(slider.element, x);
  };

  window.__celeris_wheel = function (node, x, y, dx, dy) {
    __celeris_wheel_prevented = false;
    var target = node ? document.__celeris_wrap(node) : null;
    if (!target) return;
    var wheel = new WheelEvent('wheel', {
      bubbles: true, composed: true, cancelable: true, clientX: inPage(x) - window.scrollX, clientY: inPage(y) - window.scrollY,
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
  elementProto.requestSubmit = function (submitter) {
    if (this.tagName !== 'FORM') throw new TypeError('requestSubmit is only defined on form elements');
    if (!this.hasAttribute('novalidate') && !this.checkValidity()) return;
    if (submitEvent(this, submitter).defaultPrevented) return;
    window.__celeris_form_request = idOf(this);
    window.__celeris_form_submitter = idOf(submitter || this);
  };
  // form.elements: the form's listed controls, with namedItem() by name or id.
  Object.defineProperty(elementProto, 'elements', {
    configurable: true,
    get: function () {
      if (this.tagName !== 'FORM') return undefined;
      var form = this, listed = 'input,select,textarea,button,fieldset,output,object';
      // A control may name its form and be anywhere in the document.
      var apart = this.id && document.querySelector('[form]');
      var controls = Array.prototype.filter.call((apart ? document : this).querySelectorAll(listed), function (control) {
        var name = control.getAttribute('form');
        return name === null || name === undefined ? !apart || control.closest('form') === form : name === form.id;
      });
      for (var at = 0; at < controls.length; at++) {
        [controls[at].getAttribute('name'), controls[at].id].forEach(function (name) {
          if (name && !(name in controls)) Object.defineProperty(controls, name, { value: controls[at], configurable: true });
        });
      }
      Object.defineProperty(controls, 'item', { value: function (index) { return controls[index] || null; } });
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
    if (this.tagName === 'FORM') window.__celeris_form_request = window.__celeris_form_submitter = idOf(this);
  };

  // Constraint validation. A form's controls are checked with the host's rules (see `forms`); each
  // failing control gets a cancelable "invalid" event. reportValidity() also focuses the first one.
  var VALIDATED = 'input,select,textarea,button';
  var CHECKED = 65536;
  function fails(control) {
    var faults = control.__celerisFaults();
    return faults > CHECKED;
  }
  function invalidOf(form) {
    if (form.hasAttribute('novalidate')) return [];
    return Array.prototype.filter.call(form.elements || form.querySelectorAll(VALIDATED), fails);
  }
  function validate(element, report) {
    var bad = element.tagName === 'FORM' ? Array.prototype.filter.call(element.elements, fails) : fails(element) ? [element] : [];
    bad.forEach(function (control) { control.dispatchEvent(new Event('invalid', { cancelable: true })); });
    if (report && bad.length) bad[0].focus();
    return bad.length === 0;
  }
  var stateOf = new WeakMap(), ownerOf = new WeakMap();
  function ValidityState() { throw new TypeError('Illegal constructor'); }
  ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort', 'rangeUnderflow', 'rangeOverflow', 'stepMismatch', 'badInput', 'customError'].forEach(function (name, bit) {
    Object.defineProperty(ValidityState.prototype, name, { configurable: true, enumerable: true, get: function () { return (ownerOf.get(this).__celerisFaults() >> bit & 1) === 1; } });
  });
  Object.defineProperty(ValidityState.prototype, 'valid', { configurable: true, enumerable: true, get: function () { return (ownerOf.get(this).__celerisFaults() & CHECKED - 1) === 0; } });
  Object.defineProperty(ValidityState.prototype, Symbol.toStringTag, { configurable: true, value: 'ValidityState' });
  Object.defineProperty(window, 'ValidityState', { configurable: true, writable: true, value: ValidityState });
  ['HTMLInputElement', 'HTMLSelectElement', 'HTMLTextAreaElement', 'HTMLButtonElement', 'HTMLFieldSetElement', 'HTMLOutputElement', 'HTMLObjectElement', 'HTMLFormElement'].forEach(function (name) {
    var proto = window[name] && window[name].prototype;
    if (!proto) return;
    var add = function (key, run) { Object.defineProperty(proto, key, { configurable: true, enumerable: true, writable: true, value: run }); };
    var read = function (key, get) { Object.defineProperty(proto, key, { configurable: true, enumerable: true, get: get }); };
    add('checkValidity', function () { return validate(this, false); });
    add('reportValidity', function () { return validate(this, true); });
    if (name === 'HTMLFormElement') return;
    add('setCustomValidity', function (message) {
      if (arguments.length === 0) throw new TypeError("Failed to execute 'setCustomValidity' on '" + name + "': 1 argument required, but only 0 present.");
      this.__celerisSetMessage(String(message));
    });
    read('willValidate', function () { return this.__celerisFaults() >= CHECKED; });
    read('validationMessage', function () { return this.__celerisValidationMessage(); });
    read('validity', function () {
      var state = stateOf.get(this);
      if (!state) {
        state = Object.create(ValidityState.prototype);
        ownerOf.set(state, this);
        stateOf.set(this, state);
      }
      return state;
    });
  });

  // element.click(): a click event, then what a click from the pointer does: a link is followed, a
  // submit button submits, a label clicks its control. Nothing of that when the click was prevented.
  elementProto.click = function () {
    if (isDisabled(this) || this.__celerisClicking) return;
    var target = this;
    var event;
    var user = fromUser;
    fromUser = false;
    this.__celerisClicking = true;
    try {
      event = clickOn(this, function () { return mouseEvent('click', target, 0, 0, 0, 0, true); });
    } finally {
      this.__celerisClicking = false;
      fromUser = user;
    }
    if (event.defaultPrevented) return;
    var control = activatable(this);
    if (!control || isDisabled(control)) return;
    if (control.tagName === 'A') {
      var href = new URL(control.getAttribute('href'), document.baseURI).href;
      if (opensNewTab(control.getAttribute('target'))) __celeris_open_tab(href, false);
      else location.assign(href);
    } else if (control.tagName === 'LABEL') {
      var named = control.getAttribute('for');
      var labelled = named === null ? control.querySelector('button,input,select,textarea') : document.getElementById(named);
      if (labelled && labelled !== this) labelled.click();
    } else if (control.tagName === 'BUTTON' ? !/^(button|reset)$/i.test(control.getAttribute('type') || '') : /^(submit|image)$/.test(control.type)) {
      if (control.form) control.form.requestSubmit(control);
    }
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
    if (element.tagName === 'INPUT') return element.__celerisTyped;
    return element.tagName === 'TEXTAREA' ? element.value || '' : element.textContent || '';
  }

  function setValue(element, value) {
    // Half-typed text such as `-` in a number field is kept, though a page reads no value from it.
    if (element.tagName === 'INPUT') element.__celerisTyped = value;
    else if (element.tagName === 'TEXTAREA') nativeSet(element, 'value', value);
    else element.textContent = value;
  }

  function fireInput(target, data, inputType, isComposing) {
    target.dispatchEvent(new InputEvent('input', { bubbles: true, composed: true, cancelable: false, data: data, inputType: inputType, isComposing: isComposing }));
  }

  // beforeinput: cancelable, sent before the edit. Returns false when the page prevented it.
  function beforeInput(target, inputType, data) {
    var event = new InputEvent('beforeinput', { bubbles: true, composed: true, cancelable: true, data: data, inputType: inputType, isComposing: false });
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
    var list = Array.prototype.filter.call(document.__celerisEvery('*'), tabbable);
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
      bubbles: true, composed: true, cancelable: true, key: key, code: code,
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
    select.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
    select.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
  };
  window.__celeris_key = function (type, key, code, mods) {
    if (key !== 'Escape') { window.__celeris_user_active = true; window.__celeris_active_at = performance.now(); }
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
        ended.target.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, composed: true, cancelable: false, data: '' }));
      } else if (key === 'Enter') {
        if (tag === 'A' && target.hasAttribute('href')) __celeris_key_activate = idOf(target);
        else if (isButton) __celeris_key_activate = idOf(target);
        else if (tag === 'INPUT' && isTextField(target)) __celeris_key_submit = idOf(target);
        else if (tag === 'TEXTAREA') insertText(target, '\n', 'insertLineBreak');
        else if (isTextField(target)) insertParagraph(target);
      } else if (isRange(target) && /^(Arrow|Home|End|Page)/.test(key)) {
        var limits = rangeLimits(target);
        var step = (limits.step || (limits.max - limits.min) / 100) * (key.indexOf('Page') === 0 ? 10 : 1);
        var up = key === 'ArrowRight' || key === 'ArrowUp' || key === 'PageUp';
        var next2 = key === 'Home' ? limits.min : key === 'End' ? limits.max : rangeValue(target) + (up ? step : -step);
        __celeris_key_prevented = true;
        if (setRange(target, next2)) target.dispatchEvent(new Event('change', { bubbles: true }));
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
    target.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, composed: true, cancelable: false, data: '' }));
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
    state.target.dispatchEvent(new CompositionEvent(phase === 'end' ? 'compositionend' : 'compositionupdate', { bubbles: true, composed: true, cancelable: false, data: data }));
    if (isTextField(state.target)) {
      setValue(state.target, state.base + data);
      var end = (state.base + data).length;
      setCaret(state.target, end, end);
      fireInput(state.target, data, 'insertCompositionText', phase !== 'end');
    }
    publish();
  };

  Object.defineProperty(window.ShadowRoot.prototype, 'activeElement', {
    configurable: true, enumerable: true,
    get: function () {
      var seen = focused && window.__celeris_seen_from(focused, this);
      return seen && seen.getRootNode() === this ? seen : null;
    },
  });
  Object.defineProperty(document, 'activeElement', {
    configurable: true,
    get: function () { return focused ? window.__celeris_seen_from(focused, document) : document.body; },
  });
})();
