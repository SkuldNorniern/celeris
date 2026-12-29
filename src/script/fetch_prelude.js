// Requests and the data they carry: Headers, Blob, File, FileReader, FormData,
// Request, Response, fetch, XMLHttpRequest and object URLs for blobs. The host
// sends the request (worker_host.rs `Fetches`); this file builds it, checks
// the CORS response headers, and reports the outcome in page terms.
(function () {
  function bytesToHex(bytes) {
    return __celeris_hex_encode(bytes);
  }

  function bytesOf(value) {
    if (value instanceof ArrayBuffer) return new Uint8Array(value);
    if (ArrayBuffer.isView(value)) return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    return null;
  }

  function concatBytes(parts) {
    var total = 0;
    parts.forEach(function (p) { total += p.length; });
    var out = new Uint8Array(total);
    var at = 0;
    parts.forEach(function (p) { out.set(p, at); at += p.length; });
    return out;
  }

  function utf8(text) {
    return new TextEncoder().encode(String(text));
  }

  // ---- Headers --------------------------------------------------------------

  // Names are kept lowercase; repeated names combine with ', ' (Set-Cookie stays apart).
  function Headers(init) {
    this.__list = [];
    if (init === undefined || init === null) return;
    if (init instanceof Headers) {
      init.__list.forEach(function (pair) { this.__list.push([pair[0], pair[1]]); }, this);
    } else if (Array.isArray(init)) {
      init.forEach(function (pair) { this.append(pair[0], pair[1]); }, this);
    } else {
      Object.keys(init).forEach(function (k) { this.append(k, init[k]); }, this);
    }
  }
  Headers.prototype.append = function (name, value) {
    var key = String(name).toLowerCase();
    var text = String(value).trim();
    this.__list.push([key, text]);
  };
  Headers.prototype.set = function (name, value) {
    this['delete'](name);
    this.append(name, value);
  };
  Headers.prototype['delete'] = function (name) {
    var key = String(name).toLowerCase();
    this.__list = this.__list.filter(function (pair) { return pair[0] !== key; });
  };
  Headers.prototype.get = function (name) {
    var key = String(name).toLowerCase();
    var values = this.__list.filter(function (pair) { return pair[0] === key; }).map(function (pair) { return pair[1]; });
    return values.length ? values.join(', ') : null;
  };
  Headers.prototype.getSetCookie = function () {
    return this.__list.filter(function (pair) { return pair[0] === 'set-cookie'; }).map(function (pair) { return pair[1]; });
  };
  Headers.prototype.has = function (name) {
    var key = String(name).toLowerCase();
    return this.__list.some(function (pair) { return pair[0] === key; });
  };
  // The combined view, sorted by name, as the Fetch spec iterates it.
  Headers.prototype.__combined = function () {
    var names = [];
    this.__list.forEach(function (pair) { if (names.indexOf(pair[0]) < 0) names.push(pair[0]); });
    names.sort();
    var self = this;
    return names.map(function (name) { return [name, self.get(name)]; });
  };
  Headers.prototype.forEach = function (callback, thisArg) {
    this.__combined().forEach(function (pair) { callback.call(thisArg, pair[1], pair[0], this); }, this);
  };
  Headers.prototype.entries = function () { return this.__combined()[Symbol.iterator](); };
  Headers.prototype.keys = function () { return this.__combined().map(function (p) { return p[0]; })[Symbol.iterator](); };
  Headers.prototype.values = function () { return this.__combined().map(function (p) { return p[1]; })[Symbol.iterator](); };
  Headers.prototype[Symbol.iterator] = Headers.prototype.entries;
  window.Headers = Headers;

  // ---- Blob, File, FileReader -------------------------------------------------

  function Blob(parts, options) {
    var pieces = [];
    (parts || []).forEach(function (part) {
      if (part instanceof Blob) pieces.push(part.__bytes);
      else if (bytesOf(part)) pieces.push(bytesOf(part));
      else pieces.push(utf8(part));
    });
    this.__bytes = concatBytes(pieces);
    var type = options && options.type !== undefined ? String(options.type) : '';
    this.__type = /[^\x20-\x7e]/.test(type) ? '' : type.toLowerCase();
  }
  Object.defineProperty(Blob.prototype, 'size', { get: function () { return this.__bytes.length; } });
  Object.defineProperty(Blob.prototype, 'type', { get: function () { return this.__type; } });
  Blob.prototype.slice = function (start, end, type) {
    var size = this.__bytes.length;
    var from = start === undefined ? 0 : Math.max(0, start < 0 ? size + start : Math.min(start, size));
    var to = end === undefined ? size : Math.max(from, end < 0 ? size + end : Math.min(end, size));
    var out = new Blob([], { type: type === undefined ? '' : type });
    out.__bytes = this.__bytes.slice(from, to);
    return out;
  };
  Blob.prototype.text = function () { return Promise.resolve(new TextDecoder().decode(this.__bytes)); };
  Blob.prototype.arrayBuffer = function () {
    var b = this.__bytes;
    return Promise.resolve(b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength));
  };
  Blob.prototype.bytes = function () { return Promise.resolve(new Uint8Array(this.__bytes)); };
  Blob.prototype.stream = function () {
    var bytes = this.__bytes;
    return new ReadableStream({ start: function (c) { if (bytes.length) c.enqueue(bytes); c.close(); } });
  };
  window.Blob = Blob;

  function File(parts, name, options) {
    Blob.call(this, parts, options);
    this.__name = String(name);
    this.__modified = options && options.lastModified !== undefined ? Number(options.lastModified) : Date.now();
  }
  File.prototype = Object.create(Blob.prototype);
  File.prototype.constructor = File;
  Object.defineProperty(File.prototype, 'name', { get: function () { return this.__name; } });
  Object.defineProperty(File.prototype, 'lastModified', { get: function () { return this.__modified; } });
  window.File = File;

  function FileReader() {
    this.readyState = 0;
    this.result = null;
    this.error = null;
    this.onloadstart = null;
    this.onprogress = null;
    this.onload = null;
    this.onerror = null;
    this.onloadend = null;
    this.onabort = null;
    this.__listeners = {};
    this.__aborted = false;
  }
  FileReader.EMPTY = 0;
  FileReader.LOADING = 1;
  FileReader.DONE = 2;
  FileReader.prototype.addEventListener = function (type, listener) {
    (this.__listeners[type] = this.__listeners[type] || []).push(listener);
  };
  FileReader.prototype.removeEventListener = function (type, listener) {
    this.__listeners[type] = (this.__listeners[type] || []).filter(function (l) { return l !== listener; });
  };
  FileReader.prototype.__fire = function (type) {
    var event = { type: type, target: this, currentTarget: this };
    var handler = this['on' + type];
    if (typeof handler === 'function') handler.call(this, event);
    (this.__listeners[type] || []).slice().forEach(function (l) { if (typeof l === 'function') l.call(this, event); }, this);
  };
  FileReader.prototype.__read = function (blob, encode) {
    if (this.readyState === 1) throw new DOMException('The FileReader is reading a Blob.', 'InvalidStateError');
    var self = this;
    this.readyState = 1;
    this.__aborted = false;
    this.__fire('loadstart');
    setTimeout(function () {
      if (self.__aborted) return;
      try {
        self.result = encode(blob.__bytes);
        self.readyState = 2;
        self.__fire('load');
      } catch (error) {
        self.error = error;
        self.readyState = 2;
        self.__fire('error');
      }
      self.__fire('loadend');
    }, 0);
  };
  FileReader.prototype.readAsText = function (blob) {
    this.__read(blob, function (bytes) { return new TextDecoder().decode(bytes); });
  };
  FileReader.prototype.readAsArrayBuffer = function (blob) {
    this.__read(blob, function (bytes) { return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength); });
  };
  FileReader.prototype.readAsBinaryString = function (blob) {
    this.__read(blob, function (bytes) { return __celeris_latin1_encode(bytes); });
  };
  FileReader.prototype.readAsDataURL = function (blob) {
    this.__read(blob, function (bytes) {
      var type = blob.type || 'application/octet-stream';
      return 'data:' + type + ';base64,' + __celeris_base64_encode(bytes);
    });
  };
  FileReader.prototype.abort = function () {
    if (this.readyState !== 1) return;
    this.__aborted = true;
    this.readyState = 2;
    this.result = null;
    this.__fire('abort');
    this.__fire('loadend');
  };
  window.FileReader = FileReader;

  // ---- FormData -----------------------------------------------------------------

  function FormData(form, submitter) {
    if (!(this instanceof FormData)) throw new TypeError("Failed to construct 'FormData': Please use the 'new' operator");
    this.__entries = [];
    if (form === undefined) return;
    if (!form || form.tagName !== 'FORM') throw new TypeError("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'.");
    var data = this;
    var listed = Array.prototype.slice.call(form.elements), customs = !window.__celeris_custom_parts ? [] : Array.prototype.filter.call(form.querySelectorAll('*'), function (node) { return node.__celerisFormParts !== undefined; });
    // Custom elements that take part in forms have their place among the controls.
    if (customs.length) listed = listed.concat(customs).sort(function (a, b) { return a.compareDocumentPosition(b) & 4 ? -1 : 1; });
    listed.forEach(function (control) {
      if (control.__celerisFormParts !== undefined) {
        var own = control.__celerisFormParts, called = control.getAttribute('name');
        if (own instanceof FormData) own.forEach(function (value, name) { data.append(name, value); });
        else if (own !== null && called && !control.hasAttribute('disabled')) data.append(called, own);
        return;
      }
      if (control.disabled || control.closest('datalist')) return;
      var group = control.closest('fieldset[disabled]');
      if (group && !(group.firstElementChild && group.firstElementChild.tagName === 'LEGEND' && group.firstElementChild.contains(control))) return;
      var name = control.getAttribute('name');
      if (!name) return;
      if (control.tagName === 'SELECT') {
        Array.prototype.forEach.call(control.options, function (option) { if (option.selected && !option.disabled) data.append(name, option.value); });
        return;
      }
      if (control.tagName === 'TEXTAREA') return data.append(name, control.value);
      if (control.tagName === 'BUTTON') return control === submitter ? data.append(name, control.value) : undefined;
      if (control.tagName !== 'INPUT') return;
      switch (control.type) {
        case 'checkbox': case 'radio':
          if (control.checked) data.append(name, control.value);
          break;
        case 'submit':
          if (control === submitter) data.append(name, control.value);
          break;
        case 'button': case 'reset': case 'image': break;
        case 'file':
          var files = control.files || [];
          if (!files.length) data.append(name, new File([], '', { type: 'application/octet-stream' }));
          for (var i = 0; i < files.length; i++) data.append(name, files[i]);
          break;
        default: data.append(name, control.value);
      }
    });
    form.dispatchEvent(new FormDataEvent('formdata', { bubbles: true, formData: this }));
  }
  function FormDataEvent(type, init) {
    var event = Reflect.construct(Event, [type, init], FormDataEvent);
    event.formData = init && init.formData;
    return event;
  }
  FormDataEvent.prototype = Object.create(Event.prototype, { constructor: { value: FormDataEvent, writable: true, configurable: true } });
  window.FormDataEvent = FormDataEvent;
  function asEntryValue(value, filename) {
    if (value instanceof Blob) {
      if (value instanceof File && filename === undefined) return value;
      return new File([value], filename === undefined ? 'blob' : String(filename), { type: value.type });
    }
    return String(value);
  }
  FormData.prototype.append = function (name, value, filename) {
    this.__entries.push([String(name), asEntryValue(value, filename)]);
  };
  FormData.prototype.set = function (name, value, filename) {
    var key = String(name);
    var entry = [key, asEntryValue(value, filename)];
    var at = -1;
    this.__entries.forEach(function (e, i) { if (e[0] === key && at < 0) at = i; });
    if (at < 0) {
      this.__entries.push(entry);
      return;
    }
    this.__entries[at] = entry;
    this.__entries = this.__entries.filter(function (e, i) { return i <= at || e[0] !== key; });
  };
  FormData.prototype['delete'] = function (name) {
    var key = String(name);
    this.__entries = this.__entries.filter(function (e) { return e[0] !== key; });
  };
  FormData.prototype.get = function (name) {
    var key = String(name);
    for (var i = 0; i < this.__entries.length; i++) if (this.__entries[i][0] === key) return this.__entries[i][1];
    return null;
  };
  FormData.prototype.getAll = function (name) {
    var key = String(name);
    return this.__entries.filter(function (e) { return e[0] === key; }).map(function (e) { return e[1]; });
  };
  FormData.prototype.has = function (name) { return this.get(name) !== null; };
  FormData.prototype.entries = function () { return this.__entries.map(function (e) { return [e[0], e[1]]; })[Symbol.iterator](); };
  FormData.prototype.keys = function () { return this.__entries.map(function (e) { return e[0]; })[Symbol.iterator](); };
  FormData.prototype.values = function () { return this.__entries.map(function (e) { return e[1]; })[Symbol.iterator](); };
  FormData.prototype.forEach = function (callback, thisArg) {
    this.__entries.forEach(function (e) { callback.call(thisArg, e[1], e[0], this); }, this);
  };
  FormData.prototype[Symbol.iterator] = FormData.prototype.entries;
  window.FormData = FormData;

  // multipart/form-data, as a form submission encodes it.
  function multipartBody(form) {
    var boundary = '----celerisFormBoundary' + bytesToHex(__celeris_random_fill(new Uint8Array(12)));
    var parts = [];
    form.__entries.forEach(function (entry) {
      var name = String(entry[0]).replace(/"/g, '%22');
      var value = entry[1];
      var head = '--' + boundary + '\r\nContent-Disposition: form-data; name="' + name + '"';
      if (value instanceof Blob) {
        var fileName = String(value.name === undefined ? 'blob' : value.name).replace(/"/g, '%22');
        head += '; filename="' + fileName + '"\r\nContent-Type: ' + (value.type || 'application/octet-stream') + '\r\n\r\n';
        parts.push(utf8(head), value.__bytes, utf8('\r\n'));
      } else {
        head += '\r\n\r\n';
        parts.push(utf8(head), utf8(value), utf8('\r\n'));
      }
    });
    parts.push(utf8('--' + boundary + '--\r\n'));
    return { bytes: concatBytes(parts), type: 'multipart/form-data; boundary=' + boundary };
  }

  // The body of a request as bytes and the content type it implies. Resolves to
  // null for no body.
  function encodeBody(body) {
    if (body === undefined || body === null) return Promise.resolve(null);
    if (typeof body === 'string') return Promise.resolve({ bytes: utf8(body), type: 'text/plain;charset=UTF-8' });
    if (body instanceof URLSearchParams) {
      return Promise.resolve({ bytes: utf8(body.toString()), type: 'application/x-www-form-urlencoded;charset=UTF-8' });
    }
    if (body instanceof FormData) return Promise.resolve(multipartBody(body));
    if (body instanceof Blob) return Promise.resolve({ bytes: body.__bytes, type: body.type || null });
    if (bytesOf(body)) return Promise.resolve({ bytes: bytesOf(body).slice(), type: null });
    if (typeof body === 'object' && typeof body.getReader === 'function') {
      var reader = body.getReader();
      var parts = [];
      var pump = function () {
        return reader.read().then(function (result) {
          if (result.done) return { bytes: concatBytes(parts), type: null };
          var chunk = result.value;
          parts.push(typeof chunk === 'string' ? utf8(chunk) : bytesOf(chunk) || utf8(String(chunk)));
          return pump();
        });
      };
      return pump();
    }
    return Promise.resolve({ bytes: utf8(String(body)), type: 'text/plain;charset=UTF-8' });
  }

  // ---- object URLs -------------------------------------------------------------

  var objectUrls = {};
  URL.createObjectURL = function (object) {
    if (!(object instanceof Blob)) throw new TypeError("Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.");
    var url = 'blob:' + location.origin + '/' + bytesToHex(__celeris_random_fill(new Uint8Array(16)));
    objectUrls[url] = object;
    return url;
  };
  URL.revokeObjectURL = function (url) {
    delete objectUrls[String(url)];
  };

  // ---- Request and Response -----------------------------------------------------

  var FORBIDDEN_METHODS = ['CONNECT', 'TRACE', 'TRACK'];

  function normalizeMethod(method) {
    var upper = String(method).toUpperCase();
    if (['DELETE', 'GET', 'HEAD', 'OPTIONS', 'POST', 'PUT', 'PATCH'].indexOf(upper) >= 0) return upper;
    return String(method);
  }

  function Request(input, init) {
    init = init || {};
    var source = typeof input === 'object' && input !== null && input.url !== undefined ? input : null;
    this.url = source ? source.url : new URL(String(input), document.baseURI).href;
    var method = init.method !== undefined ? init.method : source ? source.method : 'GET';
    method = normalizeMethod(method);
    if (FORBIDDEN_METHODS.indexOf(method.toUpperCase()) >= 0) throw new TypeError("'" + method + "' HTTP method is unsupported.");
    this.method = method;
    this.headers = new Headers(init.headers !== undefined ? init.headers : source ? source.headers : undefined);
    // Another request's body moves here unless this one names its own.
    var moves = source !== null && init.body === undefined && source.__body !== undefined && source.__body !== null;
    if (moves && source.bodyUsed) throw new TypeError('Cannot construct a Request with a Request object that has already been used.');
    this.__body = init.body !== undefined ? init.body : moves ? source.__body : null;
    if ((method === 'GET' || method === 'HEAD') && this.__body !== null) {
      throw new TypeError('Request with GET/HEAD method cannot have body.');
    }
    this.mode = init.mode || (source && source.mode) || 'cors';
    this.credentials = init.credentials || (source && source.credentials) || 'same-origin';
    this.redirect = init.redirect || (source && source.redirect) || 'follow';
    this.signal = init.signal || (source && source.signal) || new AbortController().signal;
    this.cache = init.cache || (source && source.cache) || 'default';
    this.integrity = init.integrity !== undefined ? String(init.integrity) : (source && source.integrity) || '';
    this.keepalive = init.keepalive !== undefined ? !!init.keepalive : !!(source && source.keepalive);
    this.referrer = init.referrer !== undefined ? String(init.referrer) : (source && source.referrer) || 'about:client';
    this.referrerPolicy = init.referrerPolicy || (source && source.referrerPolicy) || '';
    this.destination = '';
    this.bodyUsed = false;
    var type = bodyType(this.__body);
    if (type && !this.headers.has('content-type')) this.headers.set('Content-Type', type);
    if (moves) source.bodyUsed = true;
  }
  Request.prototype.clone = function () {
    if (this.bodyUsed) throw new TypeError("Failed to execute 'clone' on 'Request': Request body is already used");
    var mine = splitBody(this);
    var copy = new Request(this.url, {
      method: this.method, headers: this.headers, body: mine, mode: this.mode, credentials: this.credentials,
      redirect: this.redirect, signal: this.signal, cache: this.cache, integrity: this.integrity,
      keepalive: this.keepalive, referrer: this.referrer, referrerPolicy: this.referrerPolicy
    });
    return copy;
  };
  window.Request = Request;

  function isStream(body) {
    return typeof body === 'object' && body !== null && typeof body.getReader === 'function';
  }

  // The content type a body gives its request when none was set.
  function bodyType(body) {
    if (body === null || body === undefined || bytesOf(body) || isStream(body) || body instanceof FormData) return null;
    if (body instanceof URLSearchParams) return 'application/x-www-form-urlencoded;charset=UTF-8';
    if (body instanceof Blob) return body.type || null;
    return 'text/plain;charset=UTF-8';
  }

  // A second body with what `owner`'s holds; a stream is split in two.
  function splitBody(owner) {
    if (!isStream(owner.__body)) return owner.__body;
    var both = owner.__body.tee();
    owner.__body = both[0];
    return both[1];
  }

  // The bytes of a Request or Response, which can be read once.
  function consume(owner) {
    if (owner.bodyUsed || isStream(owner.__body) && owner.__body.locked) {
      return Promise.reject(new TypeError('Body is unusable: Body has already been read'));
    }
    if (owner.__body === null) return Promise.resolve(new Uint8Array(0));
    owner.bodyUsed = true;
    if (owner.__body instanceof Uint8Array) return Promise.resolve(owner.__body);
    return encodeBody(owner.__body).then(function (encoded) {
      if (encoded.type && !owner.headers.has('content-type')) owner.headers.set('Content-Type', encoded.type);
      return encoded.bytes;
    });
  }

  function Response(body, init) {
    init = init || {};
    this.__body = body === undefined ? null : body;
    this.status = init.status === undefined ? 200 : Number(init.status);
    this.statusText = init.statusText === undefined ? '' : String(init.statusText);
    this.ok = this.status >= 200 && this.status < 300;
    this.headers = new Headers(init.headers);
    this.url = init.url === undefined ? '' : String(init.url);
    this.type = init.type === undefined ? 'default' : init.type;
    this.redirected = !!init.redirected;
    this.bodyUsed = false;
    var type = bodyType(this.__body);
    if (type && !this.headers.has('content-type')) this.headers.set('Content-Type', type);
  }
  [Request, Response].forEach(function (Owner) {
    Object.defineProperty(Owner.prototype, 'body', {
      configurable: true,
      enumerable: true,
      get: function () {
        if (this.__body === null || isStream(this.__body)) return this.__body;
        var held = this.__body;
        this.__body = new ReadableStream({
          start: function (controller) {
            return encodeBody(held).then(function (encoded) {
              if (encoded.bytes.length) controller.enqueue(encoded.bytes);
              controller.close();
            });
          }
        });
        return this.__body;
      }
    });
    Owner.prototype.arrayBuffer = function () {
      return consume(this).then(function (b) { return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength); });
    };
    Owner.prototype.bytes = function () { return consume(this).then(function (b) { return new Uint8Array(b); }); };
    Owner.prototype.blob = function () {
      var owner = this;
      return consume(this).then(function (b) { return new Blob([b], { type: owner.headers.get('content-type') || '' }); });
    };
    Owner.prototype.text = function () {
      return consume(this).then(function (b) { return new TextDecoder().decode(b); });
    };
    Owner.prototype.json = function () {
      return this.text().then(function (t) { return JSON.parse(t); });
    };
  });
  Response.prototype.clone = function () {
    if (this.bodyUsed) throw new TypeError("Failed to execute 'clone' on 'Response': Response body is already used");
    return new Response(splitBody(this), { status: this.status, statusText: this.statusText, headers: this.headers, url: this.url, type: this.type, redirected: this.redirected });
  };
  Response.json = function (data, init) {
    var response = new Response(JSON.stringify(data), init);
    response.headers.set('content-type', 'application/json');
    return response;
  };
  window.Response = Response;

  // ---- fetch core -------------------------------------------------------------

  // Requests in flight by host id; the pump reports their outcomes.
  var waiting = {};

  function bytesToResponseData(outcome) {
    return __celeris_fetch_take_body(outcome.id);
  }

  function networkError(message) {
    return new TypeError(message || 'Failed to fetch');
  }

  // Sends `request` (a Request). Resolves to a Response; `cancel` ends it with
  // an AbortError, and nothing from the host is then used.
  // `raw` gives the engine's own loads what a page may not read.
  function startRequest(request, raw) {
    var state = { id: 0, cancelled: false, cancel: null, reject: null };
    var promise = new Promise(function (resolve, reject) {
      state.reject = reject;
      var origin = location.origin;
      var target = new URL(request.url);
      var cross = target.protocol !== 'data:' && target.origin !== origin;
      if (cross && request.mode === 'same-origin') {
        reject(networkError());
        return;
      }
      encodeBody(request.__body).then(function (encoded) {
        if (state.cancelled) return;
        var headers = new Headers(request.headers);
        if (encoded && encoded.type && !headers.has('content-type')) headers.set('Content-Type', encoded.type);
        if (!headers.has('accept')) headers.set('Accept', '*/*');
        if (cross || request.method !== 'GET') headers.set('Origin', origin);
        var id = __celeris_fetch_start(request.url, request.method, request.redirect !== 'manual', request.credentials === 'include' || !cross && request.credentials !== 'omit');
        state.id = id;
        headers.forEach(function (value, name) { __celeris_fetch_header(id, name, value); });
        if (encoded) __celeris_fetch_body(id, encoded.bytes);
        waiting[id] = {
          url: request.url,
          cross: cross,
          origin: origin,
          mode: request.mode,
          raw: raw === true,
          redirect: request.redirect,
          credentials: request.credentials,
          resolve: resolve,
          reject: reject
        };
        __celeris_fetch_send(id);
      }, reject);
    });
    state.cancel = function () {
      if (state.cancelled) return;
      state.cancelled = true;
      if (state.id && waiting[state.id]) {
        var pending = waiting[state.id];
        delete waiting[state.id];
        pending.reject(new DOMException('The operation was aborted.', 'AbortError'));
      } else if (!state.id) {
        // Not sent yet: the body is still being read; the request never goes.
        state.reject(new DOMException('The operation was aborted.', 'AbortError'));
      }
    };
    return { promise: promise, cancel: state.cancel };
  }

  // The page-facing outcome: CORS checks and the Response it makes.
  function settle(entry, outcome) {
    if (outcome.error !== undefined) {
      entry.reject(networkError());
      return;
    }
    var headers = new Headers(outcome.headers);
    var cross = entry.cross;
    if (cross && entry.mode === 'cors') {
      var allowed = headers.get('access-control-allow-origin');
      var ok = allowed === '*' || allowed === entry.origin;
      if (entry.credentials === 'include' && (allowed === '*' || headers.get('access-control-allow-credentials') !== 'true')) ok = false;
      if (!ok) {
        entry.reject(networkError());
        return;
      }
    }
    var redirected = !!outcome.redirected;
    if (redirected && entry.redirect === 'error') {
      entry.reject(networkError());
      return;
    }
    if (cross && entry.mode === 'no-cors' && !entry.raw) {
      // The page learns that it arrived, and nothing else.
      bytesToResponseData(outcome);
      var opaque = new Response(null, { status: 0, type: 'opaque' });
      Object.defineProperty(opaque, 'body', { value: null });
      entry.resolve(opaque);
      return;
    }
    var response = new Response(bytesToResponseData(outcome), {
      status: outcome.status,
      statusText: outcome.statusText,
      headers: headers,
      url: outcome.url,
      redirected: redirected,
      type: cross ? 'cors' : 'basic'
    });
    entry.resolve(response);
  }

  window.__celeris_fetch_dispatch = function () {
    var results = JSON.parse(__celeris_fetch_poll());
    for (var i = 0; i < results.length; i++) {
      var entry = waiting[results[i].id];
      delete waiting[results[i].id];
      if (!entry) continue;
      window.__celeris_last_task = 'fetch ' + entry.url;
      try {
        settle(entry, results[i]);
      } catch (error) {
        entry.reject(error);
      }
    }
  };

  // How the engine loads a file an element names: any origin's, unless its `crossorigin` asks for
  // the origin's leave.
  if (window.__celeris_take_loader) {
    var loader = function (url, crossorigin) {
      var given = typeof crossorigin === 'string';
      var credentials = given && crossorigin.toLowerCase() !== 'use-credentials' ? 'same-origin' : 'include';
      return new Promise(function (done) {
        done(startRequest(new Request(url, { mode: given ? 'cors' : 'no-cors', credentials: credentials }), true).promise);
      });
    };
    window.__celeris_take_loader(loader);
    delete window.__celeris_take_loader;
    window.__celeris_loader = loader;
  }

  window.fetch = function fetch(input, init) {
    var request;
    try {
      request = new Request(input, init);
    } catch (error) {
      return Promise.reject(error);
    }
    if (request.signal && request.signal.aborted) {
      return Promise.reject(new DOMException('The operation was aborted.', 'AbortError'));
    }
    var handle = startRequest(request);
    if (request.signal && typeof request.signal.addEventListener === 'function') {
      request.signal.addEventListener('abort', function () { handle.cancel(); });
    }
    return handle.promise;
  };

  // ---- XMLHttpRequest ---------------------------------------------------------

  function XMLHttpRequest() {
    this.readyState = 0;
    this.status = 0;
    this.statusText = '';
    this.responseText = '';
    this.response = null;
    this.responseType = '';
    this.responseURL = '';
    this.timeout = 0;
    this.withCredentials = false;
    this.upload = { onloadstart: null, onprogress: null, onload: null, onloadend: null, onerror: null, onabort: null };
    this.onreadystatechange = null;
    this.onloadstart = null;
    this.onprogress = null;
    this.onload = null;
    this.onerror = null;
    this.onloadend = null;
    this.onabort = null;
    this.ontimeout = null;
    this.__listeners = {};
    this.__headers = new Headers();
    this.__method = 'GET';
    this.__url = '';
    this.__sent = false;
    this.__handle = null;
    this.__timer = null;
    this.__responseHeaders = null;
  }
  XMLHttpRequest.UNSENT = 0;
  XMLHttpRequest.OPENED = 1;
  XMLHttpRequest.HEADERS_RECEIVED = 2;
  XMLHttpRequest.LOADING = 3;
  XMLHttpRequest.DONE = 4;
  XMLHttpRequest.prototype.UNSENT = 0;
  XMLHttpRequest.prototype.OPENED = 1;
  XMLHttpRequest.prototype.HEADERS_RECEIVED = 2;
  XMLHttpRequest.prototype.LOADING = 3;
  XMLHttpRequest.prototype.DONE = 4;

  XMLHttpRequest.prototype.__fire = function (target, type) {
    var event = { type: type, target: this, currentTarget: this, loaded: 0, total: 0, lengthComputable: false };
    if (target && typeof target['on' + type] === 'function') target['on' + type].call(this, event);
    (this.__listeners[type] || []).slice().forEach(function (l) { if (typeof l === 'function') l.call(this, event); }, this);
  };
  XMLHttpRequest.prototype.addEventListener = function (type, listener) {
    (this.__listeners[type] = this.__listeners[type] || []).push(listener);
  };
  XMLHttpRequest.prototype.removeEventListener = function (type, listener) {
    this.__listeners[type] = (this.__listeners[type] || []).filter(function (l) { return l !== listener; });
  };
  XMLHttpRequest.prototype.__setState = function (state) {
    this.readyState = state;
    this.__fire(this, 'readystatechange');
  };
  XMLHttpRequest.prototype.open = function (method, url, async) {
    var upper = String(method).toUpperCase();
    if (FORBIDDEN_METHODS.indexOf(upper) >= 0) throw new DOMException("'" + method + "' HTTP method is unsupported.", 'SecurityError');
    this.__method = normalizeMethod(upper);
    this.__url = new URL(String(url), document.baseURI).href;
    this.__async = async === undefined ? true : !!async;
    this.__headers = new Headers();
    this.__sent = false;
    this.__responseHeaders = null;
    this.status = 0;
    this.statusText = '';
    this.responseText = '';
    this.response = null;
    this.__setState(1);
  };
  XMLHttpRequest.prototype.setRequestHeader = function (name, value) {
    if (this.readyState !== 1 || this.__sent) throw new DOMException('The object is in an invalid state.', 'InvalidStateError');
    this.__headers.append(name, value);
  };
  XMLHttpRequest.prototype.getResponseHeader = function (name) {
    if (!this.__responseHeaders) return null;
    return this.__responseHeaders.get(name);
  };
  XMLHttpRequest.prototype.getAllResponseHeaders = function () {
    if (!this.__responseHeaders) return '';
    return this.__responseHeaders.__combined().map(function (p) { return p[0] + ': ' + p[1] + '\r\n'; }).join('');
  };
  XMLHttpRequest.prototype.overrideMimeType = function () {};
  XMLHttpRequest.prototype.send = function (body) {
    if (this.readyState !== 1 || this.__sent) throw new DOMException('The object is in an invalid state.', 'InvalidStateError');
    this.__sent = true;
    var self = this;
    var request = new Request(this.__url, {
      method: this.__method,
      headers: this.__headers,
      body: this.__method === 'GET' || this.__method === 'HEAD' ? null : (body === undefined ? null : body),
      credentials: this.withCredentials ? 'include' : 'same-origin',
      mode: 'cors'
    });
    this.__fire(this.upload, 'loadstart');
    this.__fire(this, 'loadstart');
    this.__handle = startRequest(request);
    if (this.timeout > 0) {
      this.__timer = setTimeout(function () {
        if (self.__handle) self.__handle.cancel();
        self.__finish('timeout');
      }, this.timeout);
    }
    this.__handle.promise.then(function (response) {
      if (self.__handle === null) return;
      self.__fill(response);
    }, function (error) {
      if (self.__handle === null) return;
      if (error && error.name === 'AbortError') return;
      self.__finish('error');
    });
  };
  XMLHttpRequest.prototype.__fill = function (response) {
    var self = this;
    this.__responseHeaders = response.headers;
    this.status = response.status;
    this.statusText = response.statusText;
    this.responseURL = response.url;
    this.__setState(2);
    this.__setState(3);
    response.arrayBuffer().then(function (buffer) {
      var type = self.responseType;
      var bytes = new Uint8Array(buffer);
      if (type === 'arraybuffer') {
        self.response = buffer;
      } else if (type === 'blob') {
        self.response = new Blob([bytes], { type: response.headers.get('content-type') || '' });
      } else if (type === 'json') {
        try { self.response = JSON.parse(new TextDecoder().decode(bytes)); } catch (e) { self.response = null; }
      } else {
        self.responseText = new TextDecoder().decode(bytes);
        self.response = self.responseText;
      }
      self.__finish('load');
    });
  };
  XMLHttpRequest.prototype.__finish = function (outcome) {
    if (this.__timer !== null) clearTimeout(this.__timer);
    this.__timer = null;
    this.__handle = null;
    if (outcome === 'error' || outcome === 'timeout') {
      this.status = 0;
      this.statusText = '';
      this.responseText = '';
      this.response = null;
      this.__setState(4);
      if (outcome === 'timeout') this.__fire(this, 'timeout');
      else this.__fire(this, 'error');
      this.__fire(this, 'loadend');
      return;
    }
    this.__setState(4);
    this.__fire(this, 'load');
    this.__fire(this, 'loadend');
  };
  XMLHttpRequest.prototype.abort = function () {
    if (this.__handle) {
      this.__handle.cancel();
      this.__handle = null;
      if (this.__timer !== null) clearTimeout(this.__timer);
      this.__timer = null;
      this.readyState = 4;
      this.__fire(this, 'abort');
      this.__fire(this, 'loadend');
    }
    if (this.readyState === 1 || this.readyState === 2 || this.readyState === 3) {
      this.readyState = 0;
    }
  };
  window.XMLHttpRequest = XMLHttpRequest;

})();

