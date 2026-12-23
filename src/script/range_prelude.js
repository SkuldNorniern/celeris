// Ranges and selections: Range (boundary points that follow the tree as it changes), the one
// Selection of the document, and the selectionchange event. Mutations report to the live ranges
// through __celeris_range_* (see web_prelude's wrapped DOM methods).
(function () {
  // Text nodes get the host id method the elements have (the pointer and selection helpers use it).
  if (window.Node && typeof Element.prototype.__celeris_node === 'function' && typeof window.Node.prototype.__celeris_node !== 'function') {
    Object.defineProperty(window.Node.prototype, '__celeris_node', { configurable: true, writable: true, value: Element.prototype.__celeris_node });
  }
  var live = [];
  var selectionRange = null;
  var selectionKind = 'None';

  function isCharacterData(node) {
    return node.nodeType === 3 || node.nodeType === 4 || node.nodeType === 8;
  }

  function lengthOf(node) {
    return isCharacterData(node) ? node.data.length : node.childNodes.length;
  }

  function indexIn(node) {
    var parent = node.parentNode;
    if (!parent) return -1;
    var kids = parent.childNodes;
    for (var i = 0; i < kids.length; i++) if (kids[i] === node) return i;
    return -1;
  }

  function ancestorsOf(node) {
    var chain = [];
    for (var n = node; n; n = n.parentNode) chain.push(n);
    return chain;
  }

  // Compares two boundary points: -1 before, 0 equal, 1 after (per the DOM's rules).
  function compare(a, b) {
    if (a.node === b.node) return a.offset === b.offset ? 0 : (a.offset < b.offset ? -1 : 1);
    var chainA = ancestorsOf(a.node);
    var chainB = ancestorsOf(b.node);
    var i = chainA.length - 1;
    var j = chainB.length - 1;
    while (i >= 0 && j >= 0 && chainA[i] === chainB[j]) { i--; j--; }
    // chainA[i+1] and chainB[j+1] are the children of the common ancestor on each side.
    if (i < 0) {
      // a's node contains b's node: a is before b unless its offset is past the child holding b.
      var childOfA = chainB[j];
      var idx = indexIn(childOfA);
      return a.offset <= idx ? -1 : 1;
    }
    if (j < 0) {
      var childOfB = chainA[i];
      var jdx = indexIn(childOfB);
      return b.offset <= jdx ? 1 : -1;
    }
    var left = indexIn(chainA[i]);
    var right = indexIn(chainB[j]);
    return left < right ? -1 : 1;
  }

  function point(node, offset) { return { node: node, offset: offset }; }
  function copy(p) { return point(p.node, p.offset); }

  function checkOffset(node, offset) {
    if (node.nodeType === 10) throw new DOMException("Failed to set a boundary point: the node is a DocumentType", 'InvalidNodeTypeError');
    if (offset < 0 || offset > lengthOf(node)) throw new DOMException("Failed to set a boundary point: the offset " + offset + " is out of range", 'IndexSizeError');
  }

  function Range() {
    this.__start = point(document, 0);
    this.__end = point(document, 0);
    live.push(this);
  }
  window.Range = Range;
  Range.START_TO_START = 0;
  Range.START_TO_END = 1;
  Range.END_TO_END = 2;
  Range.END_TO_START = 3;

  Object.defineProperty(Range.prototype, 'startContainer', { get: function () { return this.__start.node; } });
  Object.defineProperty(Range.prototype, 'startOffset', { get: function () { return this.__start.offset; } });
  Object.defineProperty(Range.prototype, 'endContainer', { get: function () { return this.__end.node; } });
  Object.defineProperty(Range.prototype, 'endOffset', { get: function () { return this.__end.offset; } });
  Object.defineProperty(Range.prototype, 'collapsed', { get: function () { return compare(this.__start, this.__end) === 0; } });
  Object.defineProperty(Range.prototype, 'commonAncestorContainer', {
    get: function () {
      var chain = ancestorsOf(this.__start.node);
      for (var n = this.__end.node; n; n = n.parentNode) if (chain.indexOf(n) >= 0) return n;
      return null;
    }
  });

  Range.prototype.setStart = function (node, offset) {
    checkOffset(node, offset);
    this.__start = point(node, offset);
    if (compare(this.__start, this.__end) > 0) this.__end = copy(this.__start);
  };
  Range.prototype.setEnd = function (node, offset) {
    checkOffset(node, offset);
    this.__end = point(node, offset);
    if (compare(this.__end, this.__start) < 0) this.__start = copy(this.__end);
  };
  function parentPoint(node) {
    var parent = node.parentNode;
    if (!parent) throw new DOMException("Failed to set a boundary point: the node has no parent", 'InvalidNodeTypeError');
    return point(parent, indexIn(node));
  }
  Range.prototype.setStartBefore = function (node) { var p = parentPoint(node); this.setStart(p.node, p.offset); };
  Range.prototype.setStartAfter = function (node) { var p = parentPoint(node); this.setStart(p.node, p.offset + 1); };
  Range.prototype.setEndBefore = function (node) { var p = parentPoint(node); this.setEnd(p.node, p.offset); };
  Range.prototype.setEndAfter = function (node) { var p = parentPoint(node); this.setEnd(p.node, p.offset + 1); };
  Range.prototype.collapse = function (toStart) {
    if (toStart) this.__end = copy(this.__start); else this.__start = copy(this.__end);
  };
  Range.prototype.selectNode = function (node) {
    var p = parentPoint(node);
    this.__start = point(p.node, p.offset);
    this.__end = point(p.node, p.offset + 1);
  };
  Range.prototype.selectNodeContents = function (node) {
    this.__start = point(node, 0);
    this.__end = point(node, lengthOf(node));
  };
  Range.prototype.cloneRange = function () {
    var r = new Range();
    r.__start = copy(this.__start);
    r.__end = copy(this.__end);
    return r;
  };
  Range.prototype.detach = function () {};
  Range.prototype.isPointInRange = function (node, offset) {
    var p = point(node, offset);
    return compare(p, this.__start) >= 0 && compare(p, this.__end) <= 0;
  };
  Range.prototype.comparePoint = function (node, offset) {
    var p = point(node, offset);
    if (compare(p, this.__start) < 0) return -1;
    if (compare(p, this.__end) > 0) return 1;
    return 0;
  };
  Range.prototype.intersectsNode = function (node) {
    var parent = node.parentNode;
    if (!parent) return true;
    var idx = indexIn(node);
    return compare(point(parent, idx), this.__end) < 0 && compare(point(parent, idx + 1), this.__start) > 0;
  };
  Range.prototype.compareBoundaryPoints = function (how, source) {
    // START_TO_START, START_TO_END, END_TO_END, END_TO_START: this point against source's point.
    var pairs = [
      [this.__start, source.__start],
      [this.__end, source.__start],
      [this.__end, source.__end],
      [this.__start, source.__end]
    ];
    var pair = pairs[how];
    if (!pair) throw new DOMException("Failed to execute 'compareBoundaryPoints' on 'Range': The comparison method provided is invalid.", 'NotSupportedError');
    return compare(pair[0], pair[1]);
  };

  // Which nodes lie inside, partly inside or outside the range, judged by their boundary points.
  function before(node) { var p = parentPoint(node); return p; }
  function after(node) { var p = parentPoint(node); return point(p.node, p.offset + 1); }
  function contained(node, range) {
    return compare(before(node), range.__start) >= 0 && compare(after(node), range.__end) <= 0;
  }
  function intersects(node, range) {
    return compare(before(node), range.__end) < 0 && compare(after(node), range.__start) > 0;
  }

  function textPart(node, range) {
    var from = node === range.__start.node ? range.__start.offset : 0;
    var to = node === range.__end.node ? range.__end.offset : node.data.length;
    return { from: from, to: to };
  }

  function cloneInto(container, range, out) {
    var kids = Array.prototype.slice.call(container.childNodes);
    for (var i = 0; i < kids.length; i++) {
      var child = kids[i];
      if (!intersects(child, range)) continue;
      if (contained(child, range)) {
        out.appendChild(child.cloneNode(true));
      } else if (child.nodeType === 3) {
        var part = textPart(child, range);
        out.appendChild(document.createTextNode(child.data.slice(part.from, part.to)));
      } else if (child.nodeType === 1) {
        var copy = child.cloneNode(false);
        cloneInto(child, range, copy);
        out.appendChild(copy);
      }
    }
  }

  function deleteIn(container, range) {
    var kids = Array.prototype.slice.call(container.childNodes);
    for (var i = 0; i < kids.length; i++) {
      var child = kids[i];
      if (!intersects(child, range)) continue;
      if (contained(child, range)) {
        container.removeChild(child);
      } else if (child.nodeType === 3) {
        var part = textPart(child, range);
        child.data = child.data.slice(0, part.from) + child.data.slice(part.to);
      } else if (child.nodeType === 1) {
        deleteIn(child, range);
      }
    }
  }

  Range.prototype.cloneContents = function () {
    var frag = document.createDocumentFragment();
    if (this.collapsed) return frag;
    var common = this.commonAncestorContainer;
    if (common.nodeType === 3) {
      var part = textPart(common, this);
      frag.appendChild(document.createTextNode(common.data.slice(part.from, part.to)));
      return frag;
    }
    cloneInto(common, this, frag);
    return frag;
  };
  Range.prototype.deleteContents = function () {
    if (this.collapsed) return;
    var common = this.commonAncestorContainer;
    var start = copy(this.__start);
    if (common.nodeType === 3) {
      var part = textPart(common, this);
      common.data = common.data.slice(0, part.from) + common.data.slice(part.to);
    } else {
      deleteIn(common, this);
    }
    this.__start = start;
    this.__end = copy(start);
  };
  Range.prototype.extractContents = function () {
    var frag = this.cloneContents();
    this.deleteContents();
    return frag;
  };
  Range.prototype.insertNode = function (node) {
    var start = copy(this.__start);
    if (start.node.nodeType === 3) {
      var text = start.node;
      var tail = text.splitText(start.offset);
      text.parentNode.insertBefore(node, tail);
    } else {
      var ref = start.node.childNodes[start.offset] || null;
      start.node.insertBefore(node, ref);
    }
    if (this.__end.node === start.node && start.node.nodeType !== 3) this.__end.offset += 1;
  };
  Range.prototype.surroundContents = function (wrapper) {
    var frag = this.extractContents();
    while (wrapper.firstChild) wrapper.removeChild(wrapper.firstChild);
    wrapper.appendChild(frag);
    this.insertNode(wrapper);
    this.selectNode(wrapper);
  };
  var BLOCK_TAGS = ['address','article','aside','blockquote','dd','div','dl','dt','fieldset','figcaption','figure','footer','form','h1','h2','h3','h4','h5','h6','header','hr','li','main','nav','ol','p','pre','section','table','tr','ul'];
  Range.prototype.toString = function () {
    if (this.collapsed) return '';
    var out = '';
    var common = this.commonAncestorContainer;
    if (common.nodeType === 3) return common.data.slice(textPart(common, this).from, textPart(common, this).to);
    var breakLine = function () {
      if (out.length && out.charAt(out.length - 1) !== '\n') out += '\n';
    };
    var walk = function (node) {
      var kids = node.childNodes;
      for (var i = 0; i < kids.length; i++) {
        var child = kids[i];
        if (!intersects(child, this)) continue;
        if (child.nodeType === 3) {
          var part = textPart(child, this);
          out += child.data.slice(part.from, part.to);
        } else if (child.nodeType === 1) {
          var tag = String(child.tagName || '').toLowerCase();
          if (tag === 'br') { out += '\n'; continue; }
          var block = BLOCK_TAGS.indexOf(tag) !== -1;
          if (block) breakLine();
          walk(child);
          if (block) breakLine();
        }
      }
    }.bind(this);
    walk(common);
    return out;
  };
  Range.prototype.getBoundingClientRect = function () {
    var rects = this.getClientRects();
    if (!rects.length) return { x: 0, y: 0, top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0 };
    var left = Infinity, top = Infinity, right = -Infinity, bottom = -Infinity;
    for (var i = 0; i < rects.length; i++) {
      left = Math.min(left, rects[i].left); top = Math.min(top, rects[i].top);
      right = Math.max(right, rects[i].right); bottom = Math.max(bottom, rects[i].bottom);
    }
    return { x: left, y: top, left: left, top: top, right: right, bottom: bottom, width: right - left, height: bottom - top };
  };
  Range.prototype.getClientRects = function () {
    // Approximate: the boxes of the elements the range covers, from the layout.
    var out = [];
    var common = this.commonAncestorContainer;
    var nodes = common.nodeType === 1 ? common.getElementsByTagName('*') : [];
    for (var i = 0; i < nodes.length; i++) {
      if (intersects(nodes[i], this)) out.push(nodes[i].getBoundingClientRect());
    }
    if (!out.length && common.nodeType === 1) out.push(common.getBoundingClientRect());
    return out;
  };
  Range.prototype.createContextualFragment = function (html) {
    var holder = document.createElement('div');
    holder.innerHTML = html;
    var frag = document.createDocumentFragment();
    while (holder.firstChild) frag.appendChild(holder.firstChild);
    return frag;
  };

  // Mutations report here: a removed child moves the boundary points inside it to its place,
  // an inserted child pushes the points after it along.
  window.__celeris_range_removed = function (parent, index, child) {
    for (var i = 0; i < live.length; i++) {
      var r = live[i];
      adjustRemoved(r, '__start', parent, index, child);
      adjustRemoved(r, '__end', parent, index, child);
    }
  };
  function adjustRemoved(r, key, parent, index, child) {
    var p = r[key];
    if (p.node === child || (p.node && containsNode(child, p.node))) {
      r[key] = point(parent, index);
    } else if (p.node === parent && p.offset > index) {
      p.offset -= 1;
    }
  }
  function containsNode(ancestor, node) {
    for (var n = node.parentNode; n; n = n.parentNode) if (n === ancestor) return true;
    return false;
  }
  window.__celeris_range_inserted = function (parent, index, count) {
    for (var i = 0; i < live.length; i++) {
      var r = live[i];
      if (r.__start.node === parent && r.__start.offset > index) r.__start.offset += count;
      if (r.__end.node === parent && r.__end.offset > index) r.__end.offset += count;
    }
  };
  // Character data changed: boundary points past the new end move to it.
  window.__celeris_range_data_changed = function (node) {
    var length = node.data.length;
    for (var i = 0; i < live.length; i++) {
      var r = live[i];
      if (r.__start.node === node && r.__start.offset > length) r.__start.offset = length;
      if (r.__end.node === node && r.__end.offset > length) r.__end.offset = length;
    }
  };
  // All children were replaced: points inside the old children go to the parent's start.
  window.__celeris_range_children_replaced = function (parent) {
    for (var i = 0; i < live.length; i++) {
      var r = live[i];
      ['__start', '__end'].forEach(function (key) {
        var p = r[key];
        if (p.node !== parent && containsNode(parent, p.node)) r[key] = point(parent, 0);
        else if (p.node === parent && p.offset > parent.childNodes.length) r[key] = point(parent, parent.childNodes.length);
      });
    }
  };

  document.createRange = function () { return new Range(); };

  // ---- Selection ----------------------------------------------------------------------------
  var pendingChange = false;
  function notifySelectionChange() {
    if (pendingChange) return;
    pendingChange = true;
    Promise.resolve().then(function () {
      pendingChange = false;
      document.dispatchEvent(new Event('selectionchange', { bubbles: false, cancelable: false }));
    });
  }
  function Selection() {}
  window.Selection = Selection;
  var selection = new Selection();
  function updateKind() {
    if (!selectionRange) selectionKind = 'None';
    else selectionKind = selectionRange.collapsed ? 'Caret' : 'Range';
  }
  Object.defineProperty(Selection.prototype, 'rangeCount', { get: function () { return selectionRange ? 1 : 0; } });
  Object.defineProperty(Selection.prototype, 'type', { get: function () { updateKind(); return selectionKind; } });
  Object.defineProperty(Selection.prototype, 'isCollapsed', { get: function () { return !selectionRange || selectionRange.collapsed; } });
  Object.defineProperty(Selection.prototype, 'anchorNode', { get: function () { return selectionRange ? selectionRange.startContainer : null; } });
  Object.defineProperty(Selection.prototype, 'anchorOffset', { get: function () { return selectionRange ? selectionRange.startOffset : 0; } });
  Object.defineProperty(Selection.prototype, 'focusNode', { get: function () { return selectionRange ? selectionRange.endContainer : null; } });
  Object.defineProperty(Selection.prototype, 'focusOffset', { get: function () { return selectionRange ? selectionRange.endOffset : 0; } });
  Selection.prototype.getRangeAt = function (index) {
    if (index !== 0 || !selectionRange) throw new DOMException("Failed to execute 'getRangeAt' on 'Selection': 0 is not a valid index.", 'IndexSizeError');
    return selectionRange;
  };
  Selection.prototype.addRange = function (range) {
    if (selectionRange) return;
    selectionRange = range;
    notifySelectionChange();
  };
  Selection.prototype.removeRange = function (range) {
    if (selectionRange === range) { selectionRange = null; notifySelectionChange(); }
  };
  Selection.prototype.removeAllRanges = function () {
    if (selectionRange) { selectionRange = null; notifySelectionChange(); }
  };
  Selection.prototype.empty = Selection.prototype.removeAllRanges;
  Selection.prototype.collapse = function (node, offset) {
    if (node === null || node === undefined) { this.removeAllRanges(); return; }
    var r = new Range();
    r.setStart(node, offset === undefined ? 0 : offset);
    r.collapse(true);
    selectionRange = r;
    notifySelectionChange();
  };
  Selection.prototype.setPosition = Selection.prototype.collapse;
  Selection.prototype.collapseToStart = function () { if (selectionRange) { selectionRange.collapse(true); notifySelectionChange(); } };
  Selection.prototype.collapseToEnd = function () { if (selectionRange) { selectionRange.collapse(false); notifySelectionChange(); } };
  Selection.prototype.extend = function (node, offset) {
    if (!selectionRange) return;
    var anchor = point(selectionRange.startContainer, selectionRange.startOffset);
    var r = new Range();
    var focus = point(node, offset === undefined ? 0 : offset);
    if (compare(focus, anchor) < 0) { r.__start = focus; r.__end = anchor; } else { r.__start = anchor; r.__end = focus; }
    selectionRange = r;
    notifySelectionChange();
  };
  Selection.prototype.setBaseAndExtent = function (anchorNode, anchorOffset, focusNode, focusOffset) {
    var r = new Range();
    var a = point(anchorNode, anchorOffset);
    var f = point(focusNode, focusOffset);
    if (compare(f, a) < 0) { r.__start = f; r.__end = a; } else { r.__start = a; r.__end = f; }
    selectionRange = r;
    notifySelectionChange();
  };
  Selection.prototype.selectAllChildren = function (node) {
    var r = new Range();
    r.selectNodeContents(node);
    selectionRange = r;
    notifySelectionChange();
  };
  Selection.prototype.deleteFromDocument = function () {
    if (selectionRange) selectionRange.deleteContents();
  };
  Selection.prototype.containsNode = function (node) {
    if (!selectionRange) return false;
    return selectionRange.intersectsNode(node);
  };
  Selection.prototype.toString = function () { return selectionRange ? selectionRange.toString() : ''; };

  function getSelection() { return selection; }
  window.getSelection = getSelection;
  document.getSelection = getSelection;

  // Internal: the editing code reads and moves the caret through these.
  window.__celeris_selection_range = function () { return selectionRange; };
  window.__celeris_set_selection_range = function (range) {
    if (range === null) { selectionRange = null; } else { selectionRange = range; }
    notifySelectionChange();
  };
  window.__celeris_caret = function (node, offset) {
    var r = new Range();
    r.setStart(node, offset);
    r.collapse(true);
    selectionRange = r;
    notifySelectionChange();
  };
})();
