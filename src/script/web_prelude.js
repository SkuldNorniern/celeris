// Runs after the DOM prelude: the parts of the Web platform that pages
// expect on `window` before their own code starts. The host sets
// `__celeris_page_url` to the document's URL first.
(function () {
  var pageUrl = typeof __celeris_page_url === 'string' ? __celeris_page_url : 'about:blank';

  function define(target, name, value) {
    if (target[name] === undefined) target[name] = value;
  }

  // `Object.prototype.toString.call(window)` is "[object Window]"; libraries
  // (jQuery.isPlainObject) rely on it to tell the window from plain objects.
  Object.defineProperty(window, Symbol.toStringTag, { value: 'Window', configurable: true });

  // ---- URL and URLSearchParams ------------------------------------------
  // Parsing is the engine's WHATWG URL parser (`__celeris_url_parse`);
  // a URL object keeps the parsed record and reparses through the host
  // on every setter.

  // application/x-www-form-urlencoded, as URLSearchParams writes it.
  function formEncode(text) {
    return encodeURIComponent(text).replace(/[!'()~]/g, function (c) {
      return '%' + c.charCodeAt(0).toString(16).toUpperCase();
    }).replace(/%20/g, '+');
  }
  // Lenient percent-decoding: invalid sequences stay as written.
  function formDecode(text) {
    return text.replace(/\+/g, ' ').replace(/(%[0-9A-Fa-f]{2})+/g, function (run) {
      try { return decodeURIComponent(run); } catch (e) { return run; }
    });
  }

  function URLSearchParams(init) {
    this.__list = [];
    this.__url = null;
    if (init === undefined || init === null) return;
    if (typeof init === 'object') {
      if (init instanceof URLSearchParams) {
        for (var k = 0; k < init.__list.length; k++) this.__list.push([init.__list[k][0], init.__list[k][1]]);
      } else if (typeof init[Symbol.iterator] === 'function') {
        var source = Array.from(init);
        for (var i = 0; i < source.length; i++) {
          if (!source[i] || source[i].length !== 2) throw new TypeError("Failed to construct 'URLSearchParams': Sequence initializer must only contain pair elements");
          this.__list.push([String(source[i][0]), String(source[i][1])]);
        }
      } else {
        var keys = Object.keys(init);
        for (var j = 0; j < keys.length; j++) this.__list.push([keys[j], String(init[keys[j]])]);
      }
      return;
    }
    this.__parse(String(init));
  }
  URLSearchParams.prototype.__parse = function (text) {
    this.__list = [];
    if (text.charAt(0) === '?') text = text.slice(1);
    if (!text) return;
    var parts = text.split('&');
    for (var i = 0; i < parts.length; i++) {
      if (!parts[i]) continue;
      var eq = parts[i].indexOf('=');
      var name = eq < 0 ? parts[i] : parts[i].slice(0, eq);
      var value = eq < 0 ? '' : parts[i].slice(eq + 1);
      this.__list.push([formDecode(name), formDecode(value)]);
    }
  };
  URLSearchParams.prototype.__update = function () {
    if (this.__url) this.__url.__set('query', this.toString());
  };
  URLSearchParams.prototype.append = function (name, value) {
    this.__list.push([String(name), String(value)]);
    this.__update();
  };
  URLSearchParams.prototype['delete'] = function (name, value) {
    name = String(name);
    var match = value === undefined ? null : String(value);
    this.__list = this.__list.filter(function (pair) { return pair[0] !== name || (match !== null && pair[1] !== match); });
    this.__update();
  };
  URLSearchParams.prototype.get = function (name) {
    name = String(name);
    for (var i = 0; i < this.__list.length; i++) if (this.__list[i][0] === name) return this.__list[i][1];
    return null;
  };
  URLSearchParams.prototype.getAll = function (name) {
    name = String(name);
    var out = [];
    for (var i = 0; i < this.__list.length; i++) if (this.__list[i][0] === name) out.push(this.__list[i][1]);
    return out;
  };
  URLSearchParams.prototype.has = function (name, value) {
    name = String(name);
    var match = value === undefined ? null : String(value);
    for (var i = 0; i < this.__list.length; i++) {
      if (this.__list[i][0] === name && (match === null || this.__list[i][1] === match)) return true;
    }
    return false;
  };
  URLSearchParams.prototype.set = function (name, value) {
    name = String(name);
    value = String(value);
    var found = false;
    var out = [];
    for (var i = 0; i < this.__list.length; i++) {
      if (this.__list[i][0] !== name) out.push(this.__list[i]);
      else if (!found) { out.push([name, value]); found = true; }
    }
    if (!found) out.push([name, value]);
    this.__list = out;
    this.__update();
  };
  URLSearchParams.prototype.sort = function () {
    // Stable, by UTF-16 code units of the names.
    this.__list = this.__list.map(function (pair, i) { return [pair, i]; }).sort(function (a, b) {
      return a[0][0] < b[0][0] ? -1 : a[0][0] > b[0][0] ? 1 : a[1] - b[1];
    }).map(function (entry) { return entry[0]; });
    this.__update();
  };
  URLSearchParams.prototype.forEach = function (callback, thisArg) {
    for (var i = 0; i < this.__list.length; i++) callback.call(thisArg, this.__list[i][1], this.__list[i][0], this);
  };
  URLSearchParams.prototype.keys = function () {
    return this.__list.map(function (pair) { return pair[0]; })[Symbol.iterator]();
  };
  URLSearchParams.prototype.values = function () {
    return this.__list.map(function (pair) { return pair[1]; })[Symbol.iterator]();
  };
  URLSearchParams.prototype.entries = function () {
    return this.__list.map(function (pair) { return [pair[0], pair[1]]; })[Symbol.iterator]();
  };
  URLSearchParams.prototype[Symbol.iterator] = URLSearchParams.prototype.entries;
  URLSearchParams.prototype.toString = function () {
    return this.__list.map(function (pair) { return formEncode(pair[0]) + '=' + formEncode(pair[1]); }).join('&');
  };
  Object.defineProperty(URLSearchParams.prototype, 'size', {
    get: function () { return this.__list.length; }, configurable: true
  });

  function URL(url, base) {
    if (!(this instanceof URL)) throw new TypeError("Failed to construct 'URL': Please use the 'new' operator.");
    var record = __celeris_url_parse(String(url), base === undefined ? undefined : String(base));
    if (record === null) throw new TypeError("Failed to construct 'URL': Invalid URL");
    this.__record = record;
    var params = new URLSearchParams(record.search);
    params.__url = this;
    this.__params = params;
  }
  URL.prototype.__set = function (component, value) {
    var record = __celeris_url_set(this.__record.href, component, String(value));
    if (record === null) return;
    this.__record = record;
    if (component !== 'query') this.__params.__parse(record.search);
  };
  ['protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'href'].forEach(function (name) {
    Object.defineProperty(URL.prototype, name, {
      get: function () { return this.__record[name]; },
      set: function (value) { this.__set(name, value); },
      enumerable: true,
      configurable: true
    });
  });
  Object.defineProperty(URL.prototype, 'origin', { get: function () { return this.__record.origin; }, enumerable: true, configurable: true });
  Object.defineProperty(URL.prototype, 'searchParams', { get: function () { return this.__params; }, enumerable: true, configurable: true });
  URL.prototype.toString = function () { return this.__record.href; };
  URL.prototype.toJSON = function () { return this.__record.href; };
  URL.canParse = function (url, base) {
    return __celeris_url_parse(String(url), base === undefined ? undefined : String(base)) !== null;
  };
  URL.parse = function (url, base) {
    try { return new URL(url, base); } catch (e) { return null; }
  };
  window.URL = URL;
  window.webkitURL = URL;
  window.URLSearchParams = URLSearchParams;

  // Hyperlink URL attributes on <a> and <area>: `a.hostname`, `a.pathname` and the rest resolve the
  // href against the document URL, so an anchor works as a URL parser (React and analytics code do this).
  (function () {
    var protos = [window.HTMLAnchorElement, window.HTMLAreaElement]
      .map(function (ctor) { return ctor && ctor.prototype; })
      .filter(Boolean);
    function parts(el) {
      var raw = el.getAttribute('href');
      if (raw === null) return { raw: null, record: null };
      return { raw: raw, record: __celeris_url_parse(raw, document.baseURI) };
    }
    protos.forEach(function (proto) {
      Object.defineProperty(proto, 'href', {
        configurable: true,
        enumerable: true,
        get: function () {
          var p = parts(this);
          if (p.raw === null) return '';
          return p.record === null ? p.raw : p.record.href;
        },
        set: function (value) { this.setAttribute('href', String(value)); }
      });
      ['protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin'].forEach(function (name) {
        Object.defineProperty(proto, name, {
          configurable: true,
          enumerable: true,
          get: function () {
            var p = parts(this);
            return p.record === null ? '' : p.record[name];
          },
          set: function (value) {
            if (name === 'origin') return;
            var p = parts(this);
            if (p.record === null) return;
            var next = __celeris_url_set(p.record.href, name, String(value));
            if (next !== null) this.setAttribute('href', next.href);
          }
        });
      });
      Object.defineProperty(proto, 'toString', {
        configurable: true,
        writable: true,
        value: function () { return this.href; }
      });
    });
  })();

  // GlobalEventHandlers: `onclick`, `oninput` and the rest exist as accessors on the window, the document
  // and every element, so `"oninput" in document` holds (React and others pick their code path by that test).
  // Assigning a function registers one listener per event type; the handler is called with the target as `this`.
  (function () {
    var names = [
      'abort', 'animationend', 'animationiteration', 'animationstart', 'auxclick', 'beforeinput', 'blur',
      'cancel', 'canplay', 'canplaythrough', 'change', 'click', 'close', 'compositionend', 'compositionstart',
      'compositionupdate', 'contextmenu', 'copy', 'cut', 'dblclick', 'drag', 'dragend', 'dragenter',
      'dragleave', 'dragover', 'dragstart', 'drop', 'durationchange', 'emptied', 'ended', 'error', 'focus',
      'focusin', 'focusout', 'formdata', 'gotpointercapture', 'input', 'invalid', 'keydown', 'keypress',
      'keyup', 'load', 'loadeddata', 'loadedmetadata', 'loadstart', 'lostpointercapture', 'mousedown',
      'mouseenter', 'mouseleave', 'mousemove', 'mouseout', 'mouseover', 'mouseup', 'paste', 'pause', 'play',
      'playing', 'pointercancel', 'pointerdown', 'pointerenter', 'pointerleave', 'pointermove', 'pointerout',
      'pointerover', 'pointerup', 'progress', 'ratechange', 'reset', 'resize', 'scroll', 'scrollend',
      'securitypolicyviolation', 'seeked', 'seeking', 'select', 'selectionchange', 'selectstart', 'slotchange',
      'stalled', 'submit', 'suspend', 'timeupdate', 'toggle',
      'transitioncancel', 'transitionend', 'transitionrun', 'transitionstart', 'volumechange',
      'waiting', 'webkitanimationend', 'webkitanimationiteration', 'webkitanimationstart', 'webkittransitionend',
      'wheel', 'message', 'messageerror', 'hashchange', 'popstate', 'pagehide', 'pageshow', 'beforeunload',
      'unload', 'online', 'offline', 'storage', 'readystatechange', 'visibilitychange'
    ];
    var targets = [
      window.EventTarget && EventTarget.prototype, window.Node && Node.prototype,
      window.Element && Element.prototype, window.HTMLElement && HTMLElement.prototype,
      window.Document && Document.prototype, window, document
    ].filter(Boolean);
    function slotsOf(target) {
      if (!Object.prototype.hasOwnProperty.call(target, '__celeris_handlers')) {
        Object.defineProperty(target, '__celeris_handlers', { value: {}, configurable: true });
      }
      return target.__celeris_handlers;
    }
    var source = window.__celeris_handler_source;
    delete window.__celeris_handler_source;
    function install(proto, type) {
      var name = 'on' + type;
      var own = Object.getOwnPropertyDescriptor(proto, name);
      if (own && (!own.configurable || !('value' in own))) return;
      if (own) delete proto[name];
      Object.defineProperty(proto, name, {
        configurable: true,
        enumerable: true,
        get: function () {
          if (source.isWindowEvent(this, type)) return window[name];
          var handler = Object.prototype.hasOwnProperty.call(this, '__celeris_handlers') ? this.__celeris_handlers[name] : undefined;
          return handler === undefined ? source.of(this, type) : handler;
        },
        set: function (value) {
          // Dispatch (dom_prelude `invoke`) calls `this['on' + type]` before the listeners, so the slot only stores.
          if (source.isWindowEvent(this, type)) window[name] = value;
          else slotsOf(this)[name] = typeof value === 'function' ? value : null;
        }
      });
    }
    targets.forEach(function (target) {
      names.forEach(function (name) { install(target, name); });
    });
  })();

  function pageOrigin() {
    var record = __celeris_url_parse(pageUrl);
    return record === null ? 'null' : record.origin;
  }

  // ---- location and history ---------------------------------------------
  // Navigation is the browser's: `location` changes ask the host to load a
  // URL, and same-document changes (`pushState`, fragments) tell it the
  // new address. History entries this document created are tracked here;
  // going further back or forward is handed to the browser.

  var current = new URL(__celeris_url_parse(pageUrl) === null ? 'about:blank' : pageUrl);
  var entries = [{ state: null, url: current.href }];
  var index = 0;

  function setDocumentUrl(href) {
    current = new URL(href);
    document.URL = current.href;
    document.documentURI = current.href;
  }

  // document.baseURI: the page's address, or the first <base href> resolved against it.
  Object.defineProperty(document, 'baseURI', {
    configurable: true,
    get: function () {
      var base = document.head && document.head.querySelector('base[href]');
      var href = base ? base.getAttribute('href') : '';
      try { return new URL(href, current.href).href; } catch (e) { return current.href; }
    }
  });

  // Scrolls to what a fragment names; `#` and `#top` name the top of the page.
  function toFragment(hash) {
    var name = hash.slice(1);
    try { name = decodeURIComponent(name); } catch (e) {}
    var target = name === '' ? null : document.getElementById(name) || document.querySelector('a[name="' + name.replace(/["\\]/g, '\\$&') + '"]');
    if (target) target.scrollIntoView();
    else if (/^(top)?$/i.test(name)) window.scrollTo(0, 0);
  }

  function navigate(target, replace) {
    var next;
    try { next = new URL(String(target), current.href); } catch (e) {
      throw new DOMException("Failed to execute 'assign' on 'Location': '" + target + "' is not a valid URL.", 'SyntaxError');
    }
    // An address with a fragment stays in this document when the rest is the same.
    if (next.href.indexOf('#') >= 0 && next.href.split('#')[0] === current.href.split('#')[0]) {
      var oldUrl = current.href;
      toFragment(next.hash);
      if (next.href === oldUrl) return;
      setDocumentUrl(next.href);
      entries = entries.slice(0, index + 1);
      if (replace) entries[index] = { state: null, url: next.href };
      else { entries.push({ state: null, url: next.href }); index = entries.length - 1; }
      __celeris_url_changed(next.href, !!replace);
      var event = new Event('hashchange');
      event.oldURL = oldUrl;
      event.newURL = next.href;
      setTimeout(function () { window.dispatchEvent(event); }, 0);
      return;
    }
    __celeris_navigate(next.href, !!replace);
  }

  var location = {};
  ['href', 'protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'].forEach(function (name) {
    Object.defineProperty(location, name, {
      get: function () { return current[name]; },
      set: function (value) {
        if (name === 'href') { navigate(value, false); return; }
        var next = new URL(current.href);
        next[name] = value;
        if (name === 'hash') {
          // Setting the fragment it has does nothing, and a fragment is never a reason to load.
          if (next.hash === current.hash) return;
          navigate(next.href.split('#')[0] + '#' + next.hash.slice(1), false);
          return;
        }
        navigate(next.href, false);
      },
      enumerable: true,
      configurable: true
    });
  });
  Object.defineProperty(location, 'origin', { get: function () { return current.origin; }, enumerable: true, configurable: true });
  // `<meta http-equiv="refresh" content="5; url=/next">`: once the page is complete, its time runs.
  var laterRefresh = window.setTimeout;
  window.__celeris_refresh = function () {
    var metas = document.querySelectorAll('meta[http-equiv]');
    for (var i = 0; i < metas.length; i++) {
      if (metas[i].getAttribute('http-equiv').trim().toLowerCase() !== 'refresh') continue;
      var parts = /^\s*(\d+|(?=\.))[\d.]*\s*(?:[;,\s]\s*(?:url\s*=\s*)?(?:"([^"]*)"?|'([^']*)'?|([\s\S]*)))?$/i.exec(metas[i].getAttribute('content') || '');
      if (!parts) continue;
      var url = (parts[2] || parts[3] || parts[4] || '').trim();
      if (/^javascript:/i.test(url)) return;
      laterRefresh(function () { navigate(url === '' ? current.href : url, true); }, Math.min(Number(parts[1] || 0) * 1000, 2147483647));
      return;
    }
  };
  location.assign = function (url) { navigate(url, false); };
  location.replace = function (url) { navigate(url, true); };
  location.reload = function () { __celeris_navigate(current.href, true); };
  location.toString = function () { return current.href; };
  location.valueOf = function () { return location; };
  // `location = url` goes there; the object itself is never replaced.
  [window, document].forEach(function (holder) {
    delete holder.location;
    Object.defineProperty(holder, 'location', {
      get: function () { return location; },
      set: function (url) { navigate(url, false); },
      enumerable: true, configurable: false
    });
  });
  setDocumentUrl(current.href);
  document.domain = current.hostname;
  document.referrer = typeof __celeris_referrer === 'string' ? __celeris_referrer : '';

  function sameOrigin(url) {
    return url.origin === current.origin && url.origin !== 'null' || url.href === current.href;
  }

  function changeState(state, url, replace, method) {
    var next = current;
    if (url !== undefined && url !== null) {
      try { next = new URL(String(url), current.href); } catch (e) {
        throw new DOMException("Failed to execute '" + method + "' on 'History': Invalid URL", 'SecurityError');
      }
      if (!sameOrigin(next)) {
        throw new DOMException("Failed to execute '" + method + "' on 'History': A history state object with URL '" + next.href + "' cannot be created in a document with origin '" + current.origin + "'.", 'SecurityError');
      }
    }
    var cloned = state === undefined ? null : JSON.parse(JSON.stringify(state === undefined ? null : state));
    if (replace) {
      entries[index] = { state: cloned, url: next.href };
    } else {
      entries = entries.slice(0, index + 1);
      entries.push({ state: cloned, url: next.href });
      index = entries.length - 1;
    }
    setDocumentUrl(next.href);
    __celeris_url_changed(next.href, replace);
  }

  var history = {
    scrollRestoration: 'auto',
    pushState: function (state, title, url) { changeState(state, url, false, 'pushState'); },
    replaceState: function (state, title, url) { changeState(state, url, true, 'replaceState'); },
    back: function () { history.go(-1); },
    forward: function () { history.go(1); },
    go: function (delta) {
      delta = Number(delta) || 0;
      if (delta === 0) { location.reload(); return; }
      var next = index + delta;
      if (next < 0 || next >= entries.length) {
        // Beyond this document's entries: the browser's history.
        __celeris_traverse(next < 0 ? next : next - (entries.length - 1));
        return;
      }
      index = next;
      setDocumentUrl(entries[index].url);
      __celeris_url_changed(entries[index].url, true);
      var event = new Event('popstate');
      event.state = entries[index].state;
      setTimeout(function () { window.dispatchEvent(event); }, 0);
    }
  };
  Object.defineProperty(history, 'length', { get: function () { return entries.length; }, configurable: true });
  Object.defineProperty(history, 'state', { get: function () { return entries[index].state; }, configurable: true });
  window.history = history;

  // ---- navigator -----------------------------------------------------------

  // Everything here is what the host reports about this machine and build;
  // features Celeris does not have (clipboard, beacons, service workers,
  // media devices) are absent rather than pretending to work.
  var userAgent = __celeris_user_agent;
  var languages = String(__celeris_languages).split(',');
  var product = __celeris_product;
  var fullBrands = [{ brand: 'Not.A/Brand', version: '99.0.0.0' }, { brand: 'Celeris', version: __celeris_engine_version }];
  if (product !== 'Celeris') fullBrands.push({ brand: product, version: __celeris_product_version });
  var brands = fullBrands.map(function (one) { return { brand: one.brand, version: one.version.split('.')[0] }; });
  var userAgentData = {
    brands: brands,
    mobile: __celeris_hint_mobile,
    platform: __celeris_hint_platform,
    getHighEntropyValues: function (hints) {
      var known = {
        architecture: __celeris_hint_architecture,
        bitness: __celeris_hint_bitness,
        model: '',
        platformVersion: __celeris_hint_platform_version,
        uaFullVersion: __celeris_product_version,
        fullVersionList: fullBrands,
        wow64: false,
        formFactors: [__celeris_hint_mobile ? 'Mobile' : 'Desktop']
      };
      var values = { brands: brands, mobile: __celeris_hint_mobile, platform: __celeris_hint_platform };
      for (var i = 0; hints && i < hints.length; i++) {
        if (Object.prototype.hasOwnProperty.call(known, hints[i])) values[hints[i]] = known[hints[i]];
      }
      return Promise.resolve(values);
    },
    toJSON: function () { return { brands: brands, mobile: __celeris_hint_mobile, platform: __celeris_hint_platform }; }
  };
  var navigator = {
    userAgent: userAgent,
    // These two, `product` and `productSub` are fixed by the HTML standard for every browser.
    appName: 'Netscape',
    appCodeName: 'Mozilla',
    appVersion: userAgent.replace(/^Mozilla\//, ''),
    product: 'Gecko',
    productSub: '20030107',
    vendor: product,
    vendorSub: '',
    platform: __celeris_platform,
    language: languages[0],
    languages: languages,
    onLine: true,
    cookieEnabled: true,
    doNotTrack: null,
    hardwareConcurrency: __celeris_hardware_concurrency,
    maxTouchPoints: 0,
    pdfViewerEnabled: false,
    webdriver: false,
    plugins: [],
    mimeTypes: [],
    javaEnabled: function () { return false; },
    userAgentData: userAgentData
  };
  window.navigator = navigator;
  window.clientInformation = navigator;

  // ---- storage --------------------------------------------------------------
  // Web Storage lives in the host, per origin: `localStorage` is shared by
  // every page of the origin, `sessionStorage` by the pages of this tab.

  function Storage(area) {
    Object.defineProperty(this, '__area', { value: area, enumerable: false });
  }
  function storageCall(storage, operation, key, value) {
    return __celeris_storage(storage.__area, operation, current.origin, key, value);
  }
  Storage.prototype.getItem = function (key) { return storageCall(this, 'get', String(key)); };
  Storage.prototype.setItem = function (key, value) { storageCall(this, 'set', String(key), String(value)); };
  Storage.prototype.removeItem = function (key) { storageCall(this, 'remove', String(key)); };
  Storage.prototype.clear = function () { storageCall(this, 'clear'); };
  Storage.prototype.key = function (n) { return storageCall(this, 'key', String(Number(n) >>> 0)); };
  Object.defineProperty(Storage.prototype, 'length', {
    get: function () { return storageCall(this, 'length'); }, configurable: true
  });
  window.Storage = Storage;
  window.localStorage = new Storage('local');
  window.sessionStorage = new Storage('session');

  // ---- cookies --------------------------------------------------------------
  // The browser's cookie jar, as `document.cookie` sees it for this page.

  Object.defineProperty(document, 'cookie', {
    get: function () { return __celeris_cookie_get(current.href); },
    set: function (text) { __celeris_cookie_set(current.href, String(text)); },
    configurable: true
  });

  // ---- time -------------------------------------------------------------------

  window.requestIdleCallback = function (callback) {
    return setTimeout(function () { callback({ didTimeout: false, timeRemaining: function () { return 50; } }); }, 1);
  };
  window.cancelIdleCallback = function (id) { clearTimeout(id); };

  // ---- media queries, styles and viewport -----------------------------------

  var viewportWidth = typeof __celeris_viewport_width === 'number' ? __celeris_viewport_width : 1280;
  var viewportHeight = typeof __celeris_viewport_height === 'number' ? __celeris_viewport_height : 800;
  window.innerWidth = viewportWidth;
  window.innerHeight = viewportHeight;
  window.outerWidth = viewportWidth;
  window.outerHeight = viewportHeight;
  window.devicePixelRatio = 1;
  window.screenX = window.screenLeft = 0;
  window.screenY = window.screenTop = 0;
  window.screen = {
    width: viewportWidth, height: viewportHeight, availWidth: viewportWidth, availHeight: viewportHeight,
    colorDepth: 24, pixelDepth: 24,
    orientation: { type: 'landscape-primary', angle: 0, addEventListener: function () {}, removeEventListener: function () {} }
  };
  window.visualViewport = { width: viewportWidth, height: viewportHeight, scale: 1, offsetLeft: 0, offsetTop: 0, pageLeft: 0, pageTop: 0, addEventListener: function () {}, removeEventListener: function () {} };
  window.focus = window.blur = function () {};
  window.print = function () {};
  window.alert = function (message) { console.log('alert: ' + message); };
  window.confirm = function () { return false; };
  window.prompt = function () { return null; };
  // window.open: a window name other than _self, _parent and _top opens a new tab (the host
  // is asked for it). The return value is a small stand-in that takes the calls pages make.
  window.open = function (url, target) {
    var href = url === undefined || url === '' ? 'about:blank' : new URL(String(url), document.baseURI).href;
    var name = target === undefined ? '_blank' : String(target);
    if (name === '_self' || name === '_parent' || name === '_top') {
      location.assign(href);
      return window;
    }
    __celeris_open_tab(href, false);
    var proxy = {
      closed: false, opener: window, name: name, location: { href: href },
      focus: function () {}, blur: function () {}, postMessage: function () {},
      close: function () { proxy.closed = true; }
    };
    return proxy;
  };
  window.close = function () {};
  window.stop = function () {};
  window.isSecureContext = current.protocol === 'https:' || /^(localhost|.+\.localhost|127\.\d+\.\d+\.\d+|\[::1\])$/.test(current.hostname);
  window.origin = pageOrigin();
  window.name = '';
  window.closed = false;
  window.length = 0;
  window.opener = null;
  window.frameElement = null;
  window.crossOriginIsolated = false;

  function px(text) { var m = /^(\d+(?:\.\d+)?)(px|em|rem)?$/.exec(text); return m ? Number(m[1]) * (m[2] === 'em' || m[2] === 'rem' ? 16 : 1) : NaN; }
  function featureMatches(feature) {
    feature = feature.trim().toLowerCase();
    var inner = /^\(\s*([a-z\-]+)\s*(?::\s*([^)]*))?\)$/.exec(feature);
    if (!inner) return feature === 'all' || feature === 'screen' || feature === '';
    var name = inner[1];
    var value = (inner[2] || '').trim();
    switch (name) {
      case 'min-width': return viewportWidth >= px(value);
      case 'max-width': return viewportWidth <= px(value);
      case 'width': return viewportWidth === px(value);
      case 'min-height': return viewportHeight >= px(value);
      case 'max-height': return viewportHeight <= px(value);
      case 'orientation': return value === (viewportWidth >= viewportHeight ? 'landscape' : 'portrait');
      case 'prefers-color-scheme': return value === (window.__celeris_prefers_dark ? 'dark' : 'light');
      case 'prefers-reduced-motion': return value === 'no-preference';
      case 'prefers-contrast': return value === 'no-preference';
      case 'hover': return value === 'hover' || value === '';
      case 'any-hover': return value === 'hover' || value === '';
      case 'pointer': return value === 'fine' || value === '';
      case 'any-pointer': return value === 'fine' || value === '';
      case 'display-mode': return value === 'browser';
      case 'forced-colors': return value === 'none';
      case 'min-resolution': return true;
      case 'max-resolution': return true;
      case '-webkit-min-device-pixel-ratio': return Number(value) <= 1;
      case 'min-device-pixel-ratio': return Number(value) <= 1;
      default: return false;
    }
  }
  function queryMatches(query) {
    var alternatives = String(query).split(',');
    for (var i = 0; i < alternatives.length; i++) {
      var text = alternatives[i].trim().toLowerCase();
      var negate = false;
      if (text.indexOf('not ') === 0) { negate = true; text = text.slice(4); }
      text = text.replace(/^only\s+/, '');
      var terms = text.split(/\s+and\s+/);
      var all = true;
      for (var j = 0; j < terms.length; j++) if (!featureMatches(terms[j])) { all = false; break; }
      if (all !== negate) return true;
    }
    return false;
  }
  // MediaQueryList objects are kept so a viewport change can re-evaluate them
  // and send 'change' to those whose result changed (__celeris_set_viewport).
  var mediaLists = [];
  function MediaQueryList(query) {
    this.media = String(query);
    this.onchange = null;
    this.__matches = queryMatches(query);
    this.__listeners = [];
  }
  Object.defineProperty(MediaQueryList.prototype, 'matches', { get: function () { return this.__matches; } });
  MediaQueryList.prototype.addListener = function (listener) { this.addEventListener('change', listener); };
  MediaQueryList.prototype.removeListener = function (listener) { this.removeEventListener('change', listener); };
  MediaQueryList.prototype.addEventListener = function (type, listener) {
    if (type === 'change' && typeof listener === 'function' && this.__listeners.indexOf(listener) < 0) this.__listeners.push(listener);
  };
  MediaQueryList.prototype.removeEventListener = function (type, listener) {
    if (type === 'change') this.__listeners = this.__listeners.filter(function (l) { return l !== listener; });
  };
  MediaQueryList.prototype.dispatchEvent = function (event) {
    if (event && event.type === 'change') {
      if (typeof this.onchange === 'function') this.onchange.call(this, event);
      this.__listeners.slice().forEach(function (l) { l.call(this, event); }, this);
    }
    return true;
  };
  window.matchMedia = function (query) {
    var list = new MediaQueryList(query);
    mediaLists.push(list);
    return list;
  };
  // The host sets the viewport (on resize); lists whose result changed get 'change'.
  function reevaluateMediaLists() {
    mediaLists.forEach(function (list) {
      var now = queryMatches(list.media);
      if (now === list.__matches) return;
      list.__matches = now;
      list.dispatchEvent({ type: 'change', media: list.media, matches: now, target: list });
    });
  }
  window.__celeris_set_viewport = function (width, height) {
    viewportWidth = width;
    viewportHeight = height;
    window.innerWidth = width;
    window.innerHeight = height;
    window.outerWidth = width;
    window.outerHeight = height;
    window.visualViewport.width = width;
    window.visualViewport.height = height;
    reevaluateMediaLists();
    window.dispatchEvent(new Event('resize'));
  };
  // The host tells the page whether it prefers a dark colour scheme; lists follow.
  window.__celeris_set_prefers_dark = function (dark) {
    window.__celeris_prefers_dark = !!dark;
    reevaluateMediaLists();
  };

  function camel(name) {
    return name.replace(/-([a-z])/g, function (_, c) { return c.toUpperCase(); });
  }
  // The properties `getComputedStyle` reports, with their initial values. The engine
  // answers for the ones that differ.
  var COMPUTED_INITIAL = {
    'align-content': 'normal', 'align-items': 'normal', 'align-self': 'auto', animation: 'none', 'animation-delay': '0s',
    'animation-duration': '0s', 'animation-name': 'none', appearance: 'none', 'aspect-ratio': 'auto', 'backdrop-filter': 'none',
    'background-attachment': 'scroll', 'background-color': 'rgba(0, 0, 0, 0)', 'background-image': 'none', 'background-position': '0% 0%',
    'background-repeat': 'repeat', 'background-size': 'auto', border: '', 'border-collapse': 'separate', 'border-color': '', 'border-radius': '0px',
    'border-style': '', 'border-width': '0px', 'box-shadow': 'none', 'box-sizing': 'content-box', 'caret-color': 'auto', clear: 'none', 'clip-path': 'none',
    color: 'rgb(0, 0, 0)', 'column-count': 'auto', 'column-gap': 'normal', contain: 'none', content: 'normal', cursor: 'auto', direction: 'ltr',
    display: 'inline', fill: 'rgb(0, 0, 0)', filter: 'none', 'flex-basis': 'auto', 'flex-direction': 'row', 'flex-grow': '0', 'flex-shrink': '1',
    'flex-wrap': 'nowrap', float: 'none', 'font-family': 'serif', 'font-size': '16px', 'font-style': 'normal', 'font-weight': '400', gap: 'normal',
    'grid-template-columns': 'none', 'grid-template-rows': 'none', height: 'auto', inset: 'auto', isolation: 'auto', 'justify-content': 'normal',
    'letter-spacing': 'normal', 'line-height': 'normal', 'list-style-type': 'disc', margin: '0px', 'max-height': 'none', 'max-width': 'none',
    'min-height': '0px', 'min-width': '0px', 'mix-blend-mode': 'normal', 'object-fit': 'fill', 'object-position': '50% 50%', opacity: '1', order: '0',
    'outline-color': 'rgb(0, 0, 0)', 'outline-style': 'none', 'outline-width': '0px', overflow: 'visible', 'overflow-anchor': 'auto', 'overflow-wrap': 'normal',
    'overflow-x': 'visible', 'overflow-y': 'visible', 'overscroll-behavior': 'auto', padding: '0px', perspective: 'none', 'pointer-events': 'auto',
    position: 'static', resize: 'none', 'row-gap': 'normal', 'scroll-behavior': 'auto', stroke: 'none', 'table-layout': 'auto', 'text-align': 'start',
    'text-decoration': 'none', 'text-indent': '0px', 'text-overflow': 'clip', 'text-shadow': 'none', 'text-transform': 'none', 'touch-action': 'auto',
    transform: 'none', 'transform-origin': '50% 50%', transition: 'all', 'transition-delay': '0s', 'transition-duration': '0s', 'transition-property': 'all',
    'transition-timing-function': 'ease', 'user-select': 'auto', 'vertical-align': 'baseline', visibility: 'visible', 'white-space': 'normal', width: 'auto',
    'will-change': 'auto', 'word-break': 'normal', 'word-spacing': '0px', 'writing-mode': 'horizontal-tb', 'z-index': 'auto', zoom: '1'
  };
  ['top', 'right', 'bottom', 'left'].forEach(function (side) {
    COMPUTED_INITIAL[side] = 'auto';
    COMPUTED_INITIAL['margin-' + side] = COMPUTED_INITIAL['padding-' + side] = COMPUTED_INITIAL['border-' + side + '-width'] = '0px';
    COMPUTED_INITIAL['border-' + side + '-style'] = 'none';
    COMPUTED_INITIAL['border-' + side + '-color'] = 'rgb(0, 0, 0)';
  });
  ['top-left', 'top-right', 'bottom-right', 'bottom-left'].forEach(function (corner) {
    COMPUTED_INITIAL['border-' + corner + '-radius'] = '0px';
  });
  var COMPUTED_KEYS = Object.keys(COMPUTED_INITIAL).sort();
  function computedValue(element, property) {
    if (!element || element.isConnected === false) return '';
    var value = typeof element.__celerisDeclared === 'function' ? element.__celerisDeclared(property) : undefined;
    if (value !== undefined && value !== '') return value;
    return COMPUTED_INITIAL[property] !== undefined ? COMPUTED_INITIAL[property] : '';
  }
  // One prototype holds the property getters and getPropertyValue; each call only records its element.
  var computedStyleProto = null;
  function computedStyleOf() {
    if (computedStyleProto) return computedStyleProto;
    var proto = {
      getPropertyValue: function (name) {
        name = String(name);
        return computedValue(this.__element, name.indexOf('--') === 0 ? name : name.toLowerCase());
      },
      getPropertyPriority: function () { return ''; },
      item: function (index) { return COMPUTED_KEYS[index] || ''; },
      length: COMPUTED_KEYS.length,
      cssText: ''
    };
    // Each property is read when the page asks for it.
    COMPUTED_KEYS.forEach(function (dashed) {
      Object.defineProperty(proto, camel(dashed), {
        get: function () { return this.getPropertyValue(dashed); },
        enumerable: true,
        configurable: true
      });
      if (dashed.indexOf('-') > 0) Object.defineProperty(proto, dashed, { get: function () { return this.getPropertyValue(dashed); }, configurable: true });
    });
    COMPUTED_KEYS.forEach(function (dashed, index) { Object.defineProperty(proto, index, { value: dashed, enumerable: true }); });
    Object.defineProperty(proto, 'cssFloat', { get: function () { return this.getPropertyValue('float'); }, enumerable: true, configurable: true });
    computedStyleProto = proto;
    return proto;
  }
  window.getComputedStyle = function (element) {
    var style = Object.create(computedStyleOf());
    Object.defineProperty(style, '__element', { value: element });
    return style;
  };

  // ---- CSSOM ---------------------------------------------------------------------
  // A sheet's rules are a model the engine parses from its text. Edits change the
  // model, and the sheet's text is written back from it: an adopted sheet rebuilds
  // the page's rules, and a <style> element's text is updated (the page follows).
  function parseCss(text) {
    if (typeof document.__celerisParseCss !== 'function') return [];
    try { return JSON.parse(document.__celerisParseCss(String(text))); } catch (e) { return []; }
  }
  function declarationsText(declarations) {
    return declarations.map(function (d) { return d[0] + ': ' + d[1]; }).join('; ');
  }
  function ruleText(rule) {
    if (rule.type === 4) return '@media ' + rule.conditionText + ' { ' + rule.cssRules.map(ruleText).join(' ') + ' }';
    if (rule.type === 12) return '@supports ' + rule.conditionText + ' { ' + rule.cssRules.map(ruleText).join(' ') + ' }';
    if (rule.type === 100) return '@layer ' + (rule.conditionText ? rule.conditionText + ' ' : '') + '{ ' + rule.cssRules.map(ruleText).join(' ') + ' }';
    if (rule.type === 1) return rule.selectorText + ' { ' + declarationsText(rule.declarations) + ' }';
    return '';
  }
  function holdsRule(top, rule) {
    return top === rule || (!!top.cssRules && top.cssRules.some(function (inner) { return holdsRule(inner, rule); }));
  }
  function modelText(model) { return model.map(ruleText).join('\n'); }
  function parseDeclarations(text) {
    var parsed = parseCss('a { ' + String(text) + ' }');
    return parsed.length && parsed[0].type === 1 ? parsed[0].declarations : [];
  }

  function CSSStyleDeclaration(rule, sheet) {
    this.__rule = rule;
    this.__sheet = sheet;
  }
  Object.defineProperty(CSSStyleDeclaration.prototype, 'cssText', {
    get: function () { return declarationsText(this.__rule.declarations); },
    set: function (text) { this.__rule.declarations = parseDeclarations(text); this.__sheet.__commit(this.__rule); },
    configurable: true, enumerable: true
  });
  Object.defineProperty(CSSStyleDeclaration.prototype, 'length', {
    get: function () { return this.__rule.declarations.length; },
    configurable: true, enumerable: true
  });
  CSSStyleDeclaration.prototype.item = function (index) {
    var d = this.__rule.declarations[index];
    return d ? d[0] : '';
  };
  // Custom properties keep their case.
  function propertyName(name) {
    name = String(name);
    return name.slice(0, 2) === '--' ? name : name.toLowerCase();
  }
  CSSStyleDeclaration.prototype.getPropertyValue = function (name) {
    var wanted = propertyName(name);
    for (var i = 0; i < this.__rule.declarations.length; i++) {
      if (propertyName(this.__rule.declarations[i][0]) === wanted) return this.__rule.declarations[i][1];
    }
    return '';
  };
  CSSStyleDeclaration.prototype.setProperty = function (name, value) {
    var wanted = propertyName(name);
    var declarations = this.__rule.declarations.filter(function (d) { return propertyName(d[0]) !== wanted; });
    if (String(value) !== '') declarations.push([wanted, String(value)]);
    this.__rule.declarations = declarations;
    this.__sheet.__commit(this.__rule);
  };
  CSSStyleDeclaration.prototype.removeProperty = function (name) {
    var old = this.getPropertyValue(name);
    var wanted = propertyName(name);
    this.__rule.declarations = this.__rule.declarations.filter(function (d) { return propertyName(d[0]) !== wanted; });
    this.__sheet.__commit(this.__rule);
    return old;
  };
  window.CSSStyleDeclaration = CSSStyleDeclaration;

  function CSSStyleRule(rule, sheet) {
    this.__rule = rule;
    this.__sheet = sheet;
    this.style = new CSSStyleDeclaration(rule, sheet);
  }
  CSSStyleRule.prototype.type = 1;
  Object.defineProperty(CSSStyleRule.prototype, 'selectorText', {
    get: function () { return this.__rule.selectorText; },
    set: function (text) { this.__rule.selectorText = String(text); this.__sheet.__commit(this.__rule); },
    configurable: true, enumerable: true
  });
  Object.defineProperty(CSSStyleRule.prototype, 'cssText', {
    get: function () { return ruleText(this.__rule); },
    configurable: true, enumerable: true
  });
  window.CSSStyleRule = CSSStyleRule;

  function CSSMediaRule(rule, sheet) {
    this.__rule = rule;
    this.__sheet = sheet;
    this.cssRules = rule.cssRules.map(function (inner) { return wrapRule(inner, sheet); });
  }
  CSSMediaRule.prototype.type = 4;
  Object.defineProperty(CSSMediaRule.prototype, 'conditionText', {
    get: function () { return this.__rule.conditionText; },
    configurable: true, enumerable: true
  });
  Object.defineProperty(CSSMediaRule.prototype, 'cssText', {
    get: function () { return ruleText(this.__rule); },
    configurable: true, enumerable: true
  });
  window.CSSMediaRule = CSSMediaRule;

  function CSSLayerBlockRule(rule, sheet) {
    this.__rule = rule;
    this.__sheet = sheet;
    this.cssRules = rule.cssRules.map(function (inner) { return wrapRule(inner, sheet); });
  }
  CSSLayerBlockRule.prototype.type = 0;
  Object.defineProperty(CSSLayerBlockRule.prototype, 'name', {
    get: function () { return this.__rule.conditionText; },
    configurable: true, enumerable: true
  });
  Object.defineProperty(CSSLayerBlockRule.prototype, 'cssText', {
    get: function () { return ruleText(this.__rule); },
    configurable: true, enumerable: true
  });
  window.CSSLayerBlockRule = CSSLayerBlockRule;

  function wrapRule(rule, sheet) {
    if (rule.type === 100) return new CSSLayerBlockRule(rule, sheet);
    if (rule.type === 1) return new CSSStyleRule(rule, sheet);
    if (rule.type === 4 || rule.type === 12) return new CSSMediaRule(rule, sheet);
    return { type: 0, cssText: '' };
  }

  function CSSStyleSheet(options) {
    if (!(this instanceof CSSStyleSheet)) throw new TypeError("Failed to construct 'CSSStyleSheet': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
    this.__text = '';
    this.__cache = null;
    this.__adopters = [];
    this.disabled = false;
    this.ownerNode = null;
    this.title = null;
    this.media = { mediaText: '' };
    this.type = 'text/css';
    this.href = null;
    this.parentStyleSheet = null;
  }
  // The sheet's text: a <style> element's own text, or what the sheet was given.
  CSSStyleSheet.prototype.__source = function () {
    return this.ownerNode ? (this.ownerNode.textContent || '') : this.__text;
  };
  CSSStyleSheet.prototype.__model = function () {
    var text = this.__source();
    if (!this.__cache || this.__cache.text !== text) this.__cache = { text: text, model: parseCss(text) };
    return this.__cache.model;
  };
  // Changes the page's rules for a <style> element's sheet, leaving the element's text alone.
  // False for a sheet that is not the page's own (adopted, detached or in a shadow tree).
  CSSStyleSheet.prototype.__edit = function (kind, index, text) {
    var owner = this.ownerNode;
    return !!owner && owner.isConnected && owner.getRootNode() === document && document.__celerisEditSheet(owner, kind, index, text);
  };
  // Writes a changed rule (or the whole model) back, and lets the page follow it.
  CSSStyleSheet.prototype.__commit = function (rule) {
    var model = this.__model();
    var at = rule ? model.findIndex(function (top) { return holdsRule(top, rule); }) : -1;
    if (at >= 0 && this.__edit(2, at, ruleText(model[at]))) return;
    var text = modelText(model);
    if (this.ownerNode) this.ownerNode.textContent = text;
    else this.__text = text;
    this.__cache = { text: text, model: model };
    syncAdopters(this);
  };
  Object.defineProperty(CSSStyleSheet.prototype, 'cssRules', {
    get: function () {
      var sheet = this;
      return this.__model().map(function (rule) { return wrapRule(rule, sheet); });
    },
    configurable: true, enumerable: true
  });
  Object.defineProperty(CSSStyleSheet.prototype, 'rules', {
    get: function () { return this.cssRules; },
    configurable: true, enumerable: true
  });
  CSSStyleSheet.prototype.insertRule = function (text, index) {
    var model = this.__model();
    var at = index === undefined ? model.length : Number(index) || 0;
    if (at < 0 || at > model.length) {
      throw new DOMException("Failed to execute 'insertRule' on 'CSSStyleSheet': The index provided (" + at + ") is larger than the length of the rule list.", 'IndexSizeError');
    }
    var parsed = parseCss(text);
    if (parsed.length === 0) throw new DOMException("Failed to execute 'insertRule' on 'CSSStyleSheet': Failed to parse the rule '" + text + "'.", 'SyntaxError');
    model.splice(at, 0, parsed[0]);
    if (!this.__edit(0, at, String(text))) this.__commit();
    return at;
  };
  CSSStyleSheet.prototype.addRule = function (selector, style, index) {
    var model = this.__model();
    var text = String(selector) + ' { ' + (style === undefined ? '' : String(style)) + ' }';
    return this.insertRule(text, index === undefined ? model.length : index);
  };
  CSSStyleSheet.prototype.deleteRule = function (index) {
    var model = this.__model();
    var at = Number(index) || 0;
    if (at < 0 || at >= model.length) {
      throw new DOMException("Failed to execute 'deleteRule' on 'CSSStyleSheet': The index provided (" + at + ") is larger than the length of the rule list.", 'IndexSizeError');
    }
    model.splice(at, 1);
    if (!this.__edit(1, at, '')) this.__commit();
  };
  CSSStyleSheet.prototype.removeRule = function (index) { this.deleteRule(index === undefined ? 0 : index); };
  CSSStyleSheet.prototype.replaceSync = function (text) {
    if (this.ownerNode) this.ownerNode.textContent = String(text);
    else this.__text = String(text);
    this.__cache = null;
    syncAdopters(this);
  };
  CSSStyleSheet.prototype.replace = function (text) {
    this.replaceSync(text);
    return Promise.resolve(this);
  };
  window.CSSStyleSheet = CSSStyleSheet;

  // document.images, forms, links, scripts, anchors, embeds and all: the document's collections,
  // each made again when it is read after the page changed.
  function namedCollection(list) {
    for (var i = list.length - 1; i >= 0; i--) {
      [list[i].getAttribute('name'), list[i].id].forEach(function (name) {
        if (name && !(name in list)) Object.defineProperty(list, name, { value: list[i], configurable: true });
      });
    }
    list.namedItem = function (name) {
      for (var i = 0; i < this.length; i++) {
        var el = this[i];
        if (el.getAttribute('id') === name || el.getAttribute('name') === name) return el;
      }
      return null;
    };
    return list;
  }
  function documentCollection(selector) {
    var kept = keptCollection(selector);
    return { get: kept, configurable: true };
  }
  function keptCollection(selector) {
    var list = null, tree = -1, attributes = -1;
    return function () {
      var treeNow = document.__celerisTreeVersion(), attributesNow = document.__celerisAttrVersion();
      if (!list || tree !== treeNow || attributes !== attributesNow) {
        list = namedCollection(document.querySelectorAll(selector));
        tree = treeNow;
        attributes = attributesNow;
      }
      return list;
    };
  }
  Object.defineProperty(document, 'images', documentCollection('img'));
  Object.defineProperty(document, 'forms', documentCollection('form'));
  Object.defineProperty(document, 'links', documentCollection('a[href], area[href]'));
  Object.defineProperty(document, 'scripts', documentCollection('script'));
  Object.defineProperty(document, 'anchors', documentCollection('a[name]'));
  Object.defineProperty(document, 'embeds', documentCollection('embed'));
  // document.all: every element, by index and name. Libraries read it only to compare values
  // with it, so the elements are gathered when something is read from it.
  var every = keptCollection('*');
  var all = new Proxy({}, {
    get: function (_, key) {
      if (key === Symbol.toStringTag) return 'HTMLAllCollection';
      if (key === 'item') return function (index) { return index === undefined ? null : (every()[index] || null); };
      return every()[key];
    },
    has: function (_, key) { return key in every(); }
  });
  Object.defineProperty(document, 'all', { configurable: true, get: function () { return all; } });
  // A <style> element's sheet, kept per element.
  var styleSheetsOf = new WeakMap();
  function styleSheetOf(style) {
    var sheet = styleSheetsOf.get(style);
    if (!sheet) {
      sheet = new CSSStyleSheet();
      sheet.ownerNode = style;
      styleSheetsOf.set(style, sheet);
    }
    return sheet;
  }
  Object.defineProperty(window.HTMLStyleElement.prototype, 'sheet', {
    get: function () { return this.isConnected ? styleSheetOf(this) : null; },
    configurable: true, enumerable: true
  });
  var documentSheets = [];
  var documentSheetsVersion = -1;
  Object.defineProperty(document, 'styleSheets', {
    get: function () {
      // One live list, looked for again only after the tree changed.
      var version = document.__celerisTreeVersion();
      var sheets = documentSheets;
      if (version === documentSheetsVersion) return sheets;
      documentSheetsVersion = version;
      sheets.length = 0;
      var styles = document.querySelectorAll('style');
      for (var i = 0; i < styles.length; i++) sheets.push(styleSheetOf(styles[i]));
      return sheets;
    },
    configurable: true, enumerable: true
  });
  // The sheets a document or shadow root adopted. Their rules are the sheets' text, in order.
  var adoptedBy = new WeakMap();
  function syncAdopted(target) {
    var list = adoptedBy.get(target);
    var text = list.sheets.filter(function (sheet) { return !sheet.disabled; }).map(function (sheet) { return sheet.__source(); }).join('\n');
    if (list.text === text) return;
    list.text = text;
    if (typeof document.__celerisSetAdoptedCss === 'function') document.__celerisSetAdoptedCss(text, target === document ? undefined : target);
  }
  function syncAdopters(sheet) { sheet.__adopters.forEach(syncAdopted); }
  function setAdopted(target, value) {
    var next = Array.prototype.slice.call(value || []);
    for (var i = 0; i < next.length; i++) {
      if (!(next[i] instanceof CSSStyleSheet)) throw new TypeError("Failed to set 'adoptedStyleSheets' on 'Document': Failed to convert value to 'CSSStyleSheet'.");
    }
    var list = adoptedBy.get(target);
    if (list) list.sheets.forEach(function (sheet) { sheet.__adopters = sheet.__adopters.filter(function (other) { return other !== target; }); });
    else adoptedBy.set(target, list = { sheets: [], text: '', shown: null });
    list.sheets = next;
    next.forEach(function (sheet) { if (sheet.__adopters.indexOf(target) < 0) sheet.__adopters.push(target); });
    syncAdopted(target);
  }
  // The list itself can be changed too: `document.adoptedStyleSheets.push(sheet)`.
  function adoptedOf(target) {
    var list = adoptedBy.get(target);
    if (!list) adoptedBy.set(target, list = { sheets: [], text: '', shown: null });
    if (!list.shown || list.of !== list.sheets) {
      list.of = list.sheets;
      list.shown = new Proxy(list.sheets, { set: function (sheets, key, value) {
        sheets[key] = value;
        if (key === 'length') { list.sheets = []; setAdopted(target, sheets); list.sheets = list.of = sheets; }
        return true;
      } });
    }
    return list.shown;
  }
  var adoptedProperty = {
    get: function () { return adoptedOf(this); },
    set: function (value) { setAdopted(this, value); },
    configurable: true, enumerable: true
  };
  Object.defineProperty(window.Document.prototype, 'adoptedStyleSheets', adoptedProperty);

  // ---- WebSocket -----------------------------------------------------------------
  // The socket runs on its own thread in the engine; these events reach the
  // page from `__celeris_ws_dispatch`, which the embedder's pump calls.

  var webSockets = {};
  function bytesToBuffer(latin1) {
    return __celeris_latin1_decode(latin1).buffer;
  }
  function bufferToLatin1(data) {
    var view = data instanceof ArrayBuffer ? new Uint8Array(data) : new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    return __celeris_latin1_encode(view);
  }
  function dispatchToSocket(socket, event) {
    event.target = socket;
    event.currentTarget = socket;
    var handler = socket['on' + event.type];
    if (typeof handler === 'function') handler.call(socket, event);
    var list = (socket.__listeners[event.type] || []).slice();
    for (var i = 0; i < list.length; i++) {
      if (typeof list[i] === 'function') list[i].call(socket, event);
      else if (list[i] && typeof list[i].handleEvent === 'function') list[i].handleEvent(event);
    }
  }
  window.__celeris_ws_dispatch = function () {
    var list = JSON.parse(__celeris_ws_poll());
    for (var i = 0; i < list.length; i++) {
      var e = list[i];
      var socket = webSockets[e.id];
      if (!socket) continue;
      var event;
      if (e.type === 'open') {
        socket.protocol = e.protocol;
        event = { type: 'open' };
      } else if (e.type === 'message') {
        event = { type: 'message', data: e.binary !== undefined ? bytesToBuffer(e.binary) : e.data };
      } else if (e.type === 'error') {
        event = { type: 'error', message: e.message };
      } else {
        event = { type: 'close', code: e.code, reason: e.reason, wasClean: e.clean };
        delete webSockets[e.id];
      }
      dispatchToSocket(socket, event);
    }
    return list.length > 0;
  };
  define(window, 'WebSocket', function WebSocket(url, protocols) {
    var text = String(url);
    if (!/^wss?:\/\//i.test(text)) throw new SyntaxError("Failed to construct 'WebSocket': The URL '" + text + "' is invalid.");
    this.url = text;
    this.protocol = '';
    this.extensions = '';
    this.binaryType = 'arraybuffer';
    this.bufferedAmount = 0;
    this.onopen = null;
    this.onmessage = null;
    this.onerror = null;
    this.onclose = null;
    this.__listeners = {};
    var list = protocols === undefined ? [] : (Array.isArray(protocols) ? protocols : [protocols]);
    this.__id = __celeris_ws_open(text, list.map(String).join(','));
    webSockets[this.__id] = this;
  });
  var WebSocketProto = window.WebSocket.prototype;
  WebSocketProto.CONNECTING = 0;
  WebSocketProto.OPEN = 1;
  WebSocketProto.CLOSING = 2;
  WebSocketProto.CLOSED = 3;
  Object.defineProperty(WebSocketProto, 'readyState', { get: function () { return __celeris_ws_state(this.__id); } });
  WebSocketProto.send = function (data) {
    if (__celeris_ws_state(this.__id) === 0) {
      throw new DOMException("Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.", 'InvalidStateError');
    }
    if (data !== null && typeof data === 'object' && (data instanceof ArrayBuffer || ArrayBuffer.isView(data))) {
      __celeris_ws_send(this.__id, bufferToLatin1(data), true);
    } else {
      __celeris_ws_send(this.__id, String(data), false);
    }
  };
  WebSocketProto.close = function (code, reason) {
    if (code !== undefined && code !== 1000 && !(code >= 3000 && code <= 4999)) {
      throw new DOMException("Failed to execute 'close' on 'WebSocket': The code must be either 1000, or between 3000 and 4999.", 'InvalidAccessError');
    }
    __celeris_ws_close(this.__id, code === undefined ? 1000 : code, reason === undefined ? '' : String(reason));
  };
  WebSocketProto.addEventListener = function (type, listener) {
    var list = this.__listeners[type] || (this.__listeners[type] = []);
    if (list.indexOf(listener) < 0) list.push(listener);
  };
  WebSocketProto.removeEventListener = function (type, listener) {
    var list = this.__listeners[type];
    if (list) this.__listeners[type] = list.filter(function (l) { return l !== listener; });
  };

  // ---- observers ----------------------------------------------------------------

  function Observer(callback) { this.__callback = callback; this.__targets = []; }
  Observer.prototype.observe = function (target) { this.__targets.push(target); };
  Observer.prototype.unobserve = function (target) { this.__targets = this.__targets.filter(function (t) { return t !== target; }); };
  Observer.prototype.disconnect = function () { this.__targets = []; };
  Observer.prototype.takeRecords = function () { return []; };

  // MutationObserver: the changes script code makes through the DOM methods (insertion, removal,
  // attributes, text and innerHTML) queue records for each observer that watches the node or, with
  // subtree, one of its ancestors. Records are delivered in a microtask, as a browser does.
  // Each node keeps the registrations that target it (`__moRegs`) and each observer keeps its own
  // (`__moRegs`) and its pending queue (`__moQueue`), so a mutation looks only at the nodes it touches.
  var moQueues = [];
  var moScheduled = false;
  var moSeq = 0;
  var moLive = 0;
  function moDrop(reg) {
    var list = reg.target.__moRegs;
    if (list) list.splice(list.indexOf(reg), 1);
    var own = reg.observer.__moRegs;
    if (own) own.splice(own.indexOf(reg), 1);
    moLive--;
  }
  function MutationObserver(callback) {
    if (typeof callback !== 'function') {
      throw new TypeError("Failed to construct 'MutationObserver': The callback provided as parameter 1 is not a function.");
    }
    this.__callback = callback;
  }
  MutationObserver.prototype.observe = function (target, options) {
    options = options || {};
    if (!target || typeof target !== 'object' || typeof target.nodeType !== 'number') {
      throw new TypeError("Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.");
    }
    var opts = {
      childList: !!options.childList,
      attributes: !!options.attributes || options.attributeOldValue !== undefined || options.attributeFilter !== undefined,
      characterData: !!options.characterData || options.characterDataOldValue !== undefined,
      subtree: !!options.subtree,
      attributeOldValue: !!options.attributeOldValue,
      characterDataOldValue: !!options.characterDataOldValue,
      attributeFilter: options.attributeFilter ? Array.prototype.slice.call(options.attributeFilter) : null
    };
    if (!opts.childList && !opts.attributes && !opts.characterData) {
      throw new TypeError("Failed to execute 'observe' on 'MutationObserver': The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.");
    }
    var own = this.__moRegs || (this.__moRegs = []);
    for (var i = own.length - 1; i >= 0; i--) {
      if (own[i].target === target) moDrop(own[i]);
    }
    var list = target.__moRegs || (target.__moRegs = []);
    var reg = { observer: this, target: target, options: opts, seq: ++moSeq };
    list.push(reg);
    own.push(reg);
    moLive++;
  };
  MutationObserver.prototype.disconnect = function () {
    var own = this.__moRegs || [];
    while (own.length) moDrop(own[own.length - 1]);
    moQueues = moQueues.filter(function (q) { return q.observer !== this; }, this);
    this.__moQueue = null;
  };
  MutationObserver.prototype.takeRecords = function () {
    var taken = [];
    var queue = this.__moQueue;
    if (queue) {
      taken = queue.records;
      moQueues = moQueues.filter(function (q) { return q !== queue; });
      this.__moQueue = null;
    }
    return taken;
  };
  function moWants(options, kind) {
    return kind === 'childList' ? options.childList : kind === 'attributes' ? options.attributes : options.characterData;
  }
  function moEnqueue(node, kind, record) {
    if (!moLive) return;
    // The registrations that apply: those on the node, and subtree ones on its ancestors.
    var found = [];
    var here = node.__moRegs;
    if (here) for (var i = 0; i < here.length; i++) found.push(here[i]);
    for (var a = node.parentNode; a; a = a.parentNode) {
      var above = a.__moRegs;
      if (above) for (var k = 0; k < above.length; k++) if (above[k].options.subtree) found.push(above[k]);
    }
    if (!found.length) return;
    found.sort(function (x, y) { return x.seq - y.seq; });
    var seen = [];
    for (var r = 0; r < found.length; r++) {
      var reg = found[r];
      if (!moWants(reg.options, kind)) continue;
      if (kind === 'attributes' && reg.options.attributeFilter && reg.options.attributeFilter.indexOf(record.attributeName) < 0) continue;
      if (seen.indexOf(reg.observer) >= 0) continue;
      seen.push(reg.observer);
      var entry = reg.observer.__moQueue;
      if (!entry) { entry = reg.observer.__moQueue = { observer: reg.observer, records: [] }; moQueues.push(entry); }
      var copy = {};
      for (var key in record) copy[key] = record[key];
      if (kind === 'attributes' && !reg.options.attributeOldValue) copy.oldValue = null;
      if (kind === 'characterData' && !reg.options.characterDataOldValue) copy.oldValue = null;
      entry.records.push(copy);
    }
    if (seen.length && !moScheduled) {
      moScheduled = true;
      Promise.resolve().then(moDeliver);
    }
  }
  function moDeliver() {
    moScheduled = false;
    var batches = moQueues;
    moQueues = [];
    for (var i = 0; i < batches.length; i++) {
      var batch = batches[i];
      batch.observer.__moQueue = null;
      if (!batch.records.length) continue;
      try {
        batch.observer.__callback.call(batch.observer, batch.records, batch.observer);
      } catch (error) {
        setTimeout(function () { throw error; }, 0);
      }
    }
  }
  function moNodes(args) {
    var out = [];
    for (var i = 0; i < args.length; i++) {
      var node = args[i];
      if (!node || typeof node !== 'object') continue;
      if (node.nodeType === 11) out = out.concat(Array.prototype.slice.call(node.childNodes));
      else out.push(node);
    }
    return out;
  }
  function moChildList(target, added, removed, before, after) {
    if (!added.length && !removed.length) return;
    moEnqueue(target, 'childList', {
      type: 'childList', target: target, addedNodes: added, removedNodes: removed,
      previousSibling: before || null, nextSibling: after || null, attributeName: null, attributeNamespace: null, oldValue: null
    });
  }
  // The DOM methods, wrapped once: each keeps its own behaviour and reports what changed.
  var nodeProto = window.Node && window.Node.prototype;
  var elementProto = window.Element && window.Element.prototype;
  // Nothing is described while no observer watches and no range is alive.
  function wrapDomMethod(proto, name, describe) {
    if (!proto || typeof proto[name] !== 'function') return;
    var original = proto[name];
    proto[name] = function () {
      if (!moLive && !(describe.ranges && window.__celeris_ranges)) return original.apply(this, arguments);
      var before = describe.before ? describe.before(this, arguments) : null;
      var result = original.apply(this, arguments);
      describe.after(this, arguments, result, before);
      return result;
    };
  }
  if (nodeProto) {
    // Each change also moves the live ranges' boundary points (see range_prelude).
    // Only a live range needs the place of a change.
    function childIndex(parent, child) { return !window.__celeris_ranges ? 0 : !child ? parent.childNodes.length : Array.prototype.indexOf.call(parent.childNodes, child); }
    wrapDomMethod(nodeProto, 'appendChild', {
      ranges: true,
      before: function (self, args) { return { added: moNodes(args), index: childIndex(self, null) }; },
      after: function (self, args, result, before) {
        if (window.__celeris_range_inserted) window.__celeris_range_inserted(self, before.index, before.added.length);
        moChildList(self, before.added, [], null, null);
      }
    });
    wrapDomMethod(nodeProto, 'insertBefore', {
      ranges: true,
      before: function (self, args) { return { added: moNodes(args), index: childIndex(self, args[1]) }; },
      after: function (self, args, result, before) {
        if (window.__celeris_range_inserted) window.__celeris_range_inserted(self, before.index, before.added.length);
        moChildList(self, before.added, [], args[1] || null, args[1] || null);
      }
    });
    wrapDomMethod(nodeProto, 'removeChild', {
      ranges: true,
      before: function (self, args) { return childIndex(self, args[0]); },
      after: function (self, args, result, index) {
        if (window.__celeris_range_removed) window.__celeris_range_removed(self, index, args[0]);
        moChildList(self, [], [args[0]], null, null);
      }
    });
    wrapDomMethod(nodeProto, 'replaceChild', {
      ranges: true,
      before: function (self, args) { return { added: moNodes([args[0]]), index: childIndex(self, args[1]) }; },
      after: function (self, args, result, before) {
        if (window.__celeris_range_removed) window.__celeris_range_removed(self, before.index, args[1]);
        if (window.__celeris_range_inserted) window.__celeris_range_inserted(self, before.index, before.added.length);
        moChildList(self, before.added, [args[1]], null, null);
      }
    });
  }
  if (elementProto) {
    wrapDomMethod(elementProto, 'setAttribute', {
      before: function (self, args) { return self.getAttribute(String(args[0]).toLowerCase()); },
      after: function (self, args, result, oldValue) {
        moEnqueue(self, 'attributes', { type: 'attributes', target: self, attributeName: String(args[0]).toLowerCase(), attributeNamespace: null, oldValue: oldValue, addedNodes: [], removedNodes: [], previousSibling: null, nextSibling: null });
      }
    });
    wrapDomMethod(elementProto, 'removeAttribute', {
      before: function (self, args) { return self.getAttribute(String(args[0]).toLowerCase()); },
      after: function (self, args, result, oldValue) {
        if (oldValue === null) return;
        moEnqueue(self, 'attributes', { type: 'attributes', target: self, attributeName: String(args[0]).toLowerCase(), attributeNamespace: null, oldValue: oldValue, addedNodes: [], removedNodes: [], previousSibling: null, nextSibling: null });
      }
    });
  }
  // textContent and innerHTML replace children; text changes report characterData.
  function wrapSetter(proto, name, onSet) {
    if (!proto) return;
    var descriptor = Object.getOwnPropertyDescriptor(proto, name);
    if (!descriptor || !descriptor.set || !descriptor.configurable) return;
    Object.defineProperty(proto, name, {
      configurable: true,
      enumerable: descriptor.enumerable,
      get: descriptor.get,
      set: function (value) {
        if (!moLive && !window.__celeris_ranges) { descriptor.set.call(this, value); return; }
        var before = onSet.before(this);
        descriptor.set.call(this, value);
        onSet.after(this, before);
      }
    });
  }
  function childrenOf(node) { return Array.prototype.slice.call(node.childNodes); }
  wrapSetter(nodeProto, 'textContent', {
    before: function (self) { return self.nodeType === 1 || self.nodeType === 11 ? childrenOf(self) : (self.data !== undefined ? self.data : self.nodeValue); },
    after: function (self, before) {
      if (self.nodeType === 1 || self.nodeType === 11) {
        if (window.__celeris_range_children_replaced) window.__celeris_range_children_replaced(self);
        moChildList(self, childrenOf(self), before, null, null);
      } else {
        if (window.__celeris_range_data_changed) window.__celeris_range_data_changed(self);
        moEnqueue(self, 'characterData', { type: 'characterData', target: self, oldValue: before, addedNodes: [], removedNodes: [], attributeName: null, attributeNamespace: null, previousSibling: null, nextSibling: null });
      }
    }
  });
  wrapSetter(elementProto, 'innerHTML', {
    before: function (self) { return childrenOf(self); },
    after: function (self, before) {
      if (window.__celeris_range_children_replaced) window.__celeris_range_children_replaced(self);
      moChildList(self, childrenOf(self), before, null, null);
    }
  });
  var textProto = window.Text && window.Text.prototype;
  var dataOwner = textProto && Object.getOwnPropertyDescriptor(textProto, 'data') ? textProto : (window.CharacterData && window.CharacterData.prototype);
  wrapSetter(dataOwner, 'data', {
    before: function (self) { return self.data; },
    after: function (self, before) {
      if (window.__celeris_range_data_changed) window.__celeris_range_data_changed(self);
      moEnqueue(self, 'characterData', { type: 'characterData', target: self, oldValue: before, addedNodes: [], removedNodes: [], attributeName: null, attributeNamespace: null, previousSibling: null, nextSibling: null });
    }
  });
  window.MutationObserver = MutationObserver;
  window.WebKitMutationObserver = MutationObserver;

  // ---- encoding ---------------------------------------------------------------

  var B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  function invalidCharacter(method) {
    return new DOMException("Failed to execute '" + method + "' on 'Window': The string to be " +
      (method === 'btoa' ? 'encoded contains characters outside of the Latin1 range.' : 'decoded is not correctly encoded.'), 'InvalidCharacterError');
  }
  define(window, 'btoa', function (text) {
    text = String(text);
    if (/[^\x00-\xff]/.test(text)) throw invalidCharacter('btoa');
    return __celeris_base64_encode(__celeris_latin1_decode(text));
  });
  define(window, 'atob', function (text) {
    // Forgiving base64: ASCII whitespace is dropped, padding optional.
    text = String(text).replace(/[\t\n\f\r ]/g, '');
    if (text.length % 4 === 0) text = text.replace(/==?$/, '');
    if (text.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(text)) throw invalidCharacter('atob');
    return __celeris_latin1_encode(__celeris_base64_decode(text));
  });

  // UTF-8 is the only encoding: the host converts.
  function TextEncoder() {}
  Object.defineProperty(TextEncoder.prototype, 'encoding', { get: function () { return 'utf-8'; }, configurable: true });
  TextEncoder.prototype.encode = function (text) {
    return __celeris_utf8_encode(text === undefined ? '' : String(text));
  };
  TextEncoder.prototype.encodeInto = function (text, destination) {
    var bytes = __celeris_utf8_encode(String(text));
    var written = Math.min(bytes.length, destination.length);
    // Never split a character: back up to a UTF-8 lead byte.
    while (written > 0 && written < bytes.length && (bytes[written] & 0xC0) === 0x80) written--;
    destination.set(bytes.subarray(0, written));
    var read = __celeris_utf8_decode(bytes.subarray(0, written)).length;
    return { read: read, written: written };
  };
  function TextDecoder(label, options) {
    var name = label === undefined ? 'utf-8' : String(label).trim().toLowerCase();
    if (name !== 'utf-8' && name !== 'utf8' && name !== 'unicode-1-1-utf-8') {
      throw new RangeError("Failed to construct 'TextDecoder': The encoding label provided ('" + label + "') is invalid.");
    }
    this.__fatal = !!(options && options.fatal);
    this.__ignoreBOM = !!(options && options.ignoreBOM);
  }
  Object.defineProperty(TextDecoder.prototype, 'encoding', { get: function () { return 'utf-8'; }, configurable: true });
  Object.defineProperty(TextDecoder.prototype, 'fatal', { get: function () { return this.__fatal; }, configurable: true });
  Object.defineProperty(TextDecoder.prototype, 'ignoreBOM', { get: function () { return this.__ignoreBOM; }, configurable: true });
  // Bytes that start a UTF-8 sequence the chunk does not finish yet.
  function incompleteTail(bytes) {
    var n = bytes.length;
    for (var back = 1; back <= Math.min(3, n); back++) {
      var b = bytes[n - back];
      if ((b & 0xc0) === 0x80) continue;
      var need = b >= 0xf0 && b <= 0xf4 ? 4 : b >= 0xe0 ? 3 : b >= 0xc2 && b < 0xe0 ? 2 : 1;
      return need > back ? back : 0;
    }
    return 0;
  }
  TextDecoder.prototype.decode = function (input, options) {
    var stream = !!(options && options.stream);
    var chunk = input === undefined ? new Uint8Array(0) : new Uint8Array(input.buffer !== undefined ? input.buffer : input, input.byteOffset || 0, input.byteLength !== undefined ? input.byteLength : input.length || 0);
    var all = chunk;
    if (this.__pending && this.__pending.length) {
      all = new Uint8Array(this.__pending.length + chunk.length);
      all.set(this.__pending, 0);
      all.set(chunk, this.__pending.length);
    }
    var hold = stream ? incompleteTail(all) : 0;
    var complete = all.subarray(0, all.length - hold);
    this.__pending = all.subarray(all.length - hold);
    var text = __celeris_utf8_decode(complete, this.__fatal, this.__ignoreBOM || !!this.__started);
    if (stream) {
      this.__started = true;
    } else {
      if (this.__pending.length) text += __celeris_utf8_decode(this.__pending, false, true);
      this.__pending = null;
      this.__started = false;
    }
    return text;
  };
  define(window, 'TextEncoder', TextEncoder);
  define(window, 'TextDecoder', TextDecoder);

  // ---- crypto ---------------------------------------------------------------------
  // Random values come from the operating system. `crypto.subtle` has digests.

  function hex(byte) { return (byte < 16 ? '0' : '') + byte.toString(16); }
  define(window, 'crypto', {
    getRandomValues: function (array) { return __celeris_random_fill(array); },
    randomUUID: function () {
      var b = __celeris_random_fill(new Uint8Array(16));
      b[6] = (b[6] & 0x0f) | 0x40;
      b[8] = (b[8] & 0x3f) | 0x80;
      var h = Array.prototype.map.call(b, hex).join('');
      return h.slice(0, 8) + '-' + h.slice(8, 12) + '-' + h.slice(12, 16) + '-' + h.slice(16, 20) + '-' + h.slice(20);
    },
    subtle: {
      digest: function (algorithm, data) {
        var name = String(typeof algorithm === 'string' ? algorithm : algorithm && algorithm.name).toUpperCase();
        return new Promise(function (resolve) {
          resolve(__celeris_digest(name, data));
        });
      }
    }
  });

  // ---- networking stubs: requests fail as if offline --------------------------------

  // AbortSignal: an event target that is aborted by its controller, or
  // already aborted by the static helpers. Its `reason` is never undefined
  // once aborted (a browser gives an AbortError when no reason is passed).
  function AbortSignal() {
    this.aborted = false;
    this.reason = undefined;
    this.onabort = null;
    this.__listeners = [];
  }
  AbortSignal.prototype.addEventListener = function (type, listener) {
    if (type === 'abort' && this.__listeners.indexOf(listener) < 0) this.__listeners.push(listener);
  };
  AbortSignal.prototype.removeEventListener = function (type, listener) {
    if (type === 'abort') this.__listeners = this.__listeners.filter(function (l) { return l !== listener; });
  };
  AbortSignal.prototype.throwIfAborted = function () { if (this.aborted) throw this.reason; };
  AbortSignal.prototype.dispatchEvent = function (event) {
    var listeners = this.__listeners.slice();
    if (typeof this.onabort === 'function') this.onabort.call(this, event);
    for (var i = 0; i < listeners.length; i++) listeners[i].call(this, event);
    return true;
  };
  function abortSignal(signal, reason) {
    if (signal.aborted) return;
    signal.aborted = true;
    signal.reason = reason === undefined ? new DOMException('signal is aborted without reason', 'AbortError') : reason;
    signal.dispatchEvent({ type: 'abort', target: signal });
  }
  AbortSignal.abort = function (reason) {
    var signal = new AbortSignal();
    abortSignal(signal, reason);
    return signal;
  };
  AbortSignal.timeout = function (ms) {
    var signal = new AbortSignal();
    setTimeout(function () { abortSignal(signal, new DOMException('signal timed out', 'TimeoutError')); }, ms);
    return signal;
  };
  AbortSignal.any = function (signals) {
    var signal = new AbortSignal();
    Array.prototype.forEach.call(signals, function (source) {
      if (source.aborted) abortSignal(signal, source.reason);
      else source.addEventListener('abort', function () { abortSignal(signal, source.reason); });
    });
    return signal;
  };
  window.AbortSignal = AbortSignal;
  define(window, 'AbortController', function AbortController() {
    this.signal = new AbortSignal();
  });
  window.AbortController.prototype.abort = function (reason) { abortSignal(this.signal, reason); };
  // Channels of one name in this page deliver to each other (not to themselves).
  var broadcastChannels = {};
  define(window, 'BroadcastChannel', function BroadcastChannel(name) {
    var self = this;
    this.name = String(name);
    this.onmessage = null;
    this.__listeners = [];
    this.__closed = false;
    (broadcastChannels[this.name] = broadcastChannels[this.name] || []).push(this);
    this.postMessage = function (data) {
      if (self.__closed) throw new DOMException('BroadcastChannel is closed.', 'InvalidStateError');
      var peers = (broadcastChannels[self.name] || []).slice();
      peers.forEach(function (peer) {
        if (peer === self || peer.__closed) return;
        setTimeout(function () {
          var event = { type: 'message', data: data, origin: '', lastEventId: '', source: null, target: peer };
          if (typeof peer.onmessage === 'function') peer.onmessage(event);
          peer.__listeners.slice().forEach(function (l) { if (typeof l === 'function') l.call(peer, event); });
        }, 0);
      });
    };
    this.close = function () {
      self.__closed = true;
      broadcastChannels[self.name] = (broadcastChannels[self.name] || []).filter(function (c) { return c !== self; });
    };
    this.addEventListener = function (type, listener) { if (type === 'message') self.__listeners.push(listener); };
    this.removeEventListener = function (type, listener) { if (type === 'message') self.__listeners = self.__listeners.filter(function (l) { return l !== listener; }); };
  });

  // Service workers are not run: the page sees a browser that has none.
  var serviceWorker = {
    controller: null,
    ready: new Promise(function () {}),
    oncontrollerchange: null,
    onmessage: null,
    register: function () {
      return Promise.reject(new DOMException('Service workers are not supported in this browser.', 'NotSupportedError'));
    },
    getRegistration: function () { return Promise.resolve(undefined); },
    getRegistrations: function () { return Promise.resolve([]); },
    addEventListener: function () {},
    removeEventListener: function () {}
  };
  Object.defineProperty(navigator, 'serviceWorker', { value: serviceWorker, enumerable: true, configurable: true });

  // Notifications can be constructed and reported, but nothing is shown.
  function Notification(title, options) {
    this.title = String(title);
    this.body = options && options.body !== undefined ? String(options.body) : '';
    this.tag = options && options.tag !== undefined ? String(options.tag) : '';
    this.onclick = null;
    this.onclose = null;
    this.onerror = null;
    this.onshow = null;
  }
  Notification.permission = 'default';
  Notification.maxActions = 0;
  Notification.requestPermission = function (callback) {
    var result = Notification.permission;
    if (typeof callback === 'function') callback(result);
    return Promise.resolve(result);
  };
  Notification.prototype.close = function () {};
  window.Notification = Notification;
  // ---- misc globals pages probe for ---------------------------------------------------

  define(window, 'globalThis', window);
  define(window, 'Image', function Image(width, height) {
    var image = document.createElement('img');
    if (width !== undefined) image.setAttribute('width', String(width));
    if (height !== undefined) image.setAttribute('height', String(height));
    return image;
  });
  (function () {
    var proto = window.HTMLImageElement && window.HTMLImageElement.prototype;
    if (!proto) return;
    function getter(name, read) { Object.defineProperty(proto, name, { get: read, configurable: true, enumerable: true }); }
    getter('naturalWidth', function () { var size = this.__celerisImageSize(); return size ? size.width : 0; });
    getter('naturalHeight', function () { var size = this.__celerisImageSize(); return size ? size.height : 0; });
    getter('complete', function () {
      return !(this.getAttribute('src') || this.getAttribute('srcset')) || !!this.__celerisFailed || !!this.__celerisImageSize();
    });
    getter('currentSrc', function () { return this.src || ''; });
    define(proto, 'decode', function () {
      var image = this;
      return new Promise(function (resolve, reject) {
        if (image.complete) return resolve();
        image.addEventListener('load', function () { resolve(); }, { once: true });
        image.addEventListener('error', function () { reject(new DOMException('The source image cannot be decoded.', 'EncodingError')); }, { once: true });
      });
    });
  })();
  define(window, 'CSS', {
    supports: function (property, value) {
      return arguments.length > 1 ? __celeris_css_supports(String(property), String(value)) : __celeris_css_supports(String(property));
    },
    escape: function (text) {
      if (arguments.length === 0) throw new TypeError("Failed to execute 'escape' on 'CSS': 1 argument required, but only 0 present.");
      text = String(text);
      if (text === '-') return '\\-';
      return text.replace(/^-?\d|[\0-\x7f]/g, function (part) {
        if (part.length === 2) return '-\\' + part.charCodeAt(1).toString(16) + ' ';
        var code = part.charCodeAt(0);
        if (code === 0) return '\ufffd';
        if (code < 32 || code === 127) return '\\' + code.toString(16) + ' ';
        return /[\w-]/.test(part) ? part : '\\' + part;
      }).replace(/^\d/, function (digit) { return '\\' + digit.charCodeAt(0).toString(16) + ' '; });
    }
  });
  // ---- Custom elements ---------------------------------------------------
  // A definition is upgraded onto the elements already in the page and onto
  // every element created or inserted later. `HTMLElement` becomes a
  // callable constructor that returns the element being upgraded, so
  // `class X extends HTMLElement { constructor() { super(); } }` works.
  var customRegistry = {};
  var customWaiting = {};
  var customCount = 0;
  var customByCtor = new Map();
  var pendingUpgrade = null;
  var htmlElementProto = window.HTMLElement.prototype;
  function HTMLElement() {
    // `new X()` by the page makes an element; during an upgrade the constructor gets the element itself.
    var made = customByCtor.get(new.target);
    if (made && (!pendingUpgrade || pendingUpgrade.__celerisEntry !== made)) {
      var fresh = nativeCreateElement.call(document, made.name);
      markCustom(fresh, made);
      return fresh;
    }
    if (!pendingUpgrade) throw new TypeError('Illegal constructor');
    var element = pendingUpgrade;
    pendingUpgrade = null;
    return element;
  }
  function markCustom(element, entry) {
    Object.defineProperty(element, '__celerisCustom', { value: true, configurable: true });
    Object.defineProperty(element, '__celerisEntry', { value: entry, configurable: true });
    Object.defineProperty(element, '__celerisJoined', { value: false, writable: true, configurable: true });
    Object.defineProperty(element, '__celerisTurn', { value: null, writable: true, configurable: true });
    Object.setPrototypeOf(element, entry.ctor.prototype);
  }
  HTMLElement.prototype = htmlElementProto;
  htmlElementProto.constructor = HTMLElement;
  Object.setPrototypeOf(HTMLElement, window.Element);
  Object.getOwnPropertyNames(window).forEach(function (name) {
    var type = Object.getOwnPropertyDescriptor(window, name).value;
    if (typeof type === 'function' && Object.getPrototypeOf(type) === window.HTMLElement) Object.setPrototypeOf(type, HTMLElement);
  });
  window.HTMLElement = HTMLElement;

  function isCustomName(name) {
    return /^[a-z][a-z0-9._]*-[a-z0-9._-]*$/.test(name);
  }
  function customMark(element) {
    return element.__celerisCustom === true;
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

  function reportCustom(error) {
    var text = describeThrown(error);
    var frames = error && typeof error.stack === 'string' ? error.stack.split('\n').slice(1, 4).join(' | ') : '';
    console.error('Uncaught ' + text + (frames ? ' [' + frames + ']' : ' [no stack]'));
  }
  function callCustom(element, name, args) {
    if (typeof element[name] !== 'function') return;
    try { element[name].apply(element, args); } catch (error) { reportCustom(error); }
  }

  // Runs the constructor against `element`, then its attribute callbacks for
  // the observed attributes it already has, then its connected callback.
  function upgradeElement(element, entry) {
    if (customMark(element)) return;
    markCustom(element, entry);
    pendingUpgrade = element;
    try {
      new entry.ctor();
    } catch (error) {
      reportCustom(error);
    } finally {
      pendingUpgrade = null;
    }
    for (var i = 0; i < entry.observed.length; i++) {
      var value = element.getAttribute(entry.observed[i]);
      if (value !== null) callCustom(element, 'attributeChangedCallback', [entry.observed[i], null, value]);
    }
    if (element.isConnected && !element.__celerisJoined) {
      element.__celerisJoined = true;
      callCustom(element, 'connectedCallback', []);
    }
  }
  function inTemplate(element) {
    var parent = element.parentElement;
    return !!parent && parent.closest('template') !== null;
  }
  function entryFor(element) {
    return element && element.nodeType === 1 ? customRegistry[String(element.tagName).toLowerCase()] : undefined;
  }
  // Upgrades every defined element in `root`'s subtree, root included.
  function upgradeTree(root) {
    if (!root || root.nodeType !== 1) return;
    var entry = entryFor(root);
    if (entry) upgradeElement(root, entry);
    var all = root.__celerisEvery('*');
    for (var i = 0; i < all.length; i++) {
      var inner = entryFor(all[i]);
      if (inner) upgradeElement(all[i], inner);
    }
  }
  // The callbacks due after a change of the tree, one element at a time: a moved element
  // leaves and joins again, a new one in the document is upgraded.
  function customReactions() {
    var touched = document.__celerisCustoms();
    if (!touched) return;
    var turn = {};
    var i, element;
    for (i = 0; i < touched.length; i++) if (customMark(touched[i])) touched[i].__celerisTurn = turn;
    for (i = 0; i < touched.length; i++) {
      element = touched[i];
      if (!customMark(element)) {
        var entry = entryFor(element);
        if (entry && element.isConnected && !inTemplate(element)) upgradeElement(element, entry);
        continue;
      }
      // Listed twice, or already handled by a change one of these callbacks made.
      if (element.__celerisTurn !== turn) continue;
      element.__celerisTurn = null;
      if (element.__celerisJoined) {
        element.__celerisJoined = false;
        callCustom(element, 'disconnectedCallback', []);
      }
      if (!element.__celerisJoined && element.isConnected && !inTemplate(element)) {
        element.__celerisJoined = true;
        callCustom(element, 'connectedCallback', []);
      }
    }
  }
  function withReactions(proto, name) {
    var native = proto && proto[name];
    if (typeof native !== 'function') return;
    proto[name] = function () {
      var result = native.apply(this, arguments);
      if (customCount) customReactions();
      return result;
    };
  }
  function setterWithReactions(proto, name) {
    var descriptor = proto && Object.getOwnPropertyDescriptor(proto, name);
    if (!descriptor || !descriptor.set || !descriptor.configurable) return;
    var native = descriptor.set;
    descriptor.set = function (value) {
      native.call(this, value);
      if (customCount) customReactions();
    };
    Object.defineProperty(proto, name, descriptor);
  }

  var customElements = {
    define: function (name, ctor) {
      name = String(name);
      if (typeof ctor !== 'function') throw new TypeError('The constructor must be a function');
      if (!isCustomName(name)) throw new SyntaxError("'" + name + "' is not a valid custom element name");
      if (customRegistry[name]) throw new Error("'" + name + "' has already been defined as a custom element");
      var observed = ctor.observedAttributes ? Array.prototype.slice.call(ctor.observedAttributes).map(String) : [];
      var entry = { name: name, ctor: ctor, observed: observed };
      customRegistry[name] = entry;
      customByCtor.set(ctor, entry);
      // The first call starts the host's record of custom elements that move.
      if (!customCount++) document.__celerisCustoms();
      var waiting = customWaiting[name] || [];
      delete customWaiting[name];
      var existing = document.__celerisEvery(name);
      for (var i = 0; i < existing.length; i++) if (!inTemplate(existing[i])) upgradeElement(existing[i], entry);
      for (var j = 0; j < waiting.length; j++) waiting[j](ctor);
    },
    get: function (name) {
      var entry = customRegistry[String(name)];
      return entry ? entry.ctor : undefined;
    },
    whenDefined: function (name) {
      name = String(name);
      if (customRegistry[name]) return Promise.resolve(customRegistry[name].ctor);
      return new Promise(function (resolve) {
        (customWaiting[name] = customWaiting[name] || []).push(resolve);
      });
    },
    upgrade: function (root) { upgradeTree(root); }
  };
  define(window, 'customElements', customElements);

  // Creation: a defined name is upgraded as soon as the element exists.
  var nativeCreateElement = document.createElement;
  document.createElement = function (name) {
    var element = nativeCreateElement.apply(this, arguments);
    var entry = customRegistry[String(name).toLowerCase()];
    if (entry) upgradeElement(element, entry);
    return element;
  };

  // Insertion and removal drive the connected and disconnected callbacks.
  var nodeProto = window.Node.prototype;
  // ---- Scripts and stylesheets inserted after load ---------------------------------
  // Once the page is complete, a classic script or stylesheet link the page inserts
  // is fetched here, then handed to the engine in insertion order (an element with
  // async = false waits for the ones before it). The engine runs a script as a classic
  // script of its own URL with document.currentScript set, then reports back so its
  // load or error event fires. Module scripts are not run: they fire error.
  var insertedQueue = [];
  var insertedWaiting = {};
  window.__celeris_inserted_left = function () { return Object.keys(insertedWaiting).length; };
  // While a page loads in steps, what its scripts insert is loaded at once too.
  function insertedLive() { return document.readyState === 'complete' || window.__celeris_live_load === true; }
  function insertedFlush() {
    var blocked = false;
    for (var i = 0; i < insertedQueue.length; i++) {
      var entry = insertedQueue[i];
      if (entry.sent) continue;
      if (!entry.ready) { if (!entry.async) blocked = true; continue; }
      if (!entry.async && blocked) continue;
      entry.sent = true;
      if (entry.kind === 'link') __celeris_link_sheet(entry.node, entry.text);
      else if (entry.kind === 'module') {
        entry.modules.forEach(function (m, i) {
          __celeris_dynamic_module(i === entry.modules.length - 1 ? entry.node : 0, m.url, m.text, m.resolved);
        });
      }
      else __celeris_dynamic_ready(entry.node, entry.url, entry.text);
    }
    insertedQueue = insertedQueue.filter(function (entry) { return !entry.sent; });
  }
  window.__celeris_dynamic_done = function (node, ok) {
    var element = insertedWaiting[node];
    delete insertedWaiting[node];
    if (element) insertedFire(element, ok);
  };
  function insertedFire(element, ok) {
    var event = new Event(ok ? 'load' : 'error');
    try { element.dispatchEvent(event); } catch (e) { /* the page's listeners */ }
  }
  function insertedEnqueue(element, entry) {
    entry.node = element.__celeris_node();
    insertedWaiting[entry.node] = element;
    insertedQueue.push(entry);
    return entry;
  }
  function insertedFailed(element, entry, message) {
    console.error(message);
    entry.sent = true;
    entry.ready = true;
    delete insertedWaiting[entry.node];
    insertedFire(element, false);
    insertedFlush();
  }
  // The loader of fetch_prelude.js: not `fetch`, which the page may replace.
  var loadFile = null;
  window.__celeris_take_loader = function (loader) { loadFile = loader; };
  // A module graph is collected here, dependencies before dependents, then handed to
  // the engine one module at a time; the last one carries the element for its event.
  // Every import found is fetched at once, and a module's text is fetched once per page.
  var moduleTexts = Object.create(null);
  function moduleFetch(url) {
    return moduleTexts[url] || (moduleTexts[url] = fetch(url).then(function (response) {
      if (!response.ok) throw new Error('status ' + response.status);
      return response.text();
    }).catch(function (error) {
      delete moduleTexts[url];
      throw error;
    }));
  }
  function moduleCollect(entryUrl, entryText, out) {
    var maps = Array.prototype.map.call(document.querySelectorAll('script[type="importmap"]'), function (map) { return map.textContent; }).join('\0');
    var found = Object.create(null);
    function gather(url, text) {
      var resolved;
      try {
        resolved = __celeris_module_requests(text, url, maps, document.baseURI);
      } catch (error) {
        throw new SyntaxError(url + ': ' + (error && error.message || error));
      }
      var imports = resolved.split('\n').filter(Boolean).map(function (line) { return line.slice(line.lastIndexOf('\t') + 1); });
      found[url] = { url: url, text: text, resolved: resolved, imports: imports, placed: false };
      return Promise.all(imports.filter(function (target) {
        if (found[target]) return false;
        return found[target] = true;
      }).map(function (target) {
        return moduleFetch(target).then(function (body) { return gather(target, body); });
      }));
    }
    return gather(entryUrl, entryText).then(function () {
      var open = [{ module: found[entryUrl], next: 0 }];
      found[entryUrl].placed = true;
      while (open.length) {
        var top = open[open.length - 1];
        if (top.next === top.module.imports.length) { out.push(top.module); open.pop(); continue; }
        var target = found[top.module.imports[top.next++]];
        if (!target.placed) { target.placed = true; open.push({ module: target, next: 0 }); }
      }
    });
  }
  function insertedModule(element) {
    var src = element.getAttribute('src');
    var entry = { kind: 'module', node: 0, url: '', text: '', modules: [], ready: false, sent: false, async: element.__celerisAsync !== false };
    if (src) {
      // The engine fetches and reads the whole graph off this thread.
      entry.url = new URL(src, document.baseURI).href;
      entry.sent = true;
      insertedEnqueue(element, entry);
      import(entry.url).then(function () {
        window.__celeris_dynamic_done(entry.node, true);
      }, function (error) {
        insertedFailed(element, entry, 'Failed to load module ' + entry.url + ': ' + error);
      });
      return;
    }
    entry.url = document.URL || location.href;
    insertedEnqueue(element, entry);
    moduleCollect(entry.url, element.textContent || '', entry.modules).then(function () {
      entry.ready = true;
      insertedFlush();
    }, function (error) {
      insertedFailed(element, entry, 'Failed to load module ' + entry.url + ': ' + error);
    });
  }
  function insertedScript(element) {
    var type = (element.getAttribute('type') || '').toLowerCase();
    if (type === 'module') {
      insertedModule(element);
      return;
    }
    var src = element.getAttribute('src');
    var entry = { kind: 'script', node: 0, url: '', text: '', ready: false, sent: false, async: element.__celerisAsync !== false };
    if (!src) {
      entry.url = document.URL || location.href;
      entry.text = element.textContent || '';
      entry.ready = true;
      insertedEnqueue(element, entry);
      insertedFlush();
      return;
    }
    entry.url = new URL(src, document.baseURI).href;
    insertedEnqueue(element, entry);
    loadFile(entry.url, element.getAttribute('crossorigin')).then(function (response) {
      if (!response.ok) throw new Error('status ' + response.status);
      return response.text();
    }).then(function (text) {
      entry.text = text;
      entry.ready = true;
      insertedFlush();
    }, function (error) {
      insertedFailed(element, entry, 'Failed to load script ' + entry.url + ': ' + error);
    });
  }
  function insertedLink(element) {
    var rel = (element.getAttribute('rel') || '').toLowerCase().split(/\s+/);
    var href = element.getAttribute('href');
    if (!href || rel.indexOf('stylesheet') < 0) return;
    var entry = { kind: 'link', node: 0, url: '', text: '', ready: false, sent: false, async: true };
    entry.url = new URL(href, document.baseURI).href;
    insertedEnqueue(element, entry);
    loadFile(entry.url, element.getAttribute('crossorigin')).then(function (response) {
      if (!response.ok) throw new Error('status ' + response.status);
      return response.text();
    }).then(function (text) {
      entry.text = text;
      entry.ready = true;
      insertedFlush();
    }, function (error) {
      insertedFailed(element, entry, 'Failed to load stylesheet ' + entry.url + ': ' + error);
    });
  }
  // A link that is not a stylesheet (modulepreload, preload, prefetch, icon, ...) is fetched and
  // fires load or error once, on the element; without an href it fires error at once.
  function insertedOtherLink(element, tell) {
    var href = element.getAttribute('href');
    var fired = false;
    function fire(ok) {
      if (fired) return;
      fired = true;
      if (tell) tell(element, ok);
      else insertedFire(element, ok);
    }
    if (!href) {
      setTimeout(function () { fire(false); }, 0);
      return;
    }
    var url;
    try { url = new URL(href, document.baseURI).href; } catch (e) { setTimeout(function () { fire(false); }, 0); return; }
    loadFile(url, element.getAttribute('crossorigin')).then(function (response) {
      fire(response.ok);
    }, function () {
      fire(false);
    });
  }
  // The links of the page's markup. Its stylesheets are there before any script runs, but their
  // events wait for the scripts that listen: `onload` in the markup needs none.
  function markupFire(element, ok) {
    function fire() { insertedFire(element, ok); }
    if (document.readyState !== 'loading' || element.hasAttribute(ok ? 'onload' : 'onerror')) setTimeout(fire, 0);
    else document.addEventListener('DOMContentLoaded', fire, { once: true });
  }
  window.__celeris_markup_links = function (failed) {
    var links = document.querySelectorAll('link[rel][href]');
    for (var i = 0; i < links.length; i++) {
      var link = links[i], rel = link.getAttribute('rel').toLowerCase().split(/\s+/);
      if (rel.indexOf('stylesheet') >= 0) markupFire(link, failed.indexOf(link.__celeris_node()) < 0);
      // Of the hints, only what a page waits for is worth a request.
      else if (rel.indexOf('preload') >= 0 && ((link.getAttribute('as') || '').toLowerCase() === 'style' || link.hasAttribute('onload'))) insertedOtherLink(link, markupFire);
    }
  };
  // A script runs once, wherever it is moved later.
  var startedScripts = new WeakSet();
  function insertedNode(child) {
    if (child.tagName === 'LINK') {
      var rel = (child.getAttribute('rel') || '').toLowerCase().split(/\s+/);
      if (rel.indexOf('stylesheet') >= 0) { if (insertedLive()) insertedLink(child); }
      // Icons, connection hints and the like are not files the page waits for.
      else if (rel.some(function (r) { return r === 'preload' || r === 'modulepreload' || r === 'prefetch'; })) insertedOtherLink(child);
      return;
    }
    if (!insertedLive() || startedScripts.has(child)) return;
    // Without an address or text it waits for them.
    if (!child.getAttribute('src') && !child.textContent) return;
    startedScripts.add(child);
    insertedScript(child);
  }
  // The host notes the links and scripts that come into the document, however they do. The common
  // ways ask for their files at once; the engine asks after each task for the rest.
  function takeInserted() {
    var list = document.__celerisInserted();
    for (var i = 0; list && i < list.length; i++) insertedNode(list[i]);
  }
  window.__celeris_take_inserted = takeInserted;
  function withInserted(proto, name) {
    var native = proto[name];
    proto[name] = function () {
      var result = native.apply(this, arguments);
      takeInserted();
      return result;
    };
  }
  ['appendChild', 'insertBefore', 'replaceChild'].forEach(function (name) { withInserted(nodeProto, name); });
  [window.Element, window.DocumentFragment].forEach(function (owner) {
    ['append', 'prepend'].forEach(function (name) { withInserted(owner.prototype, name); });
  });

  // ---- Tree position ---------------------------------------------------------
  // compareDocumentPosition and friends, for every node kind: a node's chain of
  // ancestors (root first) gives its place in the tree.
  var POSITION = { DISCONNECTED: 1, PRECEDING: 2, FOLLOWING: 4, CONTAINS: 8, CONTAINED_BY: 16, IMPLEMENTATION_SPECIFIC: 32 };
  var treeIds = new WeakMap();
  var treeCounter = 0;
  function ancestorChain(node) {
    var chain = [];
    for (var n = node; n; n = n.parentNode) chain.unshift(n);
    return chain;
  }
  function indexIn(parent, child) {
    var kids = parent.childNodes;
    for (var i = 0; i < kids.length; i++) if (kids[i] === child) return i;
    return -1;
  }
  nodeProto.compareDocumentPosition = function (other) {
    if (other === this) return 0;
    if (other === null || typeof other !== 'object' || typeof other.nodeType !== 'number') {
      throw new TypeError("Failed to execute 'compareDocumentPosition' on 'Node': parameter 1 is not of type 'Node'.");
    }
    var mine = ancestorChain(this), theirs = ancestorChain(other);
    if (mine[0] !== theirs[0]) {
      // Different trees: an arbitrary but consistent order, by when each root was first seen.
      var rootOf = function (n) { if (!treeIds.has(n)) treeIds.set(n, ++treeCounter); return treeIds.get(n); };
      var before = rootOf(mine[0]) < rootOf(theirs[0]);
      return POSITION.DISCONNECTED | POSITION.IMPLEMENTATION_SPECIFIC | (before ? POSITION.FOLLOWING : POSITION.PRECEDING);
    }
    var shared = 0;
    while (shared < mine.length && shared < theirs.length && mine[shared] === theirs[shared]) shared++;
    if (shared === mine.length) return POSITION.CONTAINED_BY | POSITION.FOLLOWING; // other is a descendant of this
    if (shared === theirs.length) return POSITION.CONTAINS | POSITION.PRECEDING; // other is an ancestor of this
    var parent = mine[shared - 1];
    return indexIn(parent, mine[shared]) < indexIn(parent, theirs[shared]) ? POSITION.FOLLOWING : POSITION.PRECEDING;
  };
  if (typeof nodeProto.contains !== 'function') nodeProto.contains = function (other) {
    if (other === null || other === undefined) return false;
    for (var n = other; n; n = n.parentNode) if (n === this) return true;
    return false;
  };
  nodeProto.isSameNode = function (other) { return other === this; };
  nodeProto.getRootNode = function (options) {
    var n = this, composed = !!(options && options.composed);
    for (;;) {
      while (n.parentNode) n = n.parentNode;
      if (!composed || n.tagName !== SHADOW_ROOT_TAG) return n;
      n = n.__celerisUp;
    }
  };
  nodeProto.isEqualNode = function (other) {
    if (!other || other.nodeType !== this.nodeType || other.nodeName !== this.nodeName) return false;
    if (this.nodeValue !== other.nodeValue) return false;
    if (this.nodeType === 1) {
      var a = this.attributes, b = other.attributes;
      if (a.length !== b.length) return false;
      for (var i = 0; i < a.length; i++) {
        if (other.getAttribute(a[i].name) !== a[i].value) return false;
      }
    }
    var kids = this.childNodes, theirKids = other.childNodes;
    if (kids.length !== theirKids.length) return false;
    for (var k = 0; k < kids.length; k++) {
      if (!kids[k].isEqualNode(theirKids[k])) return false;
    }
    return true;
  };
  window.Node.DOCUMENT_POSITION_DISCONNECTED = POSITION.DISCONNECTED;
  window.Node.DOCUMENT_POSITION_PRECEDING = POSITION.PRECEDING;
  window.Node.DOCUMENT_POSITION_FOLLOWING = POSITION.FOLLOWING;
  window.Node.DOCUMENT_POSITION_CONTAINS = POSITION.CONTAINS;
  window.Node.DOCUMENT_POSITION_CONTAINED_BY = POSITION.CONTAINED_BY;
  window.Node.DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC = POSITION.IMPLEMENTATION_SPECIFIC;
  ['appendChild', 'insertBefore', 'replaceChild', 'removeChild'].forEach(function (method) {
    withReactions(nodeProto, method);
    if (Object.prototype.hasOwnProperty.call(window.Document.prototype, method)) withReactions(window.Document.prototype, method);
  });
  [window.Element, window.DocumentFragment, window.Document].forEach(function (owner) {
    if (!owner) return;
    ['append', 'prepend'].forEach(function (method) {
      if (Object.prototype.hasOwnProperty.call(owner.prototype, method)) withReactions(owner.prototype, method);
    });
  });
  withReactions(window.Element.prototype, 'remove');
  withReactions(window.Element.prototype, 'insertAdjacentHTML');
  setterWithReactions(nodeProto, 'textContent');
  setterWithReactions(window.Element.prototype, 'innerHTML');
  setterWithReactions(window.Element.prototype, 'innerText');
  // A copy's custom elements are upgraded at once, unless it was made inside a template's contents.
  function upgradeCopy(copy) {
    var found = document.__celerisCustoms(copy);
    for (var i = 0; found && i < found.length; i++) {
      var entry = entryFor(found[i]);
      if (entry && !customMark(found[i])) upgradeElement(found[i], entry);
    }
    return copy;
  }
  var plainClone = nodeProto.cloneNode;
  nodeProto.cloneNode = function () {
    var copy = plainClone.apply(this, arguments);
    if (this.nodeType === 11 && this.__celerisInert) document.__celerisStartable(copy);
    if (!customCount) return copy;
    if (this.nodeType === 9 || this.ownerDocument !== document) return copy;
    var root = this;
    while (root.parentNode) root = root.parentNode;
    return root.__celerisInert ? copy : upgradeCopy(copy);
  };
  document.importNode = function (node, deep) {
    if (node.nodeType === 9) throw new DOMException("Failed to execute 'importNode' on 'Document': The node provided is a document, which may not be imported.", 'NotSupportedError');
    var copy = plainClone.call(node, !!deep);
    document.__celerisSetOwner(copy, document);
    if (node.nodeType === 11 && node.__celerisInert) document.__celerisStartable(copy);
    return customCount ? upgradeCopy(copy) : copy;
  };

  // Attribute changes reach attributeChangedCallback for observed names.
  var elementProto = window.Element.prototype;
  ['setAttribute', 'removeAttribute'].forEach(function (method) {
    var native = elementProto[method];
    if (typeof native !== 'function') return;
    elementProto[method] = function (name) {
      var key = String(name).toLowerCase();
      var before = customMark(this) ? this.getAttribute(key) : null;
      var result = native.apply(this, arguments);
      if (customMark(this) && this.__celerisEntry.observed.indexOf(key) >= 0) {
        var after = method === 'setAttribute' ? this.getAttribute(key) : null;
        if (before !== after) callCustom(this, 'attributeChangedCallback', [key, before, after]);
      }
      return result;
    };
  });
  // ---- Shadow DOM and template contents ----------------------------------
  // A shadow root is a `celeris-shadow-root` element child of its host. The
  // layout composes it in place of the light children (rendering/shadow.rs),
  // and its own style and script elements belong to the page.
  var SHADOW_ROOT_TAG = 'CELERIS-SHADOW-ROOT';
  function shadowRootOf(host) {
    return host.__celerisShadow;
  }
  // What a shadow root has besides what every node with children has.
  (function (proto) {
    var has = {
      host: function () { return this.__celerisUp; },
      mode: function () { return this.getAttribute('data-mode'); },
      delegatesFocus: function () { return this.hasAttribute('data-delegates'); },
      slotAssignment: function () { return 'named'; },
      clonable: function () { return false; },
      serializable: function () { return false; },
      styleSheets: function () { return Array.prototype.map.call(this.querySelectorAll('style'), styleSheetOf); }
    };
    for (var name in has) Object.defineProperty(proto, name, { get: has[name], enumerable: true, configurable: true });
    Object.defineProperty(proto, 'adoptedStyleSheets', adoptedProperty);
    proto.getElementById = window.DocumentFragment.prototype.getElementById;
  })(window.ShadowRoot.prototype);
  // The nodes a slot shows: its host's children that name it, the first such slot only.
  function assignedTo(slot, flat) {
    var root = slot.getRootNode(), out = [];
    if (root.tagName !== SHADOW_ROOT_TAG) return out;
    var name = slot.getAttribute('name') || '', slots = root.querySelectorAll('slot');
    for (var i = 0; i < slots.length && slots[i] !== slot; i++) {
      if ((slots[i].getAttribute('name') || '') === name && slots[i].getRootNode() === root) return out;
    }
    function add(node) {
      if (flat && node.tagName === 'SLOT' && node.getRootNode().tagName === SHADOW_ROOT_TAG) {
        out.push.apply(out, assignedTo(node, true));
      } else out.push(node);
    }
    for (var child = root.host.firstChild; child; child = child.nextSibling) {
      if (child.nodeType === 1 ? (child.getAttribute('slot') || '') === name : child.nodeType === 3 && name === '') add(child);
    }
    if (flat && !out.length) {
      for (var own = slot.firstChild; own; own = own.nextSibling) if (own.nodeType === 1 || own.nodeType === 3) add(own);
    }
    return out;
  }
  window.HTMLSlotElement.prototype.assignedNodes = function assignedNodes(options) { return assignedTo(this, !!(options && options.flatten)); };
  window.HTMLSlotElement.prototype.assignedElements = function assignedElements(options) {
    return assignedTo(this, !!(options && options.flatten)).filter(function (node) { return node.nodeType === 1; });
  };
  [window.Element.prototype, window.Text.prototype].forEach(function (proto) {
    Object.defineProperty(proto, 'assignedSlot', { configurable: true, enumerable: true, get: function () {
      var host = this.parentNode, root = host && host.nodeType === 1 ? shadowRootOf(host) : null;
      if (!root || root.mode !== 'open') return null;
      var slots = root.querySelectorAll('slot');
      for (var i = 0; i < slots.length; i++) if (assignedTo(slots[i]).indexOf(this) >= 0) return slots[i];
      return null;
    } });
  });
  // `slotchange`: a shadow tree is watched once something listens for it there.
  (function () {
    var watched = new WeakSet();
    function watch(root) {
      if (watched.has(root)) return;
      watched.add(root);
      var known = new WeakMap();
      function check() {
        var slots = root.querySelectorAll('slot');
        for (var i = 0; i < slots.length; i++) {
          if (slots[i].getRootNode() !== root) continue;
          var now = assignedTo(slots[i]), before = known.get(slots[i]) || [];
          if (now.length === before.length && now.every(function (node, at) { return node === before[at]; })) continue;
          known.set(slots[i], now);
          slots[i].dispatchEvent(new Event('slotchange', { bubbles: true }));
        }
      }
      new MutationObserver(check).observe(root, { childList: true, subtree: true, attributes: true, attributeFilter: ['name'] });
      new MutationObserver(check).observe(root.host, { childList: true });
      check();
    }
    function find(target, tries) {
      var root = target.getRootNode();
      if (root.tagName === SHADOW_ROOT_TAG) watch(root);
      else if (tries) setTimeout(function () { find(target, tries - 1); }, 0);
    }
    var native = window.EventTarget.prototype.addEventListener;
    window.EventTarget.prototype.addEventListener = function addEventListener(type) {
      if (type === 'slotchange' && this && typeof this.getRootNode === 'function') {
        var target = this;
        queueMicrotask(function () { find(target, 2); });
      }
      return native.apply(this, arguments);
    };
  })();
  // ---- Layout metrics -----------------------------------------------------
  // elementFromPoint takes the last element in document order that contains the point.
  (function () {
    function box(element) { return element.getBoundingClientRect(); }
    document.elementFromPoint = function (x, y) {
      var scale = window.devicePixelRatio || 1;
      if (x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight) return null;
      var hit = document.__celerisNodeAt((x + window.scrollX) * scale, (y + window.scrollY) * scale);
      if (hit) return window.__celeris_seen_from(hit, document);
      var all = document.querySelectorAll('*');
      for (var i = all.length - 1; i >= 0; i--) {
        var b = box(all[i]);
        if (x >= b.left && x < b.right && y >= b.top && y < b.bottom) return all[i];
      }
      return document.documentElement || null;
    };
    document.elementsFromPoint = function (x, y) {
      var out = [];
      var all = document.querySelectorAll('*');
      for (var i = all.length - 1; i >= 0; i--) {
        var b = box(all[i]);
        if (x >= b.left && x < b.right && y >= b.top && y < b.bottom) out.push(all[i]);
      }
      return out;
    };
  })();

  window.ShadowRoot.prototype.elementFromPoint = function (x, y) {
    var scale = window.devicePixelRatio || 1;
    if (x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight) return null;
    var hit = document.__celerisNodeAt((x + window.scrollX) * scale, (y + window.scrollY) * scale);
    return hit && window.__celeris_seen_from(hit, this);
  };
  window.ShadowRoot.prototype.elementsFromPoint = function (x, y) {
    var hit = this.elementFromPoint(x, y);
    return hit ? [hit].concat(document.elementsFromPoint(x, y).filter(function (other) { return other !== hit; })) : [];
  };
  window.Element.prototype.attachShadow = function (init) {
    if (!init || (init.mode !== 'open' && init.mode !== 'closed')) {
      throw new TypeError("Failed to execute 'attachShadow': mode must be 'open' or 'closed'");
    }
    var root = shadowRootOf(this);
    if (root) {
      if (!root.hasAttribute('data-declared') || root.mode !== init.mode) {
        throw new DOMException("Failed to execute 'attachShadow' on 'Element': Shadow root cannot be created on a host which already hosts a shadow tree.", 'NotSupportedError');
      }
      // The one the markup declared is the component's to fill.
      root.removeAttribute('data-declared');
      root.textContent = '';
      return root;
    }
    root = document.createElement('celeris-shadow-root');
    root.setAttribute('data-mode', init.mode);
    if (init.delegatesFocus) root.setAttribute('data-delegates', '');
    this.insertBefore(root, this.firstChild);
    return root;
  };
  Object.defineProperty(window.Element.prototype, 'shadowRoot', {
    configurable: true,
    get: function () {
      var root = shadowRootOf(this);
      return root && root.mode === 'open' ? root : null;
    }
  });
  // A template's contents are its children, moved into a fragment on first use.
  Object.defineProperty(window.HTMLTemplateElement.prototype, 'content', {
    configurable: true,
    get: function () {
      if (!this.__celerisContent) {
        var fragment = document.createDocumentFragment();
        Object.defineProperty(fragment, '__celerisInert', { value: true });
        var children = Array.prototype.slice.call(this.childNodes);
        for (var i = 0; i < children.length; i++) fragment.appendChild(children[i]);
        Object.defineProperty(this, '__celerisContent', { value: fragment, configurable: true });
      }
      return this.__celerisContent;
    }
  });
  // Its markup is that of the fragment, also when it is set again.
  (function () {
    var markup = Object.getOwnPropertyDescriptor(window.Element.prototype, 'innerHTML');
    Object.defineProperty(window.HTMLTemplateElement.prototype, 'innerHTML', {
      configurable: true,
      enumerable: markup.enumerable,
      get: function () { return markup.get.call(this.__celerisContent || this); },
      set: function (value) { markup.set.call(this.__celerisContent || this, value); }
    });
  })();

  define(window, 'DOMException', function DOMException(message, name) {
    this.message = message === undefined ? '' : String(message);
    this.name = name === undefined ? 'Error' : String(name);
  });

  // The DOM interfaces (Node, Element, HTMLDivElement, Text, ...) come from
  // the host; these two have no nodes of their own yet.
  define(window, 'HTMLDocument', window.Document);
  function ShadowRoot() { throw new TypeError('Illegal constructor'); }
  ShadowRoot.prototype = window.ShadowRoot.prototype;
  ShadowRoot.prototype.constructor = ShadowRoot;
  define(window, 'ShadowRoot', ShadowRoot);
  [ShadowRoot, window.DocumentFragment].forEach(function (type) {
    Object.defineProperty(type, Symbol.hasInstance, { configurable: true, value: function (value) {
      return (this === type && !!value && value.tagName === SHADOW_ROOT_TAG) || Function.prototype[Symbol.hasInstance].call(this, value);
    } });
  });
  // DOMRect and DOMRectReadOnly.
  (function () {
    function DOMRectReadOnly(x, y, width, height) {
      if (!new.target) throw new TypeError("Failed to construct 'DOMRect': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
      Object.defineProperty(this, '__rect', { value: [+x || 0, +y || 0, +width || 0, +height || 0] });
    }
    function DOMRect(x, y, width, height) { return Reflect.construct(DOMRectReadOnly, [x, y, width, height], new.target || DOMRect); }
    Object.setPrototypeOf(DOMRect, DOMRectReadOnly);
    DOMRect.prototype = Object.create(DOMRectReadOnly.prototype, { constructor: { value: DOMRect, writable: true, configurable: true } });
    ['x', 'y', 'width', 'height'].forEach(function (name, at) {
      var get = function () { return this.__rect[at]; };
      Object.defineProperty(DOMRectReadOnly.prototype, name, { get: get, enumerable: true, configurable: true });
      Object.defineProperty(DOMRect.prototype, name, { get: get, set: function (value) { this.__rect[at] = +value; }, enumerable: true, configurable: true });
    });
    [
      ['top', function (r) { return Math.min(r[1], r[1] + r[3]); }], ['left', function (r) { return Math.min(r[0], r[0] + r[2]); }],
      ['bottom', function (r) { return Math.max(r[1], r[1] + r[3]); }], ['right', function (r) { return Math.max(r[0], r[0] + r[2]); }]
    ].forEach(function (side) {
      Object.defineProperty(DOMRectReadOnly.prototype, side[0], { get: function () { return side[1](this.__rect); }, enumerable: true, configurable: true });
    });
    DOMRectReadOnly.prototype.toJSON = function toJSON() {
      return { x: this.x, y: this.y, width: this.width, height: this.height, top: this.top, right: this.right, bottom: this.bottom, left: this.left };
    };
    [DOMRect, DOMRectReadOnly].forEach(function (type) {
      Object.defineProperty(type, 'fromRect', { value: function fromRect(other) { other = other || {}; return new type(other.x, other.y, other.width, other.height); }, writable: true, enumerable: true, configurable: true });
      Object.defineProperty(type.prototype, Symbol.toStringTag, { value: type.name, configurable: true });
      window[type.name] = type;
    });
  })();

  // XML goes through the HTML rules for markup too; only the document around it differs.
  function DOMParser() {}
  DOMParser.prototype.parseFromString = function (text, type) {
    type = String(type);
    if (type === 'text/html') return document.__celerisParseDocument(String(text));
    if (['text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml'].indexOf(type) < 0) {
      throw new TypeError("Failed to execute 'parseFromString' on 'DOMParser': The provided value '" + type + "' is not a valid enum value of type SupportedType.");
    }
    var made = document.__celerisParseDocument(null, String(text));
    made.contentType = type;
    return made;
  };
  window.DOMParser = DOMParser;

  // navigator.storage and navigator.permissions. Only Web Storage counts towards the usage; there is
  // no private file system, and no permission is ever granted, so those say so.
  (function () {
    function StorageManager() { throw new TypeError('Illegal constructor'); }
    StorageManager.prototype.estimate = function estimate() {
      var usage = 0;
      for (var i = 0; i < localStorage.length; i++) {
        var key = localStorage.key(i);
        usage += 2 * (key.length + (localStorage.getItem(key) || '').length);
      }
      return Promise.resolve({ quota: 10 * 1024 * 1024, usage: usage });
    };
    StorageManager.prototype.persisted = function persisted() { return Promise.resolve(false); };
    StorageManager.prototype.persist = function persist() { return Promise.resolve(false); };
    StorageManager.prototype.getDirectory = function getDirectory() {
      return Promise.reject(new DOMException('No private file system for this origin', 'SecurityError'));
    };
    function Permissions() { throw new TypeError('Illegal constructor'); }
    function PermissionStatus() { throw new TypeError('Illegal constructor'); }
    PermissionStatus.prototype = Object.create(EventTarget.prototype, {
      constructor: { value: PermissionStatus, writable: true, configurable: true }
    });
    var known = ['geolocation', 'notifications', 'push', 'midi', 'camera', 'microphone', 'background-sync',
      'persistent-storage', 'accelerometer', 'gyroscope', 'magnetometer', 'screen-wake-lock', 'storage-access',
      'clipboard-read', 'clipboard-write', 'payment-handler', 'idle-detection', 'window-management', 'local-fonts'];
    Permissions.prototype.query = function query(descriptor) {
      var name = descriptor && descriptor.name;
      if (known.indexOf(name) < 0) {
        return Promise.reject(new TypeError("Failed to execute 'query' on 'Permissions': '" + name + "' is not a permission name"));
      }
      var status = Object.create(PermissionStatus.prototype);
      Object.defineProperty(status, 'name', { value: name, enumerable: true });
      Object.defineProperty(status, 'state', { value: 'denied', enumerable: true });
      status.onchange = null;
      return Promise.resolve(status);
    };
    [[StorageManager, 'storage'], [Permissions, 'permissions']].forEach(function (pair) {
      Object.defineProperty(pair[0].prototype, Symbol.toStringTag, { value: pair[0].name, configurable: true });
      window[pair[0].name] = pair[0];
      Object.defineProperty(navigator, pair[1], { value: Object.create(pair[0].prototype), enumerable: true, configurable: true });
    });
    window.PermissionStatus = PermissionStatus;
  })();

  // navigator.sendBeacon queues a POST that outlives the page; a keepalive fetch is the closest equivalent.
  if (window.navigator && typeof navigator.sendBeacon !== 'function') {
    navigator.sendBeacon = function (url, data) {
      try {
        fetch(String(url), { method: 'POST', body: data === undefined ? undefined : data, keepalive: true, credentials: 'include' })
          .catch(function () {});
        return true;
      } catch (error) {
        return false;
      }
    };
  }

  // Interfaces that pages test for or extend (instanceof checks, feature detection, their
  // names in bundled code). Where the engine has no object of the kind yet, the constructor
  // throws "Illegal constructor" like the browser does for its own interfaces. Option and
  // Audio build their elements, as they do in browsers.
  function interfaceBase(name) {
    return name && window[name] ? window[name].prototype : Object.prototype;
  }
  function illegalInterface(name, base) {
    var ctor = function () { throw new TypeError('Illegal constructor'); };
    ctor.prototype = Object.create(interfaceBase(base));
    ctor.prototype.constructor = ctor;
    Object.defineProperty(ctor, 'name', { value: name });
    return ctor;
  }
  // `new EventTarget()` makes a plain target: the host's constructor cannot be called with new.
  // The new target shares the host's prototype, so its listeners and dispatch are the same.
  (function () {
    var host = window.EventTarget;
    if (!host || !host.prototype) return;
    var EventTargetCtor = function EventTarget() { return Object.create(EventTargetCtor.prototype); };
    EventTargetCtor.prototype = host.prototype;
    host.prototype.constructor = EventTargetCtor;
    Object.setPrototypeOf(window.Node, EventTargetCtor);
    window.EventTarget = EventTargetCtor;
  })();
  // `new Text('x')`, `new Comment('x')` and `new DocumentFragment()`.
  [
    ['Text', function (data) { return document.createTextNode(data === undefined ? '' : data); }],
    ['Comment', function (data) { return document.createComment(data === undefined ? '' : data); }],
    ['DocumentFragment', function () { return document.createDocumentFragment(); }]
  ].forEach(function (entry) {
    var host = window[entry[0]], make = entry[1];
    if (!host || !host.prototype) return;
    var ctor = function (data) {
      if (!new.target) throw new TypeError("Failed to construct '" + entry[0] + "': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
      return make(data);
    };
    ctor.prototype = host.prototype;
    Object.setPrototypeOf(ctor, Object.getPrototypeOf(host));
    Object.defineProperty(ctor, 'name', { value: entry[0] });
    Object.defineProperty(ctor, 'length', { value: 0 });
    Object.defineProperty(host.prototype, 'constructor', { value: ctor, writable: true, configurable: true });
    window[entry[0]] = ctor;
  });
  if (window.Element.prototype.replaceChildren) {
    [window.DocumentFragment, window.Document].forEach(function (owner) {
      if (!owner.prototype.replaceChildren) Object.defineProperty(owner.prototype, 'replaceChildren', { value: window.Element.prototype.replaceChildren, writable: true, enumerable: true, configurable: true });
    });
  }
  [
    ['DocumentType', 'Node'], ['Attr', 'Node'], ['NamedNodeMap', null], ['DOMTokenList', null], ['NodeList', null],
    ['HTMLCollection', null], ['CSSRule', null], ['StyleSheet', null], ['CSSRuleList', null],
    ['CustomElementRegistry', null], ['MutationRecord', null], ['IntersectionObserverEntry', null],
    ['ResizeObserverEntry', null], ['Range', null], ['Selection', null], ['MediaQueryList', 'EventTarget'],
    ['Navigator', null], ['Location', null], ['Crypto', null], ['SubtleCrypto', null],
    ['DOMRect', null], ['DOMRectReadOnly', null], ['DOMMatrix', null], ['DOMParser', null], ['XMLSerializer', null],
    ['EventSource', 'EventTarget'], ['PromiseRejectionEvent', 'Event'],
    ['ClipboardEvent', 'Event'], ['Touch', null], ['Gamepad', null], ['TrustedHTML', null], ['ElementInternals', null],
    ['Path2D', null], ['OffscreenCanvas', 'EventTarget'], ['ImageBitmap', null], ['AudioContext', 'EventTarget'],
    ['MediaSource', 'EventTarget'], ['MediaStream', 'EventTarget'], ['RTCPeerConnection', 'EventTarget'],
    ['MessagePort', 'EventTarget'],
    ['ServiceWorkerRegistration', 'EventTarget'], ['DOMStringMap', null]
  ].forEach(function (pair) {
    define(window, pair[0], illegalInterface(pair[0], pair[1]));
  });
  if (window.__celeris_attr_prototype) {
    Object.setPrototypeOf(window.__celeris_attr_prototype, Attr.prototype);
    delete window.__celeris_attr_prototype;
  }
  // No media can be fed from script yet, so no type is supported.
  window.MediaSource.isTypeSupported = function isTypeSupported() { return false; };
  function elementConstructor(name, tag) {
    var ctor = function (first) {
      var element = document.createElement(tag);
      if (name === 'Option') {
        if (first !== undefined) element.textContent = String(first);
        return element;
      }
      if (first !== undefined) element.setAttribute('src', String(first));
      return element;
    };
    ctor.prototype = Object.create(interfaceBase('HTMLElement'));
    ctor.prototype.constructor = ctor;
    return ctor;
  }
  // Media elements: no media is decoded yet, so playback is a stub. The state is what a page
  // reads and writes (paused, currentTime, volume, muted); play() resolves and fires the usual
  // events in order, and canPlayType answers for the common formats.
  (function () {
    var proto = window.HTMLMediaElement && window.HTMLMediaElement.prototype;
    if (!proto) return;
    var COMMON = {
      'audio/mpeg': 'probably', 'audio/mp3': 'probably', 'audio/mp4': 'maybe', 'audio/aac': 'maybe',
      'audio/ogg': 'maybe', 'audio/wav': 'maybe', 'audio/webm': 'maybe', 'audio/flac': 'maybe',
      'video/mp4': 'maybe', 'video/webm': 'maybe', 'video/ogg': 'maybe'
    };
    function state(element) {
      if (!element.__celerisMedia) {
        Object.defineProperty(element, '__celerisMedia', {
          value: { paused: true, currentTime: 0, volume: 1, muted: false, playbackRate: 1, loop: false,
            autoplay: false, controls: false, readyState: 0, networkState: 0, ended: false, seeking: false },
          enumerable: false
        });
      }
      return element.__celerisMedia;
    }
    function fire(element, type) {
      setTimeout(function () { element.dispatchEvent(new Event(type)); }, 0);
    }
    proto.canPlayType = function (type) {
      var key = String(type || '').split(';')[0].trim().toLowerCase();
      return COMMON[key] || '';
    };
    proto.play = function () {
      var st = state(this);
      var element = this;
      if (st.paused) {
        st.paused = false;
        st.ended = false;
        if (st.readyState < 4) st.readyState = 4;
        fire(element, 'play');
        fire(element, 'playing');
      }
      return Promise.resolve();
    };
    proto.pause = function () {
      var st = state(this);
      if (!st.paused) {
        st.paused = true;
        fire(this, 'pause');
      }
    };
    proto.load = function () {
      var st = state(this);
      st.paused = true;
      st.currentTime = 0;
      st.readyState = 0;
      fire(this, 'emptied');
      fire(this, 'loadstart');
    };
    proto.addTextTrack = function () { return { mode: 'disabled', cues: [], addCue: function () {} }; };
    Object.defineProperty(proto, 'paused', { configurable: true, get: function () { return state(this).paused; } });
    Object.defineProperty(proto, 'ended', { configurable: true, get: function () { return state(this).ended; } });
    Object.defineProperty(proto, 'seeking', { configurable: true, get: function () { return state(this).seeking; } });
    Object.defineProperty(proto, 'readyState', { configurable: true, get: function () { return state(this).readyState; } });
    Object.defineProperty(proto, 'networkState', { configurable: true, get: function () { return state(this).networkState; } });
    Object.defineProperty(proto, 'duration', { configurable: true, get: function () { return state(this).readyState ? 0 : NaN; } });
    Object.defineProperty(proto, 'currentTime', {
      configurable: true,
      get: function () { return state(this).currentTime; },
      set: function (value) { state(this).currentTime = Math.max(0, Number(value) || 0); fire(this, 'seeked'); }
    });
    Object.defineProperty(proto, 'volume', {
      configurable: true,
      get: function () { return state(this).volume; },
      set: function (value) {
        var v = Number(value);
        if (!(v >= 0 && v <= 1)) throw new RangeError('The volume provided (' + value + ') is outside the range [0, 1].');
        state(this).volume = v;
        fire(this, 'volumechange');
      }
    });
    Object.defineProperty(proto, 'playbackRate', {
      configurable: true,
      get: function () { return state(this).playbackRate; },
      set: function (value) { state(this).playbackRate = Number(value) || 1; fire(this, 'ratechange'); }
    });
    [['muted', 'volumechange'], ['loop', null], ['autoplay', null], ['controls', null]].forEach(function (pair) {
      Object.defineProperty(proto, pair[0], {
        configurable: true,
        get: function () { return state(this)[pair[0]]; },
        set: function (value) {
          state(this)[pair[0]] = !!value;
          if (pair[1]) fire(this, pair[1]);
        }
      });
    });
    // The readiness events a page waits on after load() or a source change.
    window.HTMLMediaElement.HAVE_NOTHING = 0;
    window.HTMLMediaElement.HAVE_METADATA = 1;
    window.HTMLMediaElement.HAVE_CURRENT_DATA = 2;
    window.HTMLMediaElement.HAVE_FUTURE_DATA = 3;
    window.HTMLMediaElement.HAVE_ENOUGH_DATA = 4;
  })();
  define(window, 'Option', elementConstructor('Option', 'option'));
  define(window, 'Audio', elementConstructor('Audio', 'audio'));
  // `window` inherits from Window.prototype, which reaches EventTarget, so
  // `window instanceof Window` holds and library feature checks see the global.
  function Window() { throw new TypeError('Illegal constructor'); }
  Window.prototype = Object.create(EventTarget.prototype);
  Window.prototype.constructor = Window;
  try { Object.setPrototypeOf(window, Window.prototype); } catch (error) { /* keep the plain global */ }
  define(window, 'Window', Window);
  ['UIEvent', 'MouseEvent', 'KeyboardEvent', 'FocusEvent', 'InputEvent', 'PointerEvent', 'TouchEvent',
    'WheelEvent', 'CompositionEvent', 'ErrorEvent', 'MessageEvent', 'PopStateEvent', 'HashChangeEvent', 'StorageEvent',
    'ProgressEvent', 'AnimationEvent', 'TransitionEvent', 'SubmitEvent', 'PageTransitionEvent', 'DragEvent'].forEach(function (name) {
    var parents = { MouseEvent: 'UIEvent', KeyboardEvent: 'UIEvent', FocusEvent: 'UIEvent', InputEvent: 'UIEvent', TouchEvent: 'UIEvent',
      CompositionEvent: 'UIEvent', PointerEvent: 'MouseEvent', WheelEvent: 'MouseEvent', DragEvent: 'MouseEvent' };
    var Parent = window[parents[name]] || Event;
    var Sub = function (type, init) {
      Event.call(this, type, init);
      if (init) for (var key in init) if (!(key in Event.prototype) && !Object.prototype.hasOwnProperty.call(this, key)) this[key] = init[key];
    };
    Sub.prototype = Object.create(Parent.prototype);
    Sub.prototype.constructor = Sub;
    define(window, name, Sub);
  });
  // What an event has when its creator did not say.
  (function () {
    var shared = {
      UIEvent: { view: null, detail: 0 },
      MouseEvent: { clientX: 0, clientY: 0, screenX: 0, screenY: 0, movementX: 0, movementY: 0, button: 0, buttons: 0, relatedTarget: null,
        altKey: false, ctrlKey: false, metaKey: false, shiftKey: false },
      KeyboardEvent: { altKey: false, ctrlKey: false, metaKey: false, shiftKey: false, key: '', code: '', repeat: false, isComposing: false, location: 0, keyCode: 0, charCode: 0 },
      PointerEvent: { pointerId: 0, pointerType: '', isPrimary: false, pressure: 0, width: 1, height: 1, tiltX: 0, tiltY: 0, twist: 0, tangentialPressure: 0 },
      WheelEvent: { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 },
      FocusEvent: { relatedTarget: null },
      SubmitEvent: { submitter: null }
    };
    Object.keys(shared).forEach(function (name) {
      var proto = window[name] && window[name].prototype;
      if (!proto) return;
      Object.keys(shared[name]).forEach(function (key) {
        Object.defineProperty(proto, key, { value: shared[name][key], writable: true, enumerable: true, configurable: true });
      });
    });
    var mouse = window.MouseEvent.prototype;
    var read = function (name, get) { Object.defineProperty(mouse, name, { configurable: true, enumerable: true, get: get, set: function () {} }); };
    // From the padding edge of the target.
    var within = function (event, side, start) {
      var target = event.target;
      if (!target || !target.getBoundingClientRect) return event[start];
      return event[start] - target.getBoundingClientRect()[side] - (target[side === 'left' ? 'clientLeft' : 'clientTop'] || 0);
    };
    read('x', function () { return this.clientX; });
    read('y', function () { return this.clientY; });
    read('offsetX', function () { return within(this, 'left', 'clientX'); });
    read('offsetY', function () { return within(this, 'top', 'clientY'); });
    read('which', function () { return /move|over|out|enter|leave/.test(this.type) && !this.buttons ? 0 : this.button + 1; });
    var modified = function (key) {
      return key === 'Alt' ? this.altKey : key === 'Control' ? this.ctrlKey : key === 'Meta' ? this.metaKey : key === 'Shift' ? this.shiftKey : false;
    };
    mouse.getModifierState = modified;
    window.KeyboardEvent.prototype.getModifierState = modified;
  })();

  if (window.SVGSVGElement && SVGSVGElement.prototype) {
    SVGSVGElement.prototype.createSVGRect = function () { return { x: 0, y: 0, width: 0, height: 0 }; };
    SVGSVGElement.prototype.createSVGPoint = function () {
      return {
        x: 0, y: 0,
        matrixTransform: function (m) { return { x: m.a * this.x + m.c * this.y + m.e, y: m.b * this.x + m.d * this.y + m.f }; }
      };
    };
  }
  document.visibilityState = 'visible';
  document.hidden = false;
  document.hasFocus = function () { return true; };
  document.characterSet = 'UTF-8';
  document.charset = 'UTF-8';
  document.compatMode = 'CSS1Compat';
  document.contentType = 'text/html';
  document.defaultView = window;
  if (!document.currentScript) document.currentScript = null;

  // Tree traversal: NodeFilter, TreeWalker, NodeIterator.
  var NodeFilter = {
    FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3,
    SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 0x1, SHOW_ATTRIBUTE: 0x2, SHOW_TEXT: 0x4,
    SHOW_CDATA_SECTION: 0x8, SHOW_PROCESSING_INSTRUCTION: 0x40, SHOW_COMMENT: 0x80,
    SHOW_DOCUMENT: 0x100, SHOW_DOCUMENT_TYPE: 0x200, SHOW_DOCUMENT_FRAGMENT: 0x400
  };
  define(window, 'NodeFilter', NodeFilter);
  function acceptNode(walker, node) {
    var bit = 1 << ((node.nodeType || 1) - 1);
    if (!(walker.whatToShow & bit)) return NodeFilter.FILTER_SKIP;
    var filter = walker.filter;
    if (!filter) return NodeFilter.FILTER_ACCEPT;
    return typeof filter === 'function' ? filter(node) : filter.acceptNode(node);
  }
  function TreeWalker(root, whatToShow, filter) {
    this.root = root;
    this.whatToShow = whatToShow === undefined ? NodeFilter.SHOW_ALL : whatToShow >>> 0;
    this.filter = filter || null;
    this.currentNode = root;
  }
  // The first or last accepted child, descending through skipped ones.
  function walkChild(walker, first) {
    var node = first ? walker.currentNode.firstChild : walker.currentNode.lastChild;
    while (node) {
      var result = acceptNode(walker, node);
      if (result === NodeFilter.FILTER_ACCEPT) { walker.currentNode = node; return node; }
      if (result === NodeFilter.FILTER_SKIP) {
        var child = first ? node.firstChild : node.lastChild;
        if (child) { node = child; continue; }
      }
      while (node) {
        var sibling = first ? node.nextSibling : node.previousSibling;
        if (sibling) { node = sibling; break; }
        var parent = node.parentNode;
        if (!parent || parent === walker.root || parent === walker.currentNode) return null;
        node = parent;
      }
    }
    return null;
  }
  function walkSibling(walker, next) {
    var node = walker.currentNode;
    if (node === walker.root) return null;
    while (true) {
      var sibling = next ? node.nextSibling : node.previousSibling;
      while (sibling) {
        node = sibling;
        var result = acceptNode(walker, node);
        if (result === NodeFilter.FILTER_ACCEPT) { walker.currentNode = node; return node; }
        sibling = next ? node.firstChild : node.lastChild;
        if (result === NodeFilter.FILTER_REJECT || !sibling) sibling = next ? node.nextSibling : node.previousSibling;
      }
      node = node.parentNode;
      if (!node || node === walker.root) return null;
      if (acceptNode(walker, node) === NodeFilter.FILTER_ACCEPT) return null;
    }
  }
  TreeWalker.prototype.parentNode = function () {
    var node = this.currentNode;
    while (node && node !== this.root) {
      node = node.parentNode;
      if (node && acceptNode(this, node) === NodeFilter.FILTER_ACCEPT) { this.currentNode = node; return node; }
    }
    return null;
  };
  TreeWalker.prototype.firstChild = function () { return walkChild(this, true); };
  TreeWalker.prototype.lastChild = function () { return walkChild(this, false); };
  TreeWalker.prototype.nextSibling = function () { return walkSibling(this, true); };
  TreeWalker.prototype.previousSibling = function () { return walkSibling(this, false); };
  TreeWalker.prototype.nextNode = function () {
    var node = this.currentNode, result = NodeFilter.FILTER_ACCEPT;
    while (true) {
      while (result !== NodeFilter.FILTER_REJECT && node.firstChild) {
        node = node.firstChild;
        result = acceptNode(this, node);
        if (result === NodeFilter.FILTER_ACCEPT) { this.currentNode = node; return node; }
      }
      var next = null, temp = node;
      while (temp && temp !== this.root) {
        if (temp.nextSibling) { next = temp.nextSibling; break; }
        temp = temp.parentNode;
      }
      if (!next) return null;
      node = next;
      result = acceptNode(this, node);
      if (result === NodeFilter.FILTER_ACCEPT) { this.currentNode = node; return node; }
    }
  };
  TreeWalker.prototype.previousNode = function () {
    var node = this.currentNode;
    while (node !== this.root) {
      var sibling = node.previousSibling;
      while (sibling) {
        node = sibling;
        var result = acceptNode(this, node);
        while (result !== NodeFilter.FILTER_REJECT && node.lastChild) {
          node = node.lastChild;
          result = acceptNode(this, node);
        }
        if (result === NodeFilter.FILTER_ACCEPT) { this.currentNode = node; return node; }
        sibling = node.previousSibling;
      }
      if (node === this.root || !node.parentNode) return null;
      node = node.parentNode;
      if (acceptNode(this, node) === NodeFilter.FILTER_ACCEPT) { this.currentNode = node; return node; }
    }
    return null;
  };
  function NodeIterator(root, whatToShow, filter) {
    this.root = root;
    this.whatToShow = whatToShow === undefined ? NodeFilter.SHOW_ALL : whatToShow >>> 0;
    this.filter = filter || null;
    this.referenceNode = root;
    this.pointerBeforeReferenceNode = true;
  }
  function followingNode(node, root) {
    if (node.firstChild) return node.firstChild;
    while (node && node !== root) {
      if (node.nextSibling) return node.nextSibling;
      node = node.parentNode;
    }
    return null;
  }
  function precedingNode(node, root) {
    if (node === root) return null;
    var sibling = node.previousSibling;
    if (!sibling) return node.parentNode;
    while (sibling.lastChild) sibling = sibling.lastChild;
    return sibling;
  }
  NodeIterator.prototype.nextNode = function () {
    var node = this.referenceNode, before = this.pointerBeforeReferenceNode;
    while (true) {
      if (before) before = false;
      else { node = followingNode(node, this.root); if (!node) return null; }
      if (acceptNode(this, node) === NodeFilter.FILTER_ACCEPT) {
        this.referenceNode = node; this.pointerBeforeReferenceNode = false; return node;
      }
    }
  };
  NodeIterator.prototype.previousNode = function () {
    var node = this.referenceNode, before = this.pointerBeforeReferenceNode;
    while (true) {
      if (!before) before = true;
      else { node = precedingNode(node, this.root); if (!node) return null; }
      if (acceptNode(this, node) === NodeFilter.FILTER_ACCEPT) {
        this.referenceNode = node; this.pointerBeforeReferenceNode = true; return node;
      }
    }
  };
  NodeIterator.prototype.detach = function () {};
  define(window, 'TreeWalker', TreeWalker);
  define(window, 'NodeIterator', NodeIterator);
  document.createTreeWalker = function (root, whatToShow, filter) { return new TreeWalker(root, whatToShow, filter); };
  document.createNodeIterator = function (root, whatToShow, filter) { return new NodeIterator(root, whatToShow, filter); };

  // Canvas 2D context. Drawing state, styles and transforms behave as the
  // spec says; the bitmap is not rasterized yet, so drawing calls change no
  // pixels and pixel reads return transparent black.
  function CanvasRenderingContext2D(canvas) {
    this.canvas = canvas;
    this.__state = {
      fillStyle: '#000000', strokeStyle: '#000000', lineWidth: 1, globalAlpha: 1,
      font: '10px sans-serif', textAlign: 'start', textBaseline: 'alphabetic', lineCap: 'butt',
      lineJoin: 'miter', miterLimit: 10, globalCompositeOperation: 'source-over', shadowBlur: 0,
      shadowColor: 'rgba(0, 0, 0, 0)', shadowOffsetX: 0, shadowOffsetY: 0, direction: 'inherit',
      imageSmoothingEnabled: true, lineDashOffset: 0, filter: 'none',
      transform: [1, 0, 0, 1, 0, 0], dash: []
    };
    this.__stack = [];
  }
  var ctx2d = CanvasRenderingContext2D.prototype;
  ['fillStyle', 'strokeStyle', 'shadowColor'].forEach(function (name) {
    Object.defineProperty(ctx2d, name, {
      get: function () { return this.__state[name]; },
      set: function (value) {
        if (typeof value === 'object' && value !== null) { if (name !== 'shadowColor') this.__state[name] = value; return; }
        var parsed = __celeris_parse_color(String(value));
        if (parsed !== null) this.__state[name] = parsed;
      }
    });
  });
  ['lineWidth', 'miterLimit'].forEach(function (name) {
    Object.defineProperty(ctx2d, name, {
      get: function () { return this.__state[name]; },
      set: function (value) { var n = Number(value); if (isFinite(n) && n > 0) this.__state[name] = n; }
    });
  });
  ['shadowBlur'].forEach(function (name) {
    Object.defineProperty(ctx2d, name, {
      get: function () { return this.__state[name]; },
      set: function (value) { var n = Number(value); if (isFinite(n) && n >= 0) this.__state[name] = n; }
    });
  });
  ['shadowOffsetX', 'shadowOffsetY', 'lineDashOffset'].forEach(function (name) {
    Object.defineProperty(ctx2d, name, {
      get: function () { return this.__state[name]; },
      set: function (value) { var n = Number(value); if (isFinite(n)) this.__state[name] = n; }
    });
  });
  Object.defineProperty(ctx2d, 'globalAlpha', {
    get: function () { return this.__state.globalAlpha; },
    set: function (value) { var n = Number(value); if (isFinite(n) && n >= 0 && n <= 1) this.__state.globalAlpha = n; }
  });
  ['font', 'textAlign', 'textBaseline', 'lineCap', 'lineJoin', 'globalCompositeOperation', 'direction', 'filter'].forEach(function (name) {
    Object.defineProperty(ctx2d, name, {
      get: function () { return this.__state[name]; },
      set: function (value) { this.__state[name] = String(value); }
    });
  });
  Object.defineProperty(ctx2d, 'imageSmoothingEnabled', {
    get: function () { return this.__state.imageSmoothingEnabled; },
    set: function (value) { this.__state.imageSmoothingEnabled = !!value; }
  });
  ctx2d.save = function () {
    var copy = {};
    for (var key in this.__state) copy[key] = this.__state[key];
    copy.transform = this.__state.transform.slice();
    copy.dash = this.__state.dash.slice();
    this.__stack.push(copy);
  };
  ctx2d.restore = function () { if (this.__stack.length) this.__state = this.__stack.pop(); };
  ctx2d.setTransform = function (a, b, c, d, e, f) {
    if (typeof a === 'object' && a) { this.__state.transform = [a.a, a.b, a.c, a.d, a.e, a.f].map(Number); return; }
    if (a === undefined) { this.__state.transform = [1, 0, 0, 1, 0, 0]; return; }
    this.__state.transform = [a, b, c, d, e, f].map(Number);
  };
  ctx2d.resetTransform = function () { this.__state.transform = [1, 0, 0, 1, 0, 0]; };
  ctx2d.transform = function (a, b, c, d, e, f) {
    var m = this.__state.transform;
    this.__state.transform = [m[0] * a + m[2] * b, m[1] * a + m[3] * b, m[0] * c + m[2] * d, m[1] * c + m[3] * d,
      m[0] * e + m[2] * f + m[4], m[1] * e + m[3] * f + m[5]];
  };
  ctx2d.translate = function (x, y) { this.transform(1, 0, 0, 1, x, y); };
  ctx2d.scale = function (x, y) { this.transform(x, 0, 0, y, 0, 0); };
  ctx2d.rotate = function (angle) { var c = Math.cos(angle), s = Math.sin(angle); this.transform(c, s, -s, c, 0, 0); };
  ctx2d.getTransform = function () {
    var m = this.__state.transform;
    return { a: m[0], b: m[1], c: m[2], d: m[3], e: m[4], f: m[5], is2D: true, isIdentity: m.join() === '1,0,0,1,0,0' };
  };
  ctx2d.setLineDash = function (segments) {
    var list = Array.prototype.slice.call(segments || []).map(Number);
    if (list.some(function (n) { return !isFinite(n) || n < 0; })) return;
    this.__state.dash = list.length % 2 ? list.concat(list) : list;
  };
  ctx2d.getLineDash = function () { return this.__state.dash.slice(); };
  ctx2d.measureText = function (text) {
    // Estimated advance: about half an em per character.
    var size = parseFloat((/(\d+(?:\.\d+)?)px/.exec(this.__state.font) || [0, 10])[1]);
    var width = String(text).length * size * 0.5;
    return { width: width, actualBoundingBoxLeft: 0, actualBoundingBoxRight: width,
      actualBoundingBoxAscent: size * 0.8, actualBoundingBoxDescent: size * 0.2,
      fontBoundingBoxAscent: size * 0.8, fontBoundingBoxDescent: size * 0.2 };
  };
  function ImageData(data, width, height) {
    if (typeof data === 'number') { height = width; width = data; data = null; }
    this.width = width >>> 0;
    this.height = height >>> 0;
    this.data = data || new Uint8ClampedArray(this.width * this.height * 4);
    this.colorSpace = 'srgb';
  }
  define(window, 'ImageData', ImageData);
  ctx2d.createImageData = function (w, h) {
    return typeof w === 'object' ? new ImageData(w.width, w.height) : new ImageData(Math.abs(w), Math.abs(h));
  };
  ctx2d.getImageData = function (x, y, w, h) { return new ImageData(Math.abs(w), Math.abs(h)); };
  function CanvasGradient() { this.__stops = []; }
  CanvasGradient.prototype.addColorStop = function (offset, color) {
    var at = Number(offset);
    if (!(at >= 0 && at <= 1)) throw new DOMException('offset out of range', 'IndexSizeError');
    var parsed = __celeris_parse_color(String(color));
    if (parsed === null) throw new SyntaxError('invalid color');
    this.__stops.push([at, parsed]);
  };
  define(window, 'CanvasGradient', CanvasGradient);
  ctx2d.createLinearGradient = ctx2d.createRadialGradient = ctx2d.createConicGradient = function () { return new CanvasGradient(); };
  ctx2d.createPattern = function (image, repetition) { return { image: image, repetition: repetition === undefined ? 'repeat' : String(repetition) }; };
  ctx2d.isPointInPath = ctx2d.isPointInStroke = function () { return false; };
  ['beginPath', 'closePath', 'moveTo', 'lineTo', 'bezierCurveTo', 'quadraticCurveTo', 'arc', 'arcTo', 'ellipse',
   'rect', 'roundRect', 'fill', 'stroke', 'clip', 'fillRect', 'strokeRect', 'clearRect', 'fillText', 'strokeText',
   'drawImage', 'putImageData', 'drawFocusIfNeeded'].forEach(function (name) {
    ctx2d[name] = function () {};
  });
  ctx2d.reset = function () { this.__stack = []; CanvasRenderingContext2D.call(this, this.canvas); };
  define(window, 'CanvasRenderingContext2D', CanvasRenderingContext2D);
  HTMLCanvasElement.prototype.getContext = function (kind) {
    if (String(kind) !== '2d') return null;
    if (!this.__context2d) this.__context2d = new CanvasRenderingContext2D(this);
    return this.__context2d;
  };
})();

// `element.dataset`: the element's data-* attributes as camelCased properties. Reads and
// writes go through the attributes, so `dataset.fooBar = 'x'` sets `data-foo-bar`.
(function () {
  var elementProto = window.Element.prototype;
  function toAttribute(key) {
    return 'data-' + String(key).replace(/[A-Z]/g, function (c) { return '-' + c.toLowerCase(); });
  }
  function toKey(attribute) {
    return attribute.slice(5).replace(/-([a-z])/g, function (_, c) { return c.toUpperCase(); });
  }
  function dataNames(element) {
    var names = [];
    var attrs = element.attributes || [];
    for (var i = 0; i < attrs.length; i++) {
      var name = attrs[i].name;
      if (name.indexOf('data-') === 0) names.push(toKey(name));
    }
    return names;
  }
  var hasProxy = typeof Proxy !== 'undefined';
  Object.defineProperty(elementProto, 'dataset', {
    configurable: true,
    get: function () {
      var element = this;
      if (!element.__celerisDataset) {
        var target = Object.create(window.DOMStringMap.prototype);
        if (hasProxy) {
          Object.defineProperty(element, '__celerisDataset', {
            value: new Proxy(target, {
              get: function (_, key) {
                if (typeof key === 'string' && element.hasAttribute(toAttribute(key))) return element.getAttribute(toAttribute(key));
                return target[key];
              },
              set: function (_, key, value) {
                element.setAttribute(toAttribute(key), String(value));
                return true;
              },
              has: function (_, key) {
                return typeof key === 'string' && element.hasAttribute(toAttribute(key));
              },
              deleteProperty: function (_, key) {
                element.removeAttribute(toAttribute(key));
                return true;
              },
              ownKeys: function () { return dataNames(element); },
              getOwnPropertyDescriptor: function (_, key) {
                if (typeof key !== 'string' || !element.hasAttribute(toAttribute(key))) return undefined;
                return { value: element.getAttribute(toAttribute(key)), writable: true, enumerable: true, configurable: true };
              },
            }),
            configurable: true,
          });
        } else {
          // Without Proxy, the attributes present now are readable and writable.
          dataNames(element).forEach(function (key) {
            Object.defineProperty(target, key, {
              enumerable: true, configurable: true,
              get: function () { return element.getAttribute(toAttribute(key)); },
              set: function (value) { element.setAttribute(toAttribute(key), String(value)); },
            });
          });
          Object.defineProperty(element, '__celerisDataset', { value: target, configurable: true });
        }
      }
      return element.__celerisDataset;
    },
  });
})();