// The Cache API, kept in memory for the page's life: `caches.open(name)` gives a
// Cache whose entries are keyed by request URL. Pages use it for offline assets
// and scripts check for it; nothing is written to disk.
(function () {
  function keyOf(request) {
    if (typeof request === 'string') return new URL(request, document.baseURI).href;
    return request && request.url ? new URL(request.url, document.baseURI).href : String(request);
  }

  function Cache() {
    this.entries = new Map();
  }
  Cache.prototype.match = function (request) {
    var found = this.entries.get(keyOf(request));
    return Promise.resolve(found ? found.clone() : undefined);
  };
  Cache.prototype.matchAll = function (request) {
    var key = request === undefined ? null : keyOf(request);
    var out = [];
    this.entries.forEach(function (value, url) {
      if (key === null || key === url) out.push(value.clone());
    });
    return Promise.resolve(out);
  };
  Cache.prototype.put = function (request, response) {
    this.entries.set(keyOf(request), response.clone());
    return Promise.resolve();
  };
  Cache.prototype.add = function (request) {
    return fetch(request).then(function (response) {
      if (!response.ok) throw new TypeError('Request failed');
      return self.put(request, response);
    });
  };
  Cache.prototype.addAll = function (requests) {
    return Promise.all(requests.map(this.add.bind(this))).then(function () {});
  };
  Cache.prototype.delete = function (request) {
    return Promise.resolve(this.entries.delete(keyOf(request)));
  };
  Cache.prototype.keys = function () {
    return Promise.resolve(Array.from(this.entries.keys()).map(function (url) { return new Request(url); }));
  };

  function CacheStorage() {
    this.caches = new Map();
  }
  CacheStorage.prototype.open = function (name) {
    if (!this.caches.has(name)) this.caches.set(name, new Cache());
    return Promise.resolve(this.caches.get(name));
  };
  CacheStorage.prototype.has = function (name) {
    return Promise.resolve(this.caches.has(name));
  };
  CacheStorage.prototype.delete = function (name) {
    return Promise.resolve(this.caches.delete(name));
  };
  CacheStorage.prototype.keys = function () {
    return Promise.resolve(Array.from(this.caches.keys()));
  };
  CacheStorage.prototype.match = function (request) {
    var names = Array.from(this.caches.values());
    var self = this;
    return names.reduce(function (chain, cache) {
      return chain.then(function (found) { return found || cache.match(request); });
    }, Promise.resolve(undefined));
  };

  window.Cache = Cache;
  window.CacheStorage = CacheStorage;
  window.caches = new CacheStorage();
})();
