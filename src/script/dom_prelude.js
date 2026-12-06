// Runs once per page, before the page's own scripts. Events and timers
// live here as plain JavaScript; the host fires them by calling
// __celeris_fire / __celeris_run_timer.
(function () {
  var listeners = [];
  var timers = [];
  var nextTimer = 1;

  if (!console.error) console.error = console.log;
  if (!console.warn) console.warn = console.log;
  if (!console.info) console.info = console.log;
  if (!console.debug) console.debug = console.log;

  function Event(type, init) {
    this.type = String(type);
    this.bubbles = !!(init && init.bubbles);
    this.cancelable = !!(init && init.cancelable);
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
    var path = [];
    for (var node = this.target; node; node = node.parentNode) path.push(node);
    if (path.length && path[path.length - 1] === document) path.push(window);
    return path;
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
  // Namespaced elements are created by their local name; SVG keeps its case.
  document.createElementNS = function (namespace, qualifiedName) {
    var name = String(qualifiedName);
    var local = name.indexOf(':') >= 0 ? name.slice(name.indexOf(':') + 1) : name;
    var element = document.createElement(local);
    return element;
  };

  function addEventListener(type, listener, options) {
    if (!listener) return;
    type = String(type);
    // `signal`: an already aborted signal adds nothing, and aborting it later removes the listener.
    var signal = options && typeof options === 'object' ? options.signal : undefined;
    if (signal) {
      if (signal.aborted) return;
      var owner = this;
      signal.addEventListener('abort', function () { removeEventListener.call(owner, type, listener); });
    }
    for (var i = 0; i < listeners.length; i++) {
      var entry = listeners[i];
      if (entry.target === this && entry.type === type && entry.listener === listener) return;
    }
    listeners.push({
      target: this,
      type: type,
      listener: listener,
      once: !!(options && typeof options === 'object' && options.once)
    });
  }

  function removeEventListener(type, listener) {
    type = String(type);
    for (var i = listeners.length - 1; i >= 0; i--) {
      var entry = listeners[i];
      if (entry.target === this && entry.type === type && entry.listener === listener) listeners.splice(i, 1);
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

  function invoke(target, event) {
    event.currentTarget = target;
    var handler = target['on' + event.type];
    if (typeof handler === 'function') {
      try {
        if (handler.call(target, event) === false) event.preventDefault();
      } catch (error) { report(error); }
    }
    var current = listeners.slice();
    for (var i = 0; i < current.length; i++) {
      if (event.__stopNow) return;
      var entry = current[i];
      if (entry.target !== target || entry.type !== event.type) continue;
      if (entry.once) removeEventListener.call(target, entry.type, entry.listener);
      try {
        if (typeof entry.listener === 'function') entry.listener.call(target, event);
        else if (entry.listener && typeof entry.listener.handleEvent === 'function') entry.listener.handleEvent(event);
      } catch (error) { report(error); }
    }
  }

  function dispatchEvent(event) {
    event.target = this;
    var path = [this];
    if (event.bubbles) {
      var node = this;
      while (node && node !== document && node !== window) {
        node = node.parentNode;
        if (node) path.push(node);
      }
      if (path[path.length - 1] === document) path.push(window);
    }
    for (var i = 0; i < path.length; i++) {
      invoke(path[i], event);
      if (event.__stop) break;
    }
    event.currentTarget = null;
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
      timers.push({ id: id, callback: callback, delay: wait, period: wait, due: Date.now() + wait, args: args, repeat: repeat, order: id, site: callSite() });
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
    for (var i = 0; i < timers.length; i++) if (timers[i].id === id) timers[i].message = true;
    return id;
  };
  function clearTimer(id) {
    for (var i = timers.length - 1; i >= 0; i--) if (timers[i].id === id) timers.splice(i, 1);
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
  window.requestAnimationFrame = function (callback) { return addTimer(callback, 16, [0], false); };
  window.cancelAnimationFrame = clearTimer;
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
    var best = -1;
    for (var i = 0; i < timers.length; i++) {
      var timer = timers[i];
      if (timer.due > now) continue;
      if (best < 0 || timer.due < timers[best].due || (timer.due === timers[best].due && timer.order < timers[best].order)) best = i;
    }
    if (best < 0) return false;
    var next = timers.splice(best, 1)[0];
    // An interval runs again one period later, under the same id, until cleared.
    if (next.repeat) timers.push({ id: next.id, callback: next.callback, delay: Infinity, period: next.period, due: now + next.period, args: next.args, repeat: true, order: nextTimer++, site: next.site });
    window.__celeris_last_task = 'timer ' + next.site + ' :: ' + (next.callback.name || 'anonymous');
    try { next.callback.apply(window, next.args); } catch (error) { report(error); }
    return true;
  };

  window.__celeris_run_timer = function (maxDelay, messagesOnly) {
    var best = -1;
    for (var i = 0; i < timers.length; i++) {
      var timer = timers[i];
      if (timer.delay > maxDelay) continue;
      if (messagesOnly && !timer.message) continue;
      if (best < 0 || timer.delay < timers[best].delay || (timer.delay === timers[best].delay && timer.order < timers[best].order)) best = i;
    }
    if (best < 0) return false;
    var next = timers.splice(best, 1)[0];
    // Load-time drains see an interval once; its later runs come by the clock.
    if (next.repeat) timers.push({ id: next.id, callback: next.callback, delay: Infinity, period: next.period, due: Date.now() + next.period, args: next.args, repeat: true, order: nextTimer++, site: next.site });
    window.__celeris_last_task = 'timer ' + next.site + ' :: ' + (next.callback.name || 'anonymous');
    try { next.callback.apply(window, next.args); } catch (error) { report(error); }
    return true;
  };

  // DOMImplementation. A created document is a detached html/head/body
  // tree with the Document members libraries use to parse markup into it
  // (jQuery.parseHTML, template engines); its nodes live in this page's
  // node store, so their ownerDocument is the page document.
  function createdDocument(html, head, body) {
    return {
      nodeType: 9,
      nodeName: '#document',
      documentElement: html,
      head: head,
      body: body,
      childNodes: [html],
      firstChild: html,
      createElement: function (name) { return document.createElement(name); },
      createTextNode: function (text) { return document.createTextNode(text); },
      createComment: function (text) { return document.createComment(text); },
      createDocumentFragment: function () { return document.createDocumentFragment(); },
      querySelector: function (selector) { return html.querySelector(selector); },
      querySelectorAll: function (selector) { return html.querySelectorAll(selector); },
      getElementsByTagName: function (name) { return html.getElementsByTagName(name); },
      getElementById: function (id) { return html.querySelector('#' + id); },
      implementation: document.implementation
    };
  }
  document.implementation = {
    createHTMLDocument: function (title) {
      var html = document.createElement('html');
      var head = document.createElement('head');
      var body = document.createElement('body');
      html.appendChild(head);
      html.appendChild(body);
      if (title !== undefined) {
        var element = document.createElement('title');
        element.textContent = String(title);
        head.appendChild(element);
      }
      return createdDocument(html, head, body);
    },
    hasFeature: function () { return true; }
  };

  document.readyState = 'loading';

  // `attributes` as a NamedNodeMap-like object: indexed and named access to Attr-like objects.
  var elementProto = document.createElement('div');
  while (elementProto && !Object.prototype.hasOwnProperty.call(elementProto, 'getAttribute')) {
    elementProto = Object.getPrototypeOf(elementProto);
  }
  Object.defineProperty(elementProto, 'attributes', {
    configurable: true,
    get: function () {
      var names = this.getAttributeNames();
      var map = { length: names.length };
      var list = [];
      for (var i = 0; i < names.length; i++) {
        var value = this.getAttribute(names[i]);
        var attr = { name: names[i], localName: names[i], nodeName: names[i], nodeValue: value, value: value, specified: true, nodeType: 2 };
        list.push(attr);
        map[i] = attr;
        if (!(names[i] in map)) map[names[i]] = attr;
      }
      Object.defineProperty(map, 'item', { value: function (index) { return list[index] || null; } });
      Object.defineProperty(map, 'getNamedItem', {
        value: function (name) {
          for (var j = 0; j < list.length; j++) if (list[j].name === name) return list[j];
          return null;
        }
      });
      return map;
    }
  });

  // Node lists from the host are arrays; NodeList and HTMLCollection also have item(index).
  // It is added as a non-enumerable property of each list the query methods return.
  function withItem(list) {
    if (list && typeof list === 'object' && typeof list.item !== 'function') {
      Object.defineProperty(list, 'item', {
        configurable: true,
        value: function (index) { return this[index] === undefined ? null : this[index]; }
      });
    }
    return list;
  }
  var listMethods = ['querySelectorAll', 'getElementsByClassName', 'getElementsByTagName', 'getElementsByName'];
  var listOwners = [document];
  var listProto = window.Element && window.Element.prototype;
  while (listProto && !Object.prototype.hasOwnProperty.call(listProto, 'querySelectorAll')) {
    listProto = Object.getPrototypeOf(listProto);
  }
  if (listProto) listOwners.push(listProto);
  for (var o = 0; o < listOwners.length; o++) {
    for (var m = 0; m < listMethods.length; m++) {
      (function (owner, name) {
        var original = owner[name];
        if (typeof original !== 'function') return;
        owner[name] = function () { return withItem(original.apply(this, arguments)); };
      })(listOwners[o], listMethods[m]);
    }
  }

  // Nodes live in one document here, so importing and adopting keep the node as it is.
  if (typeof document.importNode !== 'function') {
    document.importNode = function (node, deep) { return node.cloneNode(!!deep); };
  }
  if (typeof document.adoptNode !== 'function') {
    document.adoptNode = function (node) { return node; };
  }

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

  // Element.localName: the lowercase tag name without a prefix. Polymer's template parser decides
  // what a node is (a template, a slot, a textarea) by it, so without it insertion points are missed.
  if (typeof Element !== 'undefined' && !Object.prototype.hasOwnProperty.call(Element.prototype, 'localName')) {
    Object.defineProperty(Element.prototype, 'localName', {
      configurable: true,
      get: function () { return String(this.tagName).toLowerCase(); }
    });
  }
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
