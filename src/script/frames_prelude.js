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
  // The element of the frame with this node, if it is still in the page.
  function frameElement(node) {
    return Array.prototype.find.call(document.__celerisEvery('iframe'), function (frame) { return frame.__celeris_node() === node; });
  }
  // The address at the other end of a link, when a page of this origin is there.
  function addressOf(node) {
    var frame = node === 0 ? null : frameElement(node);
    var address = node === 0 ? document.referrer : (frame && frame.src) || 'about:blank';
    if (address === 'about:blank' || (address && new URL(address).origin === window.origin)) return new URL(address);
    throw new DOMException("Blocked a frame with origin '" + window.origin + "' from accessing a cross-origin frame.", 'SecurityError');
  }
  // `location` of the window at the other end: any page may send it elsewhere, only one of its origin may read it.
  function remoteLocation(node) {
    function go(url, replace) {
      __celeris_frame_send(node, JSON.stringify({
        go: new URL(String(url), document.baseURI).href, replace: replace, origin: window.origin,
        active: window.__celeris_user_active === true
      }));
    }
    var location = {
      assign: function (url) { go(url, false); },
      replace: function (url) { go(url, true); },
      reload: function () { go(addressOf(node).href, true); },
      toString: function () { return addressOf(node).href; }
    };
    ['href', 'origin', 'protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'].forEach(function (part) {
      Object.defineProperty(location, part, {
        enumerable: true,
        get: function () { return addressOf(node)[part]; },
        set: part === 'origin' ? undefined : function (value) {
          if (part === 'href') { go(value, false); return; }
          var url = addressOf(node);
          url[part] = value;
          go(url.href, false);
        }
      });
    });
    return location;
  }
  // A window across a link asked this page to go elsewhere. The page around a frame may always send
  // it; a frame may send the page around it when it is of its origin or the user acted, and its
  // sandbox, if any, allows it.
  function goTo(node, message) {
    if (!/^https?:/i.test(message.go)) return;
    if (node !== 0) {
      var frame = frameElement(node);
      var sandbox = frame ? frame.getAttribute('sandbox') : '';
      if (!frame || (sandbox !== null && !/(^|\s)allow-top-navigation(\s|$)/i.test(sandbox) && !(message.active && /allow-top-navigation-by-user-activation/i.test(sandbox)))) return;
      if (message.origin !== window.origin && !message.active) return;
    }
    window.location[message.replace ? 'replace' : 'assign'](message.go);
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
    var location = remoteLocation(node);
    Object.defineProperty(remote, 'location', {
      enumerable: true,
      get: function () { return location; },
      set: function (url) { location.href = url; }
    });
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

  // A blank frame's document. It is the page's to fill and read; it is not laid out.
  function blankDocument(remote, frame) {
    if (!remote.document) {
      var made = document.implementation.createHTMLDocument();
      Object.defineProperty(remote, 'document', { value: made, enumerable: true });
      Object.defineProperty(remote, 'frameElement', { value: frame, configurable: true });
      Object.defineProperty(made, 'defaultView', { value: remote, configurable: true });
    }
    return remote.document;
  }
  // iframe.contentWindow reads the frame's node from its element.
  var iframeProto = Object.getPrototypeOf(document.createElement('iframe'));
  Object.defineProperty(iframeProto, 'contentWindow', {
    configurable: true,
    get: function () {
      var node = this.__celeris_node();
      if (node === undefined || node < 0 || !this.isConnected) return null;
      var remote = frameWindow(node);
      if (isBlank(this)) {
        shareBuiltins(remote);
        blankDocument(remote, this);
      }
      return remote;
    }
  });
  // The document of a frame with an address is in a browser of its own, out of reach like one of another origin.
  Object.defineProperty(iframeProto, 'contentDocument', {
    configurable: true, enumerable: true,
    get: function () { return this.isConnected && isBlank(this) ? this.contentWindow.document : null; }
  });
  iframeProto.getSVGDocument = function getSVGDocument() { return null; };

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
    if (message.go) { goTo(node, message); return; }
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
