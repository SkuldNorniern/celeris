// document.write, writeln, open and close.
//
// The host runs a page's scripts once its whole markup is read, so what a script writes goes in
// right behind it. Tags may be spread over several calls: what is written stays held, and is read
// anew with the next piece, until every element that needs an end tag has it. Scripts among it run
// before the page's next one (`__celeris_next_written`).
(function () {
  'use strict';
  var noEnd = /^(area|base|br|col|embed|hr|img|input|link|meta|param|source|track|wbr|p|li|dt|dd|tr|td|th|tbody|thead|tfoot|option|optgroup|colgroup|caption|rp|rt|html|head|body)$/;
  var textOnly = /^(script|style|textarea|title|iframe|noframes|xmp)$/;

  // Whether `html` ends outside of any tag and leaves no element open.
  function isWhole(html) {
    var open = [], at = 0;
    while ((at = html.indexOf('<', at)) >= 0) {
      if (html.substr(at, 4) === '<!--') {
        at = html.indexOf('-->', at + 4);
        if (at < 0) return false;
        continue;
      }
      var tag = /^<(\/?)([a-z][^\s\/>]*)(?:"[^"]*"|'[^']*'|[^"'>])*>/i.exec(html.slice(at, at + 20000));
      if (!tag) {
        if (/^<(\/?[a-z]|!|\?|$)/i.test(html.substr(at, 3)) && html.indexOf('>', at) < 0) return false;
        at++;
        continue;
      }
      var name = tag[2].toLowerCase();
      at += tag[0].length;
      if (tag[1]) {
        var last = open.lastIndexOf(name);
        if (last >= 0) open.length = last;
      } else if (textOnly.test(name)) {
        var end = html.toLowerCase().indexOf('</' + name, at);
        if (end < 0) return false;
        at = html.indexOf('>', end);
        if (at < 0) return false;
      } else if (!noEnd.test(name) && !/\/>$/.test(tag[0])) {
        open.push(name);
      }
    }
    return open.length === 0;
  }

  var scripts = [];
  window.__celeris_next_written = function () {
    if (held) release();
    var script = scripts.shift();
    return script ? script.__celeris_node() : 0;
  };

  // What the running script wrote: the element it goes behind, the text not whole yet, and the
  // nodes that text made so far.
  var held = null, place = null;
  function release() {
    held.nodes.forEach(function (node) {
      if (node.nodeType !== 1) return;
      if (node.tagName === 'SCRIPT') scripts.push(node);
      else scripts.push.apply(scripts, Array.from(node.__celerisEvery('script')));
    });
    held = null;
  }

  function writeBehind(script, text) {
    if (!place || place.script !== script || !place.last.parentNode) place = { script: script, last: script };
    if (held && held.script !== script) release();
    if (!held) held = { script: script, text: '', nodes: [] };
    held.nodes.forEach(function (node) { if (node.parentNode) node.parentNode.removeChild(node); });
    held.text += text;
    var parent = place.last.parentNode, before = place.last.nextSibling;
    if (parent.tagName === 'HEAD' && !/^\s*(<!--[\s\S]*?-->\s*)*<(script|style|link|meta|title|base|noscript|template)\b/i.test(held.text)) {
      // What does not belong in a head opens the body.
      parent = document.body || parent;
      before = parent.firstChild;
    }
    var holder = document.createElement(parent.tagName === 'HEAD' ? 'div' : parent.tagName);
    holder.innerHTML = held.text;
    held.nodes = Array.prototype.slice.call(holder.childNodes);
    held.nodes.forEach(function (node) { parent.insertBefore(node, before); });
    if (!isWhole(held.text)) return;
    if (held.nodes.length) place.last = held.nodes[held.nodes.length - 1];
    release();
  }

  // A document written anew: `text` is all of it so far.
  var opened = new WeakMap();
  function clear(target) {
    if (target === document) target = document.documentElement;
    while (target.firstChild) target.removeChild(target.firstChild);
  }
  function replace(target) {
    var made = document.__celerisParseDocument(opened.get(target));
    var from = made, to = target;
    if (target === document) {
      // The page keeps its root element, which takes on what the new one has.
      from = made.documentElement;
      to = document.documentElement;
      to.getAttributeNames().forEach(function (name) { to.removeAttribute(name); });
      from.getAttributeNames().forEach(function (name) { to.setAttribute(name, from.getAttribute(name)); });
    }
    clear(target);
    while (from.firstChild) to.appendChild(target === document ? document.adoptNode(from.firstChild) : from.firstChild);
    if (target === document) Array.prototype.forEach.call(document.querySelectorAll('script'), function (script) { document.__celerisStartable(script); });
  }

  function writeTo(target, parts, end) {
    var text = Array.prototype.map.call(parts, String).join('') + end;
    if (target === document && !opened.has(document)) {
      var script = document.currentScript;
      if (document.readyState === 'loading') {
        if (script && script.parentNode) writeBehind(script, text);
        else if (document.body) document.body.insertAdjacentHTML('beforeend', text);
        return;
      }
      // A script that came later has no place in the markup to write to.
      if (script) {
        console.warn("Failed to execute 'write' on 'Document': It isn't possible to write into a document from an asynchronously-loaded external script unless it is explicitly opened.");
        return;
      }
    }
    if (!opened.has(target)) opened.set(target, '');
    opened.set(target, opened.get(target) + text);
    if (isWhole(opened.get(target))) replace(target);
  }

  var proto = window.Document.prototype;
  [proto, document].forEach(function (holder) {
    function define(name, value) { Object.defineProperty(holder, name, { value: value, writable: true, enumerable: true, configurable: true }); }
    define('write', function write() { writeTo(this, arguments, ''); });
    define('writeln', function writeln() { writeTo(this, arguments, '\n'); });
    define('open', function open(url) {
      if (arguments.length > 2) return window.open.apply(window, arguments);
      if (this === document && document.readyState === 'loading') return this;
      opened.set(this, '');
      clear(this);
      return this;
    });
    define('close', function close() {
      if (!opened.has(this)) return;
      if (!isWhole(opened.get(this)) || !this.body) replace(this);
      opened.delete(this);
    });
  });
})();
