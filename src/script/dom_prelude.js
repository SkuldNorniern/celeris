// Runs once per page, before the page's own scripts. Events and timers
// live here as plain JavaScript; the host fires them by calling
// __celeris_fire / __celeris_run_timer.
(function () {
  // The host's interfaces are plain objects; the page finds functions, each after its parent's.
  (function () {
    var made = [];
    Object.getOwnPropertyNames(window).forEach(function (name) {
      var host = Object.getOwnPropertyDescriptor(window, name).value;
      var proto = host && typeof host === 'object' && Object.prototype.hasOwnProperty.call(host, 'prototype') && host.prototype;
      if (!proto || proto.constructor !== host) return;
      var type = function () { throw new TypeError('Illegal constructor'); };
      type.prototype = proto;
      Object.defineProperty(type, 'name', { value: name, configurable: true });
      Object.keys(host).forEach(function (key) { if (key !== 'prototype' && key !== 'name') type[key] = host[key]; });
      Object.defineProperty(proto, 'constructor', { value: type, writable: true, configurable: true });
      window[name] = type;
      made.push(type);
    });
    made.forEach(function (type) {
      var parent = Object.getPrototypeOf(type.prototype);
      if (parent && parent !== Object.prototype && typeof parent.constructor === 'function') Object.setPrototypeOf(type, parent.constructor);
    });
  })();
  // target -> { type: [entry] }
  var listeners = new WeakMap();
  // Pending timers by id, and in two orders: the earliest due, and the shortest delay. A timer that
  // ran or was cleared is marked `gone` and leaves the orders when it comes to their top.
  var timersById = new Map();
  function TimerOrder(key) { this.key = key; this.heap = []; }
  TimerOrder.prototype.before = function (a, b) {
    var x = a[this.key], y = b[this.key];
    return x < y || (x === y && a.order < b.order);
  };
  TimerOrder.prototype.add = function (timer) {
    var heap = this.heap;
    // Most entries gone: keep the rest only. A sorted list is a valid heap.
    if (heap.length > 64 && heap.length > timersById.size * 2) {
      var self = this;
      heap = this.heap = heap.filter(function (t) { return !t.gone; }).sort(function (a, b) { return self.before(a, b) ? -1 : 1; });
    }
    var at = heap.length;
    heap.push(timer);
    while (at > 0) {
      var up = (at - 1) >> 1;
      if (!this.before(timer, heap[up])) break;
      heap[at] = heap[up];
      at = up;
    }
    heap[at] = timer;
  };
  TimerOrder.prototype.removeTop = function () {
    var heap = this.heap;
    var last = heap.pop();
    var length = heap.length;
    if (!length) return;
    var at = 0;
    for (;;) {
      var down = at * 2 + 1;
      if (down >= length) break;
      if (down + 1 < length && this.before(heap[down + 1], heap[down])) down++;
      if (!this.before(heap[down], last)) break;
      heap[at] = heap[down];
      at = down;
    }
    heap[at] = last;
  };
  TimerOrder.prototype.first = function () {
    while (this.heap.length && this.heap[0].gone) this.removeTop();
    return this.heap[0];
  };
  var byDue = new TimerOrder('due');
  var byDelay = new TimerOrder('delay');
  // Posted messages, first posted first.
  var messages = [];
  var messagesTaken = 0;
  function firstMessage() {
    while (messagesTaken < messages.length && messages[messagesTaken].gone) messagesTaken++;
    if (messagesTaken === messages.length) { messages = []; messagesTaken = 0; }
    return messages[messagesTaken];
  }
  function keepTimer(timer) {
    timersById.set(timer.id, timer);
    byDue.add(timer);
    byDelay.add(timer);
  }
  function dropTimer(timer) {
    timer.gone = true;
    timersById.delete(timer.id);
  }
  var nextTimer = 1;

  if (!console.error) console.error = console.log;
  if (!console.warn) console.warn = console.log;
  if (!console.info) console.info = console.log;
  if (!console.debug) console.debug = console.log;

  // The engine's console joins plain String() of each argument, so an object prints as "[object Object]"
  // and an Error loses its stack. Format the arguments here: errors as message and stack, objects and arrays
  // as short JSON-like text (depth and length capped), everything else as String().
  // JSON.parse converts its argument with ToString, as the spec says. Liora throws "JSON.parse requires
  // a string" for null and undefined, which Polymer's attribute decoding hits (`JSON.parse(null)` is null).
  if (typeof JSON.parse === 'function') {
    var nativeJsonParse = JSON.parse;
    JSON.parse = function parse(text, reviver) {
      return arguments.length > 1 ? nativeJsonParse(String(text), reviver) : nativeJsonParse(String(text));
    };
  }

  var CONSOLE_DEPTH = 3;
  var CONSOLE_LENGTH = 400;
  function capped(text) {
    return text.length > CONSOLE_LENGTH ? text.slice(0, CONSOLE_LENGTH) + '...' : text;
  }
  function formatValue(value, depth) {
    if (value === null) return 'null';
    if (value === undefined) return 'undefined';
    if (typeof value === 'string') return depth === 0 ? value : JSON.stringify(value);
    if (typeof value === 'function') return '[Function ' + (value.name || 'anonymous') + ']';
    if (typeof value !== 'object') return String(value);
    if (value instanceof Error || (typeof value.message === 'string' && typeof value.stack === 'string')) {
      var name = value.name || 'Error';
      var stack = typeof value.stack === 'string' ? value.stack : '';
      if (stack && stack.indexOf(String(value.message)) >= 0) return stack;
      return name + ': ' + value.message + (stack ? '\n' + stack : '');
    }
    if (depth >= CONSOLE_DEPTH) return Array.isArray(value) ? '[...]' : '{...}';
    try {
      if (Array.isArray(value)) {
        var items = [];
        for (var i = 0; i < value.length && i < 20; i++) items.push(formatValue(value[i], depth + 1));
        if (value.length > 20) items.push('... ' + (value.length - 20) + ' more');
        return capped('[' + items.join(', ') + ']');
      }
      var proto = Object.getPrototypeOf(value);
      if (proto !== Object.prototype && proto !== null) return capped(String(value));
      var keys = Object.keys(value);
      var fields = [];
      for (var k = 0; k < keys.length && k < 20; k++) {
        fields.push(JSON.stringify(keys[k]) + ': ' + formatValue(value[keys[k]], depth + 1));
      }
      if (keys.length > 20) fields.push('... ' + (keys.length - 20) + ' more');
      return capped('{' + fields.join(', ') + '}');
    } catch (error) {
      return '[object]';
    }
  }
  ['log', 'error', 'warn', 'info', 'debug'].forEach(function (name) {
    var original = console[name];
    if (typeof original !== 'function') return;
    console[name] = function () {
      var parts = [];
      for (var i = 0; i < arguments.length; i++) parts.push(formatValue(arguments[i], 0));
      return original.apply(console, parts);
    };
  });

  var SHADOW_ROOT = 'CELERIS-SHADOW-ROOT';
  function treeRoot(node) {
    while (node.parentNode) node = node.parentNode;
    return node;
  }
  // Whether `node` is in the tree of `root` or in a shadow tree inside it.
  function holds(root, node) {
    for (var at = treeRoot(node); at !== root; at = treeRoot(at.__celerisUp)) {
      if (at.tagName !== SHADOW_ROOT) return false;
    }
    return true;
  }
  // What stands for `node` where `other` is: the host of the shadow trees `other` is not in.
  function seenFrom(node, other) {
    for (;;) {
      var root = treeRoot(node);
      if (root.tagName !== SHADOW_ROOT || (other && holds(root, other))) return node;
      node = root.__celerisUp;
    }
  }
  window.__celeris_seen_from = seenFrom;
  // The slot of the shadow tree `root` that shows `node`, a child of its host.
  function slotOf(node, root) {
    var name = (node.nodeType === 1 && node.getAttribute('slot')) || '';
    var slots = root.getElementsByTagName('slot');
    for (var i = 0; i < slots.length; i++) if ((slots[i].getAttribute('name') || '') === name) return slots[i];
    return null;
  }

  function Event(type, init) {
    this.type = String(type);
    this.bubbles = !!(init && init.bubbles);
    this.cancelable = !!(init && init.cancelable);
    this.__composed = !!(init && init.composed);
    this.defaultPrevented = false;
    this.target = null;
    this.currentTarget = null;
    this.timeStamp = 0;
    this.__stop = false;
    this.__stopNow = false;
  }
  Event.prototype.preventDefault = function () {
    if (this.cancelable) this.defaultPrevented = true;
  };
  Event.prototype.stopPropagation = function () { this.__stop = true; };
  Event.prototype.stopImmediatePropagation = function () { this.__stop = true; this.__stopNow = true; };
  function CustomEvent(type, init) {
    Event.call(this, type, init);
    this.detail = init && init.detail !== undefined ? init.detail : null;
  }
  CustomEvent.prototype = Object.create(Event.prototype);
  CustomEvent.prototype.constructor = CustomEvent;
  // The pre-constructor way to make events: document.createEvent + init*.
  Event.prototype.initEvent = function (type, bubbles, cancelable) {
    this.type = String(type);
    this.bubbles = !!bubbles;
    this.cancelable = !!cancelable;
  };
  CustomEvent.prototype.initCustomEvent = function (type, bubbles, cancelable, detail) {
    this.initEvent(type, bubbles, cancelable);
    this.detail = detail === undefined ? null : detail;
  };
  Event.prototype.composedPath = function () {
    var path = this.__path, current = this.currentTarget;
    if (!path) return [];
    // What is in a closed tree is not for those outside it.
    return path.filter(function (node) {
      for (var root = treeRoot(node); root && root.tagName === SHADOW_ROOT; root = treeRoot(root.__celerisUp)) {
        if (root.getAttribute('data-mode') === 'closed' && treeRoot(seenFrom(current, node)) !== root && !holds(root, current)) return false;
      }
      return true;
    });
  };
  Event.prototype.isTrusted = false;
  Event.prototype.eventPhase = 0;
  Event.NONE = 0; Event.CAPTURING_PHASE = 1; Event.AT_TARGET = 2; Event.BUBBLING_PHASE = 3;
  window.Event = Event;
  window.CustomEvent = CustomEvent;
  document.createEvent = function (kind) {
    var name = String(kind);
    if (/^customevents?$/i.test(name)) return new CustomEvent('');
    var Ctor = window[name.replace(/s$/, '')];
    var event = typeof Ctor === 'function' && Ctor.prototype instanceof Event ? new Ctor('') : new Event('');
    return event;
  };
  // What `createElementNS` was told, by element.
  var namespaces = new WeakMap();
  // Namespaced elements are created by their local name; SVG keeps its case.
  document.createElementNS = function (namespace, qualifiedName) {
    var name = String(qualifiedName);
    var local = name.indexOf(':') >= 0 ? name.slice(name.indexOf(':') + 1) : name;
    var element = document.createElement(local);
    namespaces.set(element, namespace === null || namespace === undefined || namespace === '' ? null : String(namespace));
    return element;
  };

  function capturing(options) {
    return typeof options === 'object' && options !== null ? !!options.capture : !!options;
  }

  function addEventListener(type, listener, options) {
    if (!listener) return;
    type = String(type);
    var target = this == null ? window : this;
    var capture = capturing(options);
    // `signal`: an already aborted signal adds nothing, and aborting it later removes the listener.
    var signal = options && typeof options === 'object' ? options.signal : undefined;
    if (signal && signal.aborted) return;
    var types = listeners.get(target);
    if (!types) listeners.set(target, types = Object.create(null));
    var list = types[type] || (types[type] = []);
    // Which listeners a long list holds is looked up, not searched for.
    if (list.length > 16 && !list.known) {
      list.known = [new Set(), new Set()];
      list.forEach(function (entry) { list.known[+entry.capture].add(entry.listener); });
    }
    if (list.known) {
      if (list.known[+capture].has(listener)) return;
      list.known[+capture].add(listener);
    } else {
      for (var i = 0; i < list.length; i++) {
        if (list[i].listener === listener && list[i].capture === capture) return;
      }
    }
    list.push({
      listener: listener,
      capture: capture,
      once: !!(options && typeof options === 'object' && options.once),
      removed: false
    });
    if (signal) signal.addEventListener('abort', function () { removeEventListener.call(target, type, listener, capture); });
  }

  function removeEventListener(type, listener, options) {
    var types = listeners.get(this == null ? window : this);
    var list = types && types[String(type)];
    if (!list) return;
    var capture = capturing(options);
    for (var i = 0; i < list.length; i++) {
      if (list[i].listener === listener && list[i].capture === capture) {
        list[i].removed = true;
        list.splice(i, 1);
        if (list.known) list.known[+capture].delete(listener);
        return;
      }
    }
  }

  // What an uncaught value says: an Error's name and message, or a plain object's own keys
  // as JSON, so nested errors and codes show up instead of "[object Object]".
  function describeThrown(value) {
    if (value !== null && typeof value === 'object') {
      if ('message' in value) return (value.name || 'Error') + ': ' + value.message;
      try {
        var own = {};
        Object.keys(value).forEach(function (key) { own[key] = value[key]; });
        var text = JSON.stringify(own);
        return 'object ' + (text === undefined ? '[object Object]' : text.slice(0, 400));
      } catch (error) {
        return 'object [object Object]';
      }
    }
    return typeof value + ' ' + String(value);
  }

  function report(error) {
    var text = describeThrown(error);
    var frames = error && typeof error.stack === 'string' ? error.stack.split('\n').slice(1).join(' | ') : '';
    console.error('Uncaught ' + text + (frames ? ' [' + frames + ']' : ' [no stack]'));
  }

  // The events whose handlers on the body element are the window's own.
  var windowEvents = /^(blur|error|focus|load|resize|scroll|afterprint|beforeprint|beforeunload|hashchange|languagechange|message|messageerror|offline|online|pagehide|pageshow|popstate|storage|unload)$/;
  function isWindowEvent(target, type) {
    return target !== window && (target.tagName === 'BODY' || target.tagName === 'FRAMESET') && target.ownerDocument === document && windowEvents.test(type);
  }

  // `onload="..."` and the other event-handler content attributes: when the element has no handler
  // property set, the attribute's text is compiled as a function of `event` (cached by its source).
  // The names in it are looked for on the element, its form and the document first.
  var attributeHandlers = {};
  function attributeHandler(target, type) {
    if (target === window) target = windowEvents.test(type) ? document.body : null;
    if (!target || typeof target.getAttribute !== 'function') return null;
    var source = target.getAttribute('on' + type);
    if (source === null || source === '') return null;
    if (!Object.prototype.hasOwnProperty.call(attributeHandlers, source)) {
      try {
        attributeHandlers[source] = new Function('event', 'with (document) with (this.form || {}) with (this) {' + source + '\n}');
      } catch (error) {
        report(error);
        attributeHandlers[source] = null;
      }
    }
    return attributeHandlers[source];
  }
  // For the `on...` properties, which web_prelude installs.
  window.__celeris_handler_source = { of: attributeHandler, isWindowEvent: isWindowEvent };

  function invokeListeners(target, event, capture) {
    var types = listeners.get(target);
    var list = types && types[event.type];
    if (!list || !list.length) return;
    var current = list.slice();
    for (var i = 0; i < current.length; i++) {
      if (event.__stopNow) return;
      var entry = current[i];
      if (entry.removed || entry.capture !== capture) continue;
      if (entry.once) removeEventListener.call(target, event.type, entry.listener, capture);
      try {
        if (typeof entry.listener === 'function') entry.listener.call(target, event);
        else if (entry.listener && typeof entry.listener.handleEvent === 'function') entry.listener.handleEvent(event);
      } catch (error) { report(error); }
    }
  }

  function invoke(target, event) {
    event.currentTarget = target;
    var name = 'on' + event.type;
    var handler = isWindowEvent(target, event.type) ? null : name in target ? target[name] : attributeHandler(target, event.type);
    if (typeof handler === 'function') {
      try {
        if (handler.call(target, event) === false) event.preventDefault();
      } catch (error) { report(error); }
    }
    invokeListeners(target, event, false);
  }

  // Capture runs from the window down, then the target, then bubbling back up.
  function dispatchEvent(event) {
    // Each step of the way with the target as seen from there.
    var path = [this], targets = [this];
    var node = this, target = this, start = null, related = event.relatedTarget;
    if (!related || !related.nodeType || treeRoot(related).tagName !== SHADOW_ROOT) related = null;
    while (node && node !== document && node !== window) {
      var up = node.parentNode;
      if (up) {
        var shadow = up.__celerisShadow;
        if (shadow) up = slotOf(node, shadow) || up;
      } else if (node.tagName === SHADOW_ROOT) {
        if (!event.__composed && node === (start || (start = treeRoot(this)))) break;
        up = node.__celerisUp;
        if (node === treeRoot(target)) target = up;
        if (event.relatedTarget && event.relatedTarget.nodeType && seenFrom(event.relatedTarget, target) === target) break;
      }
      node = up;
      if (node) { path.push(node); targets.push(target); }
    }
    // An element's load does not reach the window, whose own load means the whole page.
    if (path[path.length - 1] === document && event.type !== 'load') { path.push(window); targets.push(target); }
    event.__path = path;
    for (var i = path.length - 1; i >= 0 && !event.__stop; i--) {
      event.eventPhase = path[i] === targets[i] ? 2 : 1;
      event.target = targets[i];
      if (related) event.relatedTarget = seenFrom(related, path[i]);
      event.currentTarget = path[i];
      invokeListeners(path[i], event, true);
    }
    for (i = 0; i < path.length && !event.__stop; i++) {
      var own = path[i] === targets[i];
      if (!own && !event.bubbles) continue;
      event.eventPhase = own ? 2 : 3;
      event.target = targets[i];
      if (related) event.relatedTarget = seenFrom(related, path[i]);
      invoke(path[i], event);
    }
    event.eventPhase = 0;
    event.currentTarget = null;
    event.target = target;
    event.__path = null;
    event.__stop = event.__stopNow = false;
    return !event.defaultPrevented;
  }

  // Nodes (the document too) inherit these from EventTarget.prototype.
  var targets = [EventTarget.prototype, window];
  for (var t = 0; t < targets.length; t++) {
    targets[t].addEventListener = addEventListener;
    targets[t].removeEventListener = removeEventListener;
    targets[t].dispatchEvent = dispatchEvent;
  }

  window.__celeris_fire = function (target, type, bubbles) {
    var event = new Event(type, { bubbles: !!bubbles, cancelable: true });
    return dispatchEvent.call(target, event);
  };

  // Where a task was registered: the first frames of the stack at the call (for the watchdog).
  function callSite() {
    try {
      var stack = String(new Error().stack || '').split('\n');
      return stack.slice(2, 4).join(' | ');
    } catch (error) {
      return '';
    }
  }
  window.__celeris_last_task = '';

  function addTimer(callback, delay, args, repeat) {
    var id = nextTimer++;
    if (typeof callback === 'function') {
      var wait = Number(delay) || 0;
      keepTimer({ id: id, callback: callback, delay: wait, period: wait, due: Date.now() + wait, args: args, repeat: repeat, order: id, site: callSite(), gone: false });
    }
    return id;
  }
  // Called by the host after a task for each promise whose rejection state
  // changed: an unhandled rejection is cancelable and, if not prevented, is
  // reported as uncaught; a later handler fires rejectionhandled.
  window.__celeris_dispatch_rejection = function (handled) {
    var promise = window.__celeris_rejection_promise;
    var reason = window.__celeris_rejection_reason;
    window.__celeris_rejection_promise = undefined;
    window.__celeris_rejection_reason = undefined;
    var event = new Event(handled ? 'rejectionhandled' : 'unhandledrejection', { cancelable: !handled });
    event.promise = promise;
    event.reason = reason;
    window.dispatchEvent(event);
    if (!handled && !event.defaultPrevented) {
      var stack = reason !== null && typeof reason === 'object' && typeof reason.stack === 'string' ? reason.stack : '';
      console.error('Uncaught (in promise) ' + describeThrown(reason) + (stack ? '\n' + stack : ''));
    }
  };
  window.__celeris_post_message_task = function (callback) {
    var id = addTimer(callback, 0, [], false);
    if (timersById.has(id)) messages.push(timersById.get(id));
    return id;
  };
  function clearTimer(id) {
    // A number, or text that reads as one.
    var timer = timersById.get(typeof id === 'number' ? id : Number(id));
    if (timer) dropTimer(timer);
  }
  function rest(args, from) {
    var out = [];
    for (var i = from; i < args.length; i++) out.push(args[i]);
    return out;
  }
  window.setTimeout = function (callback, delay) {
    return addTimer(callback, delay, rest(arguments, 2), false);
  };
  window.setInterval = function (callback, delay) {
    return addTimer(callback, delay, rest(arguments, 2), true);
  };
  window.clearTimeout = clearTimer;
  window.clearInterval = clearTimer;
  // The callbacks of the next frame run together, all told the same time.
  var frame = new Map(), framed = -Infinity, current = null;
  function runFrame() {
    var due = current = frame;
    frame = new Map();
    framed = performance.now();
    due.forEach(function (callback) {
      try { callback(framed); } catch (error) { report(error); }
    });
    current = null;
  }
  window.requestAnimationFrame = function (callback) {
    if (typeof callback !== 'function') throw new TypeError("Failed to execute 'requestAnimationFrame' on 'Window': parameter 1 is not of type 'Function'.");
    // A frame that took long is followed by the next at once.
    if (frame.size === 0) addTimer(runFrame, Math.min(16, Math.max(1, 16 - (performance.now() - framed))), [], false);
    var id = nextTimer++;
    frame.set(id, callback);
    return id;
  };
  window.cancelAnimationFrame = function (id) {
    frame.delete(Number(id));
    if (current) current.delete(Number(id));
  };
  window.queueMicrotask = function (callback) {
    if (typeof callback !== 'function') throw new TypeError("Failed to execute 'queueMicrotask' on 'Window': parameter 1 is not of type 'Function'.");
    // A throwing microtask is reported here, with its stack, rather than by the engine.
    __celeris_queue_microtask(function () {
      try { callback(); } catch (error) { report(error); }
    });
  };

  // There is no clock yet: after the page loads, pending timers run in
  // delay order, each as its own task and each interval once. Long delays
  // are left for later.
  // Posted messages are zero-delay tasks of their own; `messagesOnly` runs
  // just those (the ones a page's message channels queued while scripts ran).
  // Runs the earliest timer whose time has come (by the clock), one task.
  window.__celeris_run_due = function () {
    var now = Date.now();
    var next = byDue.first();
    if (!next || next.due > now) return false;
    return runTimer(next, now);
  };

  window.__celeris_run_timer = function (maxDelay, messagesOnly) {
    var next = messagesOnly ? firstMessage() : byDelay.first();
    if (!next || next.delay > maxDelay) return false;
    return runTimer(next, Date.now());
  };
  function runTimer(next, now) {
    dropTimer(next);
    // An interval runs again one period later, under the same id, until cleared. Load-time drains see
    // it once (no delay fits); its later runs come by the clock.
    if (next.repeat) {
      keepTimer({ id: next.id, callback: next.callback, delay: Infinity, period: next.period, due: now + next.period, args: next.args, repeat: true, order: nextTimer++, site: next.site, gone: false });
    }
    window.__celeris_last_task = 'timer ' + next.site + ' :: ' + (next.callback.name || 'anonymous');
    try { next.callback.apply(window, next.args); } catch (error) { report(error); }
    return true;
  }

  // DOMImplementation. A created document is a document node of its own in the host.
  document.implementation = {
    createHTMLDocument: function (title) {
      var made = document.__celerisParseDocument('');
      if (title !== undefined) made.title = title;
      return made;
    },
    createDocument: function (namespace, name) {
      var made = document.__celerisParseDocument();
      if (name) made.appendChild(made.createElementNS(namespace, name));
      return made;
    },
    createDocumentType: function (name, publicId, systemId) {
      return { nodeType: 10, nodeName: String(name), name: String(name), publicId: String(publicId || ''), systemId: String(systemId || '') };
    },
    hasFeature: function () { return true; }
  };
  // What the page's document has as its own members, for the documents scripts make.
  (function () {
    var proto = window.Document.prototype;
    ['createElementNS', 'createAttribute', 'createAttributeNS', 'createEvent', 'createRange', 'createTreeWalker', 'createNodeIterator',
      'createProcessingInstruction', 'createCDATASection', 'importNode', 'adoptNode'].forEach(function (name) {
      proto[name] = function () {
        if (typeof document[name] !== 'function' || document[name] === proto[name]) throw new TypeError(name + ' is not a function');
        var made = document[name].apply(document, arguments);
        if (made && made.nodeType && made.nodeType !== 2 && this !== document) document.__celerisSetOwner(made, this);
        return made;
      };
    });
    Object.defineProperty(proto, 'implementation', { get: function () { return document.implementation; }, configurable: true });
    [['readyState', 'complete'], ['compatMode', 'CSS1Compat'], ['characterSet', 'UTF-8'], ['contentType', 'text/html'], ['defaultView', null], ['location', null],
      ['doctype', null], ['cookie', ''], ['activeElement', null], ['hidden', true], ['visibilityState', 'hidden']].forEach(function (pair) {
      Object.defineProperty(proto, pair[0], { value: pair[1], writable: true, configurable: true });
    });
    ['URL', 'documentURI', 'baseURI'].forEach(function (name) {
      Object.defineProperty(proto, name, { get: function () { return this === document || name !== 'baseURI' ? location.href : document.baseURI; }, set: function (value) { Object.defineProperty(this, name, { value: value, writable: true, enumerable: true, configurable: true }); }, configurable: true });
    });
  })();

  document.readyState = 'loading';

  // `attributes` as a NamedNodeMap-like object: indexed and named access to Attr-like objects.
  var elementProto = document.createElement('div');
  while (elementProto && !Object.prototype.hasOwnProperty.call(elementProto, 'getAttribute')) {
    elementProto = Object.getPrototypeOf(elementProto);
  }
  // `attributes`: a NamedNodeMap per element, cached. Its entries are rebuilt only when an attribute
  // was written since (the host's attribute version changes on every write), and item() and
  // getNamedItem() are shared methods on one prototype, so a read allocates nothing once cached.
  var NamedNodeMapProto = {};
  // An Attr: a name and a value, which writes through while an element holds it.
  var AttrProto = window.__celeris_attr_prototype = {};
  function attrValue(attr) {
    return attr.__owner && attr.__owner.hasAttribute(attr.name) ? attr.__owner.getAttribute(attr.name) : attr.__value;
  }
  var valueProperty = {
    configurable: true,
    enumerable: true,
    get: function () { return attrValue(this); },
    set: function (value) {
      this.__value = String(value);
      if (this.__owner) this.__owner.setAttribute(this.name, this.__value);
    }
  };
  ['value', 'nodeValue', 'textContent'].forEach(function (name) { Object.defineProperty(AttrProto, name, valueProperty); });
  Object.defineProperty(AttrProto, 'ownerElement', { configurable: true, enumerable: true, get: function () { return this.__owner && this.__owner.hasAttribute(this.name) ? this.__owner : null; } });
  AttrProto.specified = true;
  AttrProto.nodeType = 2;
  AttrProto.namespaceURI = AttrProto.prefix = null;
  function makeAttr(name, value, owner) {
    var attr = Object.create(AttrProto);
    attr.name = attr.nodeName = attr.localName = name;
    Object.defineProperty(attr, '__owner', { value: owner, writable: true });
    Object.defineProperty(attr, '__value', { value: value, writable: true });
    return attr;
  }
  document.createAttribute = function (name) { return makeAttr(String(name).toLowerCase(), '', null); };
  function attributeMethod(name, run) {
    Object.defineProperty(elementProto, name, { value: run, writable: true, enumerable: true, configurable: true });
  }
  attributeMethod('getAttributeNode', function (name) { return this.attributes.getNamedItem(String(name).toLowerCase()); });
  attributeMethod('setAttributeNode', function (attr) {
    if (attr.__owner && attr.__owner !== this) throw new DOMException('The attribute is in use by another element', 'InUseAttributeError');
    var old = this.getAttributeNode(attr.name), value = attr.value;
    if (old === attr) return attr;
    if (old) detachAttr(old);
    attr.__owner = this;
    this.setAttribute(attr.name, value);
    return old;
  });
  function detachAttr(attr) {
    attr.__value = attr.value;
    attr.__owner = null;
  }
  attributeMethod('removeAttributeNode', function (attr) {
    if (!attr || attr.__owner !== this || !this.hasAttribute(attr.name)) throw new DOMException('The node provided is not an attribute of this element', 'NotFoundError');
    detachAttr(attr);
    this.removeAttribute(attr.name);
    return attr;
  });
  Object.defineProperty(NamedNodeMapProto, 'item', {
    value: function (index) { return this.__entries[index] || null; }
  });
  Object.defineProperty(NamedNodeMapProto, 'getNamedItem', {
    value: function (name) {
      var entries = this.__entries;
      for (var j = 0; j < entries.length; j++) if (entries[j].name === name) return entries[j];
      return null;
    }
  });
  Object.defineProperty(NamedNodeMapProto, 'setNamedItem', { value: function (attr) { return this.__element.setAttributeNode(attr); } });
  Object.defineProperty(NamedNodeMapProto, 'removeNamedItem', {
    value: function (name) {
      var attr = this.getNamedItem(name);
      if (!attr) throw new DOMException("No item with name '" + name + "' was found", 'NotFoundError');
      return this.__element.removeAttributeNode(attr);
    }
  });
  Object.defineProperty(NamedNodeMapProto, 'length', {
    get: function () { return this.__entries.length; }
  });
  // NamedNodeMap is iterable: for...of and Array.from walk its attributes.
  if (typeof Symbol !== 'undefined' && Symbol.iterator) {
    Object.defineProperty(NamedNodeMapProto, Symbol.iterator, {
      value: function () { return this.__entries[Symbol.iterator](); }
    });
  }
  Object.defineProperty(elementProto, 'attributes', {
    configurable: true,
    get: function () {
      var version = document.__celerisAttrVersion();
      var cached = this.__celerisAttrMap;
      if (cached && cached.__version === version) return cached;
      var names = this.getAttributeNames();
      var map = Object.create(NamedNodeMapProto);
      var entries = [];
      for (var i = 0; i < names.length; i++) {
        var value = this.getAttribute(names[i]);
        var attr = cached && cached.getNamedItem(names[i]) || makeAttr(names[i], value, this);
        entries.push(attr);
        map[i] = attr;
        if (!(names[i] in map)) map[names[i]] = attr;
      }
      // `length` is an own data property: Liora's Array.from and slice read an inherited or getter
      // `length` as 0 (repro in the commit notes), and pages turn this map into arrays with them.
      Object.defineProperty(map, 'length', { value: entries.length });
      Object.defineProperty(map, '__entries', { value: entries });
      Object.defineProperty(map, '__element', { value: this });
      Object.defineProperty(map, '__version', { value: version });
      Object.defineProperty(this, '__celerisAttrMap', { value: map, configurable: true, writable: true });
      return map;
    }
  });

  // Host node lists inherit from NodeList and HTMLCollection.
  (function () {
    function member(proto, name, value) {
      Object.defineProperty(proto, name, { value: value, writable: true, enumerable: typeof name === 'string', configurable: true });
    }
    function item(index) { index = index >>> 0; return index < this.length ? this[index] : null; }
    var nodes = window.NodeList.prototype, elements = window.HTMLCollection.prototype, array = Array.prototype;
    member(nodes, 'item', item);
    ['forEach', 'entries', 'keys', 'values'].forEach(function (name) { member(nodes, name, array[name]); });
    member(elements, 'item', item);
    member(elements, 'namedItem', function namedItem(name) {
      name = String(name);
      for (var i = 0; name && i < this.length; i++) {
        if (this[i].id === name || this[i].getAttribute('name') === name) return this[i];
      }
      return null;
    });
    [['NodeList', nodes], ['HTMLCollection', elements]].forEach(function (pair) {
      member(pair[1], Symbol.iterator, array[Symbol.iterator]);
      Object.defineProperty(pair[1], Symbol.toStringTag, { value: pair[0], configurable: true });
    });
  })();

  document.adoptNode = function (node) {
    if (node.parentNode) node.parentNode.removeChild(node);
    document.__celerisSetOwner(node, document);
    return node;
  };

  // cloneNode(true) copies a template's content with it: the content is kept beside the template
  // (see web_prelude's `content`), so the host's clone, which copies children, is followed by
  // copying each template's content, at any depth.
  if (window.Node && window.Node.prototype && typeof window.Node.prototype.cloneNode === 'function') {
    var nativeClone = window.Node.prototype.cloneNode;
    var copyTemplateContents = function (source, copy) {
      if (source.nodeName === 'TEMPLATE' && source.__celerisContent) {
        Object.defineProperty(copy, '__celerisContent', {
          value: cloneWithContents(source.__celerisContent, true), configurable: true
        });
      }
      var from = source.childNodes;
      var to = copy.childNodes;
      for (var i = 0; i < from.length && i < to.length; i++) copyTemplateContents(from[i], to[i]);
    };
    var cloneWithContents = function (node, deep) {
      var copy = nativeClone.call(node, deep);
      if (deep) copyTemplateContents(node, copy);
      return copy;
    };
    window.Node.prototype.cloneNode = function (deep) {
      return cloneWithContents(this, !!deep);
    };
  }

  // The commonly used DOM members that were missing: ChildNode and ParentNode mixins, insertAdjacentElement,
  // namespaceURI and prefix, the reflected HTMLElement attributes, and a few document and window members.
  (function () {
    var el = window.Element && window.Element.prototype;
    var nodeProto = window.Node && window.Node.prototype;
    function nodesOf(args) {
      var out = [];
      for (var i = 0; i < args.length; i++) {
        var a = args[i];
        if (a && typeof a === 'object' && a.nodeType) out.push(a);
        else out.push(document.createTextNode(String(a)));
      }
      return out;
    }
    function def(proto, name, value) {
      if (proto && !Object.prototype.hasOwnProperty.call(proto, name)) {
        Object.defineProperty(proto, name, { configurable: true, writable: true, value: value });
      }
    }
    function accessor(proto, name, get, set) {
      if (proto && !Object.prototype.hasOwnProperty.call(proto, name)) {
        Object.defineProperty(proto, name, { configurable: true, get: get, set: set || function () {} });
      }
    }
    if (el) {
      def(el, 'before', function () {
        var parent = this.parentNode;
        if (!parent) return;
        var nodes = nodesOf(arguments);
        for (var i = 0; i < nodes.length; i++) parent.insertBefore(nodes[i], this);
      });
      def(el, 'after', function () {
        var parent = this.parentNode;
        if (!parent) return;
        var nodes = nodesOf(arguments);
        var next = this.nextSibling;
        for (var i = 0; i < nodes.length; i++) parent.insertBefore(nodes[i], next);
      });
      def(el, 'replaceWith', function () {
        var parent = this.parentNode;
        if (!parent) return;
        var nodes = nodesOf(arguments);
        if (!nodes.length) { parent.removeChild(this); return; }
        parent.replaceChild(nodes[0], this);
        for (var i = 1; i < nodes.length; i++) parent.insertBefore(nodes[i], nodes[i - 1].nextSibling);
      });
      def(el, 'replaceChildren', function () {
        while (this.firstChild) this.removeChild(this.firstChild);
        var nodes = nodesOf(arguments);
        for (var i = 0; i < nodes.length; i++) this.appendChild(nodes[i]);
      });
      def(el, 'insertAdjacentElement', function (position, node) {
        var where = String(position).toLowerCase();
        if (where === 'beforebegin') this.parentNode && this.parentNode.insertBefore(node, this);
        else if (where === 'afterbegin') this.insertBefore(node, this.firstChild);
        else if (where === 'beforeend') this.appendChild(node);
        else if (where === 'afterend') this.parentNode && this.parentNode.insertBefore(node, this.nextSibling);
        else throw new DOMException("Failed to execute 'insertAdjacentElement' on 'Element': The value provided ('" + position + "') is not one of the allowed values.", 'SyntaxError');
        return node;
      });
      accessor(el, 'namespaceURI', function () {
        if (namespaces.has(this)) return namespaces.get(this);
        var root = this.closest('svg,math,foreignobject');
        if (!root || root.localName.toLowerCase() === 'foreignobject' && root !== this) return 'http://www.w3.org/1999/xhtml';
        return root.localName === 'math' ? 'http://www.w3.org/1998/Math/MathML' : 'http://www.w3.org/2000/svg';
      });
      // Attributes are kept by their written name; a namespace finds the one with a prefix too.
      var inNamespace = function (element, namespace, local) {
        local = String(local);
        if (element.hasAttribute(local)) return local;
        var names = namespace ? element.getAttributeNames() : [];
        for (var i = 0; i < names.length; i++) if (names[i].slice(names[i].indexOf(':') + 1) === local.toLowerCase()) return names[i];
        return null;
      };
      def(el, 'setAttributeNS', function (namespace, name, value) { this.setAttribute(name, value); });
      def(el, 'getAttributeNS', function (namespace, local) {
        var name = inNamespace(this, namespace, local);
        return name === null ? null : this.getAttribute(name);
      });
      def(el, 'hasAttributeNS', function (namespace, local) { return inNamespace(this, namespace, local) !== null; });
      def(el, 'removeAttributeNS', function (namespace, local) {
        var name = inNamespace(this, namespace, local);
        if (name !== null) this.removeAttribute(name);
      });
      accessor(el, 'prefix', function () { return null; });
    }
    if (nodeProto) {
      def(nodeProto, 'normalize', function () {
        var child = this.firstChild;
        while (child) {
          var next = child.nextSibling;
          if (child.nodeType === 3) {
            if (child.data === '') this.removeChild(child);
            else if (next && next.nodeType === 3) {
              child.data = child.data + next.data;
              this.removeChild(next);
              continue;
            }
          } else if (child.nodeType === 1) child.normalize();
          child = next;
        }
      });
    }
    var html = window.HTMLElement && window.HTMLElement.prototype;
    if (html) {
      var reflected = { title: 'string', lang: 'string', dir: 'string', accessKey: 'string', autocapitalize: 'string' };
      Object.keys(reflected).forEach(function (name) {
        accessor(html, name, function () { return this.getAttribute(name.toLowerCase()) || ''; },
          function (value) { this.setAttribute(name.toLowerCase(), String(value)); });
      });
      var flags = { draggable: 'draggable', spellcheck: 'spellcheck' };
      Object.keys(flags).forEach(function (name) {
        accessor(html, name, function () { return this.getAttribute(flags[name]) === 'true'; },
          function (value) { this.setAttribute(flags[name], value ? 'true' : 'false'); });
      });
      accessor(html, 'tabIndex', function () {
        var attr = this.getAttribute('tabindex');
        if (attr !== null && !isNaN(parseInt(attr, 10))) return parseInt(attr, 10);
        var tag = this.tagName;
        return ['A', 'AREA', 'BUTTON', 'INPUT', 'SELECT', 'TEXTAREA', 'IFRAME', 'SUMMARY'].indexOf(tag) >= 0 ? 0 : -1;
      }, function (value) { this.setAttribute('tabindex', String(value)); });
      accessor(html, 'contentEditable', function () { return this.getAttribute('contenteditable') || 'inherit'; },
        function (value) { this.setAttribute('contenteditable', String(value)); });
      accessor(html, 'isContentEditable', function () {
        var v = this.getAttribute('contenteditable');
        return v === '' || v === 'true' || v === 'plaintext-only';
      });
      accessor(html, 'inert', function () { return this.hasAttribute('inert'); },
        function (value) { if (value) this.setAttribute('inert', ''); else this.removeAttribute('inert'); });
      accessor(html, 'outerText', function () { return this.textContent; }, function (value) { this.textContent = value; });
    }
    var text = window.Text && window.Text.prototype;
    def(text, 'splitText', function (offset) {
      var rest = this.data.slice(offset);
      this.data = this.data.slice(0, offset);
      var tail = document.createTextNode(rest);
      if (this.parentNode) this.parentNode.insertBefore(tail, this.nextSibling);
      return tail;
    });
    // Document and window members that pages probe for.
    accessor(window.Document && window.Document.prototype, 'scrollingElement', function () { return document.documentElement; });
    accessor(window.Document && window.Document.prototype, 'lastModified', function () { return ''; });
    accessor(window.Document && window.Document.prototype, 'dir', function () { return ''; });
    def(window.Document && window.Document.prototype, 'getElementsByName', function (name) {
      return document.querySelectorAll('[name="' + String(name).replace(/"/g, '\\"') + '"]');
    });
    def(window.Document && window.Document.prototype, 'execCommand', function () { return false; });
    accessor(window.Document && window.Document.prototype, 'fullscreenElement', function () { return null; });
    accessor(window.Event && window.Event.prototype, 'srcElement', function () { return this.target; });
    accessor(window.Event && window.Event.prototype, 'returnValue', function () { return !this.defaultPrevented; },
      function (value) { if (!value) this.preventDefault(); });
    accessor(window.Event && window.Event.prototype, 'cancelBubble', function () { return !!this.__cancelBubble; },
      function (value) { if (value) this.stopPropagation(); this.__cancelBubble = !!value; });
    accessor(window.Event && window.Event.prototype, 'composed', function () { return !!this.__composed; });
    if (typeof window.trustedTypes === 'undefined') {
      // Strings stand in for TrustedHTML/TrustedScript/TrustedScriptURL values. A policy only has the
      // conversion methods its rules name, as in browsers, and a method's result is what its rule returns.
      var ttConvert = function (rule) {
        return function (input) { return String(rule(String(input))); };
      };
      window.trustedTypes = {
        createPolicy: function (name, rules) {
          rules = rules || {};
          var policy = { name: String(name) };
          if (typeof rules.createHTML === 'function') policy.createHTML = ttConvert(rules.createHTML);
          if (typeof rules.createScript === 'function') policy.createScript = ttConvert(rules.createScript);
          if (typeof rules.createScriptURL === 'function') policy.createScriptURL = ttConvert(rules.createScriptURL);
          return policy;
        },
        isHTML: function () { return false; },
        isScript: function () { return false; },
        isScriptURL: function () { return false; },
        getAttributeType: function () { return null; },
        getPolicyNames: function () { return []; },
        emptyHTML: '',
        emptyScript: '',
        defaultPolicy: null
      };
    }
    if (typeof window.reportError !== 'function') {
      window.reportError = function (error) { console.error(error); };
    }
    ['onerror', 'onload', 'onunload', 'onbeforeunload', 'onresize', 'onscroll', 'onpopstate', 'onhashchange', 'onmessage'].forEach(function (name) {
      if (!(name in window)) window[name] = null;
    });
    if (typeof window.getSelection !== 'function' && typeof document.getSelection === 'function') {
      window.getSelection = function () { return document.getSelection(); };
    }
  })();

  // Element.localName: the lowercase tag name without a prefix. Polymer's template parser decides
  // what a node is (a template, a slot, a textarea) by it, so without it insertion points are missed.
  if (typeof Element !== 'undefined' && !Object.prototype.hasOwnProperty.call(Element.prototype, 'localName')) {
    Object.defineProperty(Element.prototype, 'localName', {
      configurable: true,
      get: function () { return String(this.tagName).toLowerCase(); }
    });
  }
  // CharacterData.length: the number of UTF-16 units in the data (Text and Comment nodes).
  ['CharacterData', 'Text', 'Comment'].forEach(function (name) {
    var proto = typeof window[name] === 'function' && window[name].prototype;
    if (proto && !Object.prototype.hasOwnProperty.call(proto, 'length')) {
      Object.defineProperty(proto, 'length', {
        configurable: true,
        get: function () { return String(this.data).length; }
      });
    }
  });
  // Element.hasAttributes(): whether the element has any attribute (Polymer's template parser checks it
  // before reading ids, so a missing method leaves a template's `$` map empty).
  if (typeof Element !== 'undefined' && typeof Element.prototype.hasAttributes !== 'function') {
    Element.prototype.hasAttributes = function () {
      return this.getAttributeNames().length > 0;
    };
  }
  // Element.toggleAttribute: adds the attribute with an empty value or removes it; `force`
  // pins the result. Returns whether the attribute is present afterwards.
  if (typeof Element !== 'undefined' && typeof Element.prototype.toggleAttribute !== 'function') {
    Element.prototype.toggleAttribute = function (name, force) {
      var has = this.hasAttribute(name);
      var want = force === undefined ? !has : !!force;
      if (want && !has) this.setAttribute(name, '');
      if (!want && has) this.removeAttribute(name);
      return want;
    };
  }
})();
