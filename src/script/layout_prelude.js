// What the page learns from the layout: element geometry, scrolling of boxes, the scroll and
// resize events, ResizeObserver and IntersectionObserver. The host calls __celeris_layout_changed
// after a layout or a scroll; the observers then compare what they reported last with what is there.
(function () {
  var proto = window.Element.prototype;
  function define(name, get, set) {
    Object.defineProperty(proto, name, { get: get, set: set, configurable: true, enumerable: true });
  }
  function box(element) { return element.getBoundingClientRect(); }
  function rootOf(element) { return element === document.documentElement; }
  function pageHeight() { return Number(document.__celerisScroll(3, 0, 0).split(',')[2]) || 0; }
  // [scrollTop, content height, visible height] of an overflow container, or null.
  function scroller(element) {
    var parts = element.__celerisScrollBox();
    return parts ? parts.split(',').map(Number) : null;
  }

  // ---- Element geometry -----------------------------------------------------
  // The widths of an element's borders and padding.
  var TOP = 0, RIGHT = 1, BOTTOM = 2, LEFT = 3, PADDING = 4;
  function edges(element) { return element.__celerisEdges().split(',').map(Number); }
  define('offsetParent', function () {
    if (!this.__celerisHasBox() || rootOf(this) || this === document.body) return null;
    if (getComputedStyle(this).getPropertyValue('position') === 'fixed') return null;
    for (var node = this.parentElement; node && node !== document.body; node = node.parentElement) {
      if (getComputedStyle(node).getPropertyValue('position') !== 'static') return node;
    }
    return document.body || null;
  });
  function offset(element, side) {
    var parent = element.offsetParent;
    var own = box(element)[side];
    // The body counts from the start of the page.
    if (!parent || parent === document.body) return Math.round(own + (side === 'top' ? window.scrollY : window.scrollX));
    return Math.round(own - box(parent)[side] - edges(parent)[side === 'top' ? TOP : LEFT]);
  }
  define('offsetLeft', function () { return offset(this, 'left'); });
  define('offsetTop', function () { return offset(this, 'top'); });
  define('offsetWidth', function () { return Math.round(box(this).width); });
  define('offsetHeight', function () { return Math.round(box(this).height); });
  define('clientLeft', function () { return Math.round(edges(this)[LEFT]); });
  define('clientTop', function () { return Math.round(edges(this)[TOP]); });
  define('clientWidth', function () {
    if (rootOf(this)) return window.innerWidth;
    var own = edges(this);
    return Math.max(0, Math.round(box(this).width - own[LEFT] - own[RIGHT]));
  });
  define('clientHeight', function () {
    if (rootOf(this)) return window.innerHeight;
    var own = edges(this);
    return Math.max(0, Math.round(box(this).height - own[TOP] - own[BOTTOM]));
  });
  // How far the descendants of a box reach past its start.
  function extent(element, start, size) {
    var rect = box(element);
    var far = rect[start] + rect[size];
    var inside = element.querySelectorAll('*');
    for (var i = 0; i < inside.length; i++) {
      var other = box(inside[i]);
      if (other.width || other.height) far = Math.max(far, other[start] + other[size]);
    }
    return Math.round(far - rect[start]);
  }
  define('scrollWidth', function () { return rootOf(this) ? window.innerWidth : Math.max(this.clientWidth, extent(this, 'left', 'width')); });
  define('scrollHeight', function () {
    if (rootOf(this)) return Math.max(window.innerHeight, Math.round(pageHeight()));
    var own = scroller(this);
    return Math.max(this.clientHeight, own ? Math.round(own[1]) : extent(this, 'top', 'height'));
  });
  define('scrollTop', function () {
    if (rootOf(this)) return window.scrollY;
    var own = scroller(this);
    return own ? own[0] : 0;
  }, function (value) {
    value = Number(value) || 0;
    if (rootOf(this)) window.scrollTo(window.scrollX, value);
    else this.__celerisScrollBox(value);
  });
  define('scrollLeft', function () {
    return rootOf(this) ? window.scrollX : this.__scrollLeft || 0;
  }, function (value) {
    value = Number(value) || 0;
    if (rootOf(this)) window.scrollTo(value, window.scrollY);
    else this.__scrollLeft = value;
  });
  function target(x, y) {
    return x !== null && typeof x === 'object' ? { left: x.left, top: x.top } : { left: x, top: y };
  }
  proto.scrollTo = proto.scroll = function (x, y) {
    var to = target(x, y);
    if (to.left !== undefined) this.scrollLeft = to.left;
    if (to.top !== undefined) this.scrollTop = to.top;
  };
  proto.scrollBy = function (x, y) {
    var by = target(x, y);
    this.scrollTo(this.scrollLeft + (Number(by.left) || 0), this.scrollTop + (Number(by.top) || 0));
  };
  proto.getClientRects = function () { return this.__celerisHasBox() ? [box(this)] : []; };

  // The containers a box shows through, innermost first.
  function containersOf(element, all) {
    return all.filter(function (container) { return container !== element && container.contains(element); });
  }
  function containers() {
    var ids = document.__celerisContainers();
    return ids ? ids.split(',').map(function (id) { return document.__celeris_wrap(Number(id)); }).reverse() : [];
  }
  // How far to scroll so that a box from `top` to `bottom` shows in a view of `height`.
  function wanted(block, top, bottom, height) {
    if (block === 'center') return (top + bottom - height) / 2;
    if (block === 'end') return bottom - height;
    if (block === 'nearest') {
      if (top >= 0 && bottom <= height) return 0;
      return (top < 0) === (bottom - top <= height) ? top : bottom - height;
    }
    return top;
  }
  proto.scrollIntoView = function (options) {
    var block = options && typeof options === 'object' ? options.block || 'start' : options === false ? 'end' : 'start';
    var element = this;
    containersOf(element, containers()).forEach(function (container) {
      var view = box(container);
      var rect = box(element);
      container.scrollTop += wanted(block, rect.top - view.top, rect.bottom - view.top, view.height);
    });
    var rect = box(element);
    window.scrollBy(0, wanted(block, rect.top, rect.bottom, window.innerHeight));
  };

  // ---- ResizeObserver -------------------------------------------------------
  function DOMRectOf(x, y, width, height) {
    return { x: x, y: y, top: y, left: x, right: x + width, bottom: y + height, width: width, height: height };
  }
  function same(a, b) { return a.width === b.width && a.height === b.height; }
  function drop(list, item) {
    var at = list.indexOf(item);
    if (at >= 0) list.splice(at, 1);
  }
  function run(observer, entries) {
    if (!entries.length) return;
    try { observer.__callback.call(observer, entries, observer); } catch (error) { reportError(error); }
  }
  var scheduled = false;
  function schedule() {
    if (scheduled) return;
    scheduled = true;
    setTimeout(function () { scheduled = false; check(); }, 0);
  }
  function requireElement(node, kind, method) {
    if (!node || typeof node !== 'object' || node.nodeType !== 1) {
      throw new TypeError("Failed to execute '" + method + "' on '" + kind + "': parameter 1 is not of type 'Element'.");
    }
  }
  function requireCallback(callback, kind) {
    if (typeof callback !== 'function') {
      throw new TypeError("Failed to construct '" + kind + "': The callback provided as parameter 1 is not a function.");
    }
  }
  // An observer is in its list while it watches something.
  var resizers = [];
  var watchers = [];
  function observe(observer, live, watch) {
    for (var i = 0; i < observer.__watched.length; i++) if (observer.__watched[i].target === watch.target) return;
    observer.__watched.push(watch);
    if (live.indexOf(observer) < 0) live.push(observer);
    schedule();
  }
  function forget(observer, live, target) {
    observer.__watched = observer.__watched.filter(function (watch) { return target && watch.target !== target; });
    if (!observer.__watched.length) drop(live, observer);
  }

  function ResizeObserver(callback) {
    requireCallback(callback, 'ResizeObserver');
    this.__callback = callback;
    this.__watched = [];
  }
  ResizeObserver.prototype.observe = function (target, options) {
    requireElement(target, 'ResizeObserver', 'observe');
    observe(this, resizers, { target: target, border: !!options && options.box === 'border-box', last: null });
  };
  ResizeObserver.prototype.unobserve = function (target) { forget(this, resizers, target); };
  ResizeObserver.prototype.disconnect = function () { forget(this, resizers, null); };
  function ResizeObserverEntry() {}
  function resizeEntry(target, rect, content) {
    var size = function (box) { return [{ inlineSize: box.width, blockSize: box.height }]; };
    var entry = new ResizeObserverEntry();
    entry.target = target;
    entry.contentRect = content;
    entry.borderBoxSize = size(rect);
    entry.contentBoxSize = size(content);
    entry.devicePixelContentBoxSize = size(content);
    return entry;
  }
  function contentOf(target, rect) {
    if (!rect.width && !rect.height) return DOMRectOf(0, 0, 0, 0);
    var own = edges(target);
    var left = own[PADDING + LEFT], top = own[PADDING + TOP];
    var width = rect.width - left - own[PADDING + RIGHT] - own[LEFT] - own[RIGHT];
    var height = rect.height - top - own[PADDING + BOTTOM] - own[TOP] - own[BOTTOM];
    return DOMRectOf(left, top, Math.max(0, width), Math.max(0, height));
  }
  function checkSizes(observer) {
    var entries = [];
    observer.__watched.forEach(function (watch) {
      var rect = box(watch.target);
      // The content box follows the border box, except when the padding alone changes.
      if (watch.last && watch.border && same(watch.last, rect)) return;
      var content = contentOf(watch.target, rect);
      var size = watch.border ? rect : content;
      if (watch.last && same(watch.last, size)) return;
      watch.last = size;
      entries.push(resizeEntry(watch.target, rect, content));
    });
    run(observer, entries);
  }

  // ---- IntersectionObserver -------------------------------------------------
  // `rootMargin` as [top, right, bottom, left], each { value, percent }.
  function margins(text) {
    var parts = String(text === undefined || text === null || text === '' ? '0px' : text).trim().split(/\s+/).map(function (part) {
      var match = /^(-?\d*\.?\d+)(px|%)?$/.exec(part);
      if (!match || (!match[2] && Number(match[1]) !== 0)) {
        throw new DOMException("Failed to construct 'IntersectionObserver': rootMargin must be specified in pixels or percent.", 'SyntaxError');
      }
      return { value: Number(match[1]), percent: match[2] === '%' };
    });
    var top = parts[0], right = parts[1] || top, bottom = parts[2] || top;
    return [top, right, bottom, parts[3] || right];
  }
  function IntersectionObserver(callback, options) {
    requireCallback(callback, 'IntersectionObserver');
    options = options || {};
    var thresholds = options.threshold === undefined ? [0] : [].concat(options.threshold).map(Number);
    if (!thresholds.length) thresholds = [0];
    if (thresholds.some(function (t) { return !(t >= 0 && t <= 1); })) {
      throw new RangeError("Failed to construct 'IntersectionObserver': Threshold values must be numbers between 0 and 1");
    }
    this.__callback = callback;
    this.__watched = [];
    this.__margins = margins(options.rootMargin);
    this.root = options.root || null;
    this.rootMargin = this.__margins.map(function (m) { return m.value + (m.percent ? '%' : 'px'); }).join(' ');
    this.thresholds = thresholds.sort(function (a, b) { return a - b; });
  }
  IntersectionObserver.prototype.observe = function (target) {
    requireElement(target, 'IntersectionObserver', 'observe');
    observe(this, watchers, { target: target, step: -1 });
  };
  IntersectionObserver.prototype.unobserve = function (target) { forget(this, watchers, target); };
  IntersectionObserver.prototype.disconnect = function () { forget(this, watchers, null); };
  IntersectionObserver.prototype.takeRecords = function () { return []; };
  function IntersectionObserverEntry(values) { Object.defineProperty(this, '__values', { value: values }); }
  ['target', 'isIntersecting', 'intersectionRatio', 'boundingClientRect', 'intersectionRect', 'rootBounds', 'time'].forEach(function (name) {
    Object.defineProperty(IntersectionObserverEntry.prototype, name, { get: function () { return this.__values[name]; }, enumerable: true, configurable: true });
  });
  // The part of `a` in `b`, or null when they do not touch.
  function overlap(a, b) {
    var left = Math.max(a.left, b.left), top = Math.max(a.top, b.top);
    var right = Math.min(a.right, b.right), bottom = Math.min(a.bottom, b.bottom);
    return right < left || bottom < top ? null : DOMRectOf(left, top, right - left, bottom - top);
  }
  function checkPlaces(observer, all) {
    var root = observer.root && observer.root.nodeType === 1 ? observer.root : null;
    var bounds = root ? box(root) : DOMRectOf(0, 0, window.innerWidth, window.innerHeight);
    var grow = observer.__margins.map(function (m, side) {
      return m.percent ? m.value * (side % 2 ? bounds.width : bounds.height) / 100 : m.value;
    });
    bounds = DOMRectOf(bounds.left - grow[3], bounds.top - grow[0], bounds.width + grow[1] + grow[3], bounds.height + grow[0] + grow[2]);
    var entries = [];
    observer.__watched.forEach(function (watch) {
      var rect = box(watch.target);
      var seen = watch.target.__celerisHasBox() && (!root || root.contains(watch.target)) ? rect : null;
      containersOf(watch.target, all).forEach(function (container) {
        if (seen && container !== root && (!root || root.contains(container))) seen = overlap(seen, box(container));
      });
      if (seen) seen = overlap(seen, bounds);
      var area = rect.width * rect.height;
      var ratio = !seen ? 0 : area ? Math.min(1, seen.width * seen.height / area) : 1;
      // The number of thresholds passed, plus one while the boxes touch.
      var step = !seen ? 0 : 1 + observer.thresholds.filter(function (t) { return t <= ratio; }).length;
      if (step === watch.step) return;
      watch.step = step;
      entries.push(new IntersectionObserverEntry({
        target: watch.target,
        isIntersecting: !!seen && ratio >= observer.thresholds[0],
        intersectionRatio: ratio,
        boundingClientRect: rect,
        intersectionRect: seen || DOMRectOf(0, 0, 0, 0),
        rootBounds: bounds,
        time: performance.now()
      }));
    });
    run(observer, entries);
  }

  function check() {
    resizers.slice().forEach(checkSizes);
    if (!watchers.length) return;
    var all = containers();
    watchers.slice().forEach(function (observer) { checkPlaces(observer, all); });
  }
  window.ResizeObserver = ResizeObserver;
  window.ResizeObserverEntry = ResizeObserverEntry;
  window.IntersectionObserver = IntersectionObserver;
  window.IntersectionObserverEntry = IntersectionObserverEntry;

  // `scrolled`: the document moved; `boxes`: the overflow containers that did.
  window.__celeris_layout_changed = function (scrolled, boxes) {
    boxes.forEach(function (id) {
      var element = document.__celeris_wrap(id);
      if (element) element.dispatchEvent(new Event('scroll'));
    });
    if (scrolled) document.dispatchEvent(new Event('scroll', { bubbles: true }));
    boxes.forEach(function (id) {
      var element = document.__celeris_wrap(id);
      if (element) element.dispatchEvent(new Event('scrollend'));
    });
    if (scrolled) document.dispatchEvent(new Event('scrollend', { bubbles: true }));
    check();
  };
})();
