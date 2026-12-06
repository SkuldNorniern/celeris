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

  function pointerEvent(type, target, x, y, buttons, detail, bubbles) {
    var event = new PointerEvent(type, {
      bubbles: bubbles, cancelable: bubbles,
      clientX: x, clientY: y, pageX: x, pageY: y, screenX: x, screenY: y,
      button: 0, buttons: buttons, detail: detail, view: window,
      pointerId: 1, pointerType: 'mouse', isPrimary: true,
    });
    target.dispatchEvent(event);
    return event;
  }

  function mouseEvent(type, target, x, y, buttons, detail, bubbles) {
    var event = new MouseEvent(type, {
      bubbles: bubbles, cancelable: bubbles,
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
    pressed = target;
    publish();
    pointerEvent('pointerdown', target, x, y, 1, 1, true);
    var pressedMouse = mouseEvent('mousedown', target, x, y, 1, 1, true);
    if (!pressedMouse.defaultPrevented) setFocus(focusTargetOf(target));
    pointerEvent('pointerup', target, x, y, 0, 1, true);
    mouseEvent('mouseup', target, x, y, 0, 1, true);
    var click = mouseEvent('click', target, x, y, 0, 1, true);
    pressed = null;
    publish();
    __celeris_click_prevented = click.defaultPrevented;
    if (!click.defaultPrevented) {
      var link = linkOf(target);
      if (link) __celeris_click_navigate = new URL(link.getAttribute('href'), location.href).href;
    }
  };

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
      bubbles: true, cancelable: true, clientX: x, clientY: y,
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
  elementProto.blur = function () {
    if (focused === this) setFocus(null);
  };
  Object.defineProperty(document, 'activeElement', {
    configurable: true,
    get: function () { return focused || document.body; },
  });
})();
