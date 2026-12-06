// Pointer input for the page's clicks. The host calls `__celeris_click(node, x, y)`
// for the DOM node under the pointer. It dispatches pointerdown, mousedown (which
// moves focus to the nearest focusable element unless prevented), pointerup,
// mouseup and click, each bubbling from that node with its coordinates. A click
// that no listener prevents leaves a link's address in `__celeris_click_navigate`;
// the host then runs the default action of form controls (checkboxes, radios,
// submit buttons and labels). Disabled form controls get no pointer events.
(function () {
  var FORM_CONTROLS = ['BUTTON', 'INPUT', 'SELECT', 'TEXTAREA', 'OPTION'];
  var focused = null;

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
    return editable === 'true' || editable === '';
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

  function fire(target, type, bubbles) {
    var event = new Event(type, { bubbles: bubbles, cancelable: false });
    target.dispatchEvent(event);
  }

  // Moves focus to `element` (or away from the focused element when null), firing
  // blur and focusout on the old one, then focus and focusin on the new one.
  function setFocus(element) {
    if (element === focused) return;
    var previous = focused;
    focused = element;
    if (previous) {
      fire(previous, 'blur', false);
      fire(previous, 'focusout', true);
    }
    if (element) {
      fire(element, 'focus', false);
      fire(element, 'focusin', true);
    }
  }

  function pointerEvent(type, target, x, y, buttons, detail) {
    var init = {
      bubbles: true, cancelable: true,
      clientX: x, clientY: y, pageX: x, pageY: y, screenX: x, screenY: y,
      button: 0, buttons: buttons, detail: detail, view: window,
      pointerId: 1, pointerType: 'mouse', isPrimary: true,
    };
    var event = new PointerEvent(type, init);
    target.dispatchEvent(event);
    return event;
  }

  function mouseEvent(type, target, x, y, buttons, detail) {
    var event = new MouseEvent(type, {
      bubbles: true, cancelable: true,
      clientX: x, clientY: y, pageX: x, pageY: y, screenX: x, screenY: y,
      button: 0, buttons: buttons, detail: detail, view: window,
    });
    target.dispatchEvent(event);
    return event;
  }

  window.__celeris_click = function (node, x, y) {
    __celeris_click_prevented = false;
    __celeris_click_navigate = '';
    var target = document.__celeris_wrap(node);
    if (!target || isDisabled(target)) return;
    pointerEvent('pointerdown', target, x, y, 1, 1);
    var pressed = mouseEvent('mousedown', target, x, y, 1, 1);
    if (!pressed.defaultPrevented) setFocus(focusTargetOf(target));
    pointerEvent('pointerup', target, x, y, 0, 1);
    mouseEvent('mouseup', target, x, y, 0, 1);
    var click = mouseEvent('click', target, x, y, 0, 1);
    __celeris_click_prevented = click.defaultPrevented;
    if (!click.defaultPrevented) {
      var link = linkOf(target);
      if (link) __celeris_click_navigate = new URL(link.getAttribute('href'), location.href).href;
    }
  };

  // Element focus, which the page can call too.
  var elementProto = window.Element.prototype;
  elementProto.focus = function () {
    var target = isFocusable(this) ? this : null;
    setFocus(target);
  };
  elementProto.blur = function () {
    if (focused === this) setFocus(null);
  };
  Object.defineProperty(document, 'activeElement', {
    configurable: true,
    get: function () { return focused || document.body; },
  });
})();
