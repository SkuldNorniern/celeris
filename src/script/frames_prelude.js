// Messages between windows, and MessageChannel. A frame's `window.parent` and `top` post to the
// page that embeds it; a page's iframe `contentWindow` posts to that frame. The host carries the
// text between the browsers (lib.rs `Browser::pump`); delivery here is a `message` event on window,
// with `source` naming the other side. A MessagePort sent along keeps working from the other side:
// what is posted to it travels over the same link.
(function () {
  var clone = window.__celeris_clone;

  function messageEvent(data, ports) {
    return new MessageEvent('message', { data: data, origin: '', lastEventId: '', source: null, ports: ports || [] });
  }

  // ---- MessagePort ----------------------------------------------------------
  // A port posts to its `__peer`, a function of the data and the ports with it. What arrives waits
  // in `__queue` until the port is started. A port sent to another window has a `__sent` function
  // that passes on what arrives.
  function MessagePort() { throw new TypeError('Illegal constructor'); }
  MessagePort.prototype = Object.create(EventTarget.prototype);
  MessagePort.prototype.constructor = MessagePort;
  function makePort() {
    var port = Object.create(MessagePort.prototype);
    port.__peer = null;
    port.__queue = [];
    port.__started = false;
    port.__handler = null;
    port.__sent = null;
    port.__listened = false;
    return port;
  }
  function deliver(port, data, ports) {
    if (port.__sent) { port.__sent(data, ports); return; }
    if (!port.__started) { port.__queue.push([data, ports]); return; }
    __celeris_post_message_task(function () {
      if (port.__sent) { port.__sent(data, ports); return; }
      if (!port.__started) return;
      var event = messageEvent(data, ports);
      if (port.__listened) port.dispatchEvent(event);
      if (typeof port.__handler === 'function') port.__handler.call(port, event);
    });
  }
  MessagePort.prototype.postMessage = function (data, options) {
    var ports = transferred(options);
    if (ports.indexOf(this) >= 0) throw new DOMException("Failed to execute 'postMessage' on 'MessagePort': Port at index 0 contains the source port.", 'DataCloneError');
    if (this.__peer && !this.__sent) this.__peer(data, ports);
  };
  MessagePort.prototype.start = function () {
    if (this.__started || this.__sent) return;
    this.__started = true;
    var queue = this.__queue;
    this.__queue = [];
    for (var i = 0; i < queue.length; i++) deliver(this, queue[i][0], queue[i][1]);
  };
  MessagePort.prototype.close = function () {
    this.__peer = null;
    this.__started = false;
    this.__queue = [];
  };
  MessagePort.prototype.addEventListener = function (type) {
    if (type === 'message') this.__listened = true;
    return EventTarget.prototype.addEventListener.apply(this, arguments);
  };
  Object.defineProperty(MessagePort.prototype, 'onmessage', {
    configurable: true, enumerable: true,
    get: function () { return this.__handler; },
    set: function (handler) { this.__handler = handler; this.start(); }
  });
  function MessageChannel() {
    var a = makePort(), b = makePort();
    a.__peer = function (data, ports) { deliver(b, data, ports); };
    b.__peer = function (data, ports) { deliver(a, data, ports); };
    this.port1 = a;
    this.port2 = b;
  }
  window.MessagePort = MessagePort;
  window.MessageChannel = MessageChannel;

  // The ports in a transfer list, or in the options that hold one.
  function transferred(options) {
    var list = Array.isArray(options) ? options : options && options.transfer;
    return Array.isArray(list) ? list.filter(function (item) { return item instanceof MessagePort; }) : [];
  }

  // ---- Between windows ------------------------------------------------------
  // `node` is the frame's iframe element, or 0 for the page that embeds this one. A message is JSON:
  // the encoded `data`, the sender's `origin`, the origin it is for (`to`), the ids of the ports sent
  // with it, and the `port` it was posted to when that is not the window.
  var routes = {};
  var nextPort = 1;
  function send(node, message, data, ports) {
    message.data = clone.encode(data);
    message.ports = ports.map(function (port) { return sendPort(node, port); });
    __celeris_frame_send(node, JSON.stringify(message));
  }
  // Both ends number the ports they send, so the ids say which end it was.
  function sendPort(node, port) {
    var id = (node === 0 ? 'c' : 'p') + nextPort++;
    routes[node + ':' + id] = function (data, ports) { if (port.__peer) port.__peer(data, ports); };
    port.__sent = function (data, ports) { send(node, { port: id }, data, ports); };
    var queue = port.__queue;
    port.__queue = [];
    queue.forEach(function (item) { port.__sent(item[0], item[1]); });
    return id;
  }
  function receivePort(node, id) {
    var port = makePort();
    port.__peer = function (data, ports) { send(node, { port: id }, data, ports); };
    routes[node + ':' + id] = function (data, ports) { deliver(port, data, ports); };
    return port;
  }
  function originOf(target) {
    if (target === undefined || target === null || target === '*') return '*';
    if (target === '/') return window.origin;
    try { return new URL(String(target)).origin; } catch (e) {
      throw new DOMException("Failed to execute 'postMessage' on 'Window': Invalid target origin '" + target + "' in a call to 'postMessage'.", 'SyntaxError');
    }
  }
  // The window at the other end of a link, as this page sees it.
  function remoteWindow(node) {
    var remote = {
      postMessage: function (data, target, transfer) {
        var options = target !== null && typeof target === 'object' ? target : { targetOrigin: target, transfer: transfer };
        send(node, { origin: window.origin, to: originOf(options.targetOrigin) }, data, transferred(options));
      },
      focus: function () {},
      blur: function () {},
      closed: false,
      length: 0
    };
    remote.window = remote.self = remote.frames = remote;
    return remote;
  }

  var frameWindows = {};
  function frameWindow(node) {
    if (!frameWindows[node]) {
      frameWindows[node] = remoteWindow(node);
      frameWindows[node].parent = window;
      frameWindows[node].top = window.top;
    }
    return frameWindows[node];
  }

  // Scripts add a blank iframe to get built-ins no page script changed. Blank frames have no realm
  // of their own here, so their window hands out this page's.
  var builtins = ['JSON', 'Object', 'Array', 'Function', 'String', 'Number', 'Boolean', 'Symbol', 'BigInt', 'Math', 'Date', 'RegExp',
    'Promise', 'Proxy', 'Reflect', 'Map', 'Set', 'WeakMap', 'WeakSet', 'Error', 'TypeError', 'RangeError', 'SyntaxError',
    'ArrayBuffer', 'DataView', 'Int8Array', 'Uint8Array', 'Uint8ClampedArray', 'Int16Array', 'Uint16Array', 'Int32Array',
    'Uint32Array', 'Float32Array', 'Float64Array', 'parseInt', 'parseFloat', 'isNaN', 'isFinite', 'encodeURIComponent',
    'decodeURIComponent', 'encodeURI', 'decodeURI', 'escape', 'unescape', 'console', 'performance', 'navigator', 'crypto',
    'setTimeout', 'clearTimeout', 'setInterval', 'clearInterval', 'requestAnimationFrame', 'cancelAnimationFrame',
    'queueMicrotask', 'fetch', 'XMLHttpRequest', 'URL', 'URLSearchParams', 'TextEncoder', 'TextDecoder', 'atob', 'btoa',
    'getComputedStyle', 'matchMedia', 'Node', 'Element', 'HTMLElement', 'Event', 'EventTarget', 'WebAssembly'];
  function shareBuiltins(remote) {
    if (remote.__shared) return;
    Object.defineProperty(remote, '__shared', { value: true });
    builtins.forEach(function (name) {
      var changed = false, own;
      Object.defineProperty(remote, name, {
        configurable: true,
        get: function () { return changed ? own : window[name]; },
        set: function (value) { changed = true; own = value; }
      });
    });
  }
  function isBlank(frame) {
    var src = frame.getAttribute('src');
    return !frame.hasAttribute('srcdoc') && (!src || /^\s*(about:|javascript:)/i.test(src));
  }

  // Set up from the host's flag: a frame's parent is the page that embeds it.
  var parentWindow = window;
  if (typeof __celeris_in_frame === 'boolean' && __celeris_in_frame) {
    parentWindow = remoteWindow(0);
    parentWindow.parent = parentWindow.top = parentWindow;
  }
  window.parent = parentWindow;
  window.top = parentWindow;

  // iframe.contentWindow reads the frame's node from its element.
  var iframeProto = Object.getPrototypeOf(document.createElement('iframe'));
  Object.defineProperty(iframeProto, 'contentWindow', {
    configurable: true,
    get: function () {
      var node = this.__celeris_node();
      if (node === undefined || node < 0) return null;
      var remote = frameWindow(node);
      if (isBlank(this)) shareBuiltins(remote);
      return remote;
    }
  });

  window.postMessage = function (data, target, transfer) {
    var options = target !== null && typeof target === 'object' ? target : { targetOrigin: target, transfer: transfer };
    var to = originOf(options.targetOrigin);
    if (to !== '*' && to !== window.origin) return;
    var event = messageEvent(data, transferred(options));
    event.origin = window.origin;
    event.source = window;
    setTimeout(function () { window.dispatchEvent(event); }, 0);
  };

  // Called by the host with a message from the parent (node 0) or a frame.
  window.__celeris_frame_receive = function (node, text) {
    var message = JSON.parse(text);
    var ports = message.ports.map(function (id) { return receivePort(node, id); });
    var data = clone.decode(message.data);
    if (message.port) {
      var route = routes[node + ':' + message.port];
      if (route) route(data, ports);
      return;
    }
    if (message.to !== '*' && message.to !== window.origin) return;
    var event = messageEvent(data, ports);
    event.origin = message.origin;
    event.source = node === 0 ? parentWindow : frameWindow(node);
    window.dispatchEvent(event);
  };
})();
