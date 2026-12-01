// Pointer events for the page's clicks. The host calls `__celeris_click(node)`
// for the DOM node under the pointer: mousedown, mouseup and click bubble from
// it, and when no listener prevents the click, its default action runs (a link
// navigates to its href, resolved against this document's address, which in a
// frame is the frame's own). The result is left in two globals for the host.
(function () {
  function linkOf(element) {
    var node = element;
    while (node && node.nodeType === 1) {
      if (node.tagName === 'A' && node.getAttribute('href') !== null) return node;
      node = node.parentNode;
    }
    return null;
  }

  function labelOf(element) {
    var node = element;
    while (node && node.nodeType === 1) {
      if (node.tagName === 'LABEL') return node;
      node = node.parentNode;
    }
    return null;
  }

  // A click on a label acts on its control: a checkbox flips, a radio is set.
  function toggleLabelled(label) {
    var id = label.getAttribute('for');
    var control = id !== null ? document.getElementById(id) : label.querySelector('input');
    if (!control || control.tagName !== 'INPUT') return;
    var type = (control.getAttribute('type') || 'text').toLowerCase();
    if (type === 'checkbox') control.checked = !control.checked;
    else if (type === 'radio') control.checked = true;
    else return;
    control.dispatchEvent(new Event('input', { bubbles: true }));
    control.dispatchEvent(new Event('change', { bubbles: true }));
  }

  window.__celeris_click = function (node) {
    var target = document.__celeris_wrap(node);
    if (!target) {
      __celeris_click_prevented = false;
      __celeris_click_navigate = '';
      return;
    }
    target.dispatchEvent(new Event('mousedown', { bubbles: true, cancelable: true }));
    target.dispatchEvent(new Event('mouseup', { bubbles: true, cancelable: true }));
    var click = new Event('click', { bubbles: true, cancelable: true });
    target.dispatchEvent(click);
    var navigate = '';
    if (!click.defaultPrevented) {
      var label = labelOf(target);
      if (label) toggleLabelled(label);
      var link = linkOf(target);
      if (link) navigate = new URL(link.getAttribute('href'), location.href).href;
    }
    __celeris_click_prevented = click.defaultPrevented;
    __celeris_click_navigate = navigate;
  };
})();
