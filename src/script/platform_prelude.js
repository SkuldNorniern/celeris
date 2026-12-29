// Smaller parts of the platform: popovers and command buttons, custom elements' internals, the
// clipboard, locks, the task scheduler, and the members pages look for before they use them.
(function () {
  function define(name, value) { if (!(name in window)) Object.defineProperty(window, name, { configurable: true, writable: true, value: value }); }
  function interfaces(classes) {
    Object.keys(classes).forEach(function (name) {
      Object.defineProperty(classes[name].prototype, Symbol.toStringTag, { configurable: true, value: name });
      define(name, classes[name]);
    });
  }
  function offer(target, name, value) { if (!(name in target)) Object.defineProperty(target, name, { configurable: true, enumerable: true, value: value }); }
  function read(proto, name, get, set) { Object.defineProperty(proto, name, { configurable: true, enumerable: true, get: get, set: set }); }
  function add(proto, name, run) { Object.defineProperty(proto, name, { configurable: true, enumerable: true, writable: true, value: run }); }
  function error(name, text) { return new DOMException(text, name); }
  function refuse(name, text) { return Promise.reject(error(name, text)); }
  // Holds a listener property that is not already there.
  function made(Class) { return Object.create(Class.prototype); }
  function soon(run) { setTimeout(run, 0); }

  var element = window.Element.prototype, html = window.HTMLElement.prototype;

  // ---- Popovers -------------------------------------------------------------------

  var OPEN = 'data-celeris-popover', shownAuto = [], returnTo = new WeakMap(), told = new WeakMap();
  function kindOf(node) {
    var value = node.getAttribute('popover');
    if (value === null) return null;
    value = value.toLowerCase();
    return value === '' || value === 'auto' ? 'auto' : value === 'hint' ? 'hint' : 'manual';
  }
  function tellToggle(node, from, to) {
    var before = told.get(node);
    told.set(node, before || from);
    if (before) return;
    soon(function () {
      var old = told.get(node);
      told.delete(node);
      node.dispatchEvent(new ToggleEvent('toggle', { oldState: old, newState: node.hasAttribute(OPEN) ? 'open' : 'closed' }));
    });
  }
  // Whether `node` is inside `outer`, or was opened from inside it.
  function belongs(node, outer) {
    for (var at = node, steps = 0; at && steps < 1000; steps++) {
      if (at === outer) return true;
      at = at.__celerisInvoker || at.parentNode || at.__celerisUp;
    }
    return false;
  }
  function hideDownTo(node, focus) {
    while (shownAuto.length && !belongs(node, shownAuto[shownAuto.length - 1])) hide(shownAuto[shownAuto.length - 1], focus);
  }
  function show(node, invoker) {
    var kind = kindOf(node);
    if (kind === null) throw error('NotSupportedError', "Failed to execute 'showPopover' on 'HTMLElement': Not supported on elements that do not have a valid value for the 'popover' attribute.");
    if (node.hasAttribute(OPEN)) return;
    if (!node.isConnected) throw error('InvalidStateError', "Failed to execute 'showPopover' on 'HTMLElement': Invalid on disconnected popover elements.");
    if (!node.dispatchEvent(new ToggleEvent('beforetoggle', { cancelable: true, oldState: 'closed', newState: 'open' })) || !node.isConnected) return;
    Object.defineProperty(node, '__celerisInvoker', { configurable: true, writable: true, enumerable: false, value: invoker || null });
    if (kind !== 'manual') {
      hideDownTo(invoker || node.parentNode, false);
      shownAuto.push(node);
      returnTo.set(node, document.activeElement);
    }
    node.setAttribute(OPEN, '');
    var first = node.hasAttribute('autofocus') ? node : node.querySelector('[autofocus]');
    if (first) first.focus();
    tellToggle(node, 'closed', 'open');
  }
  function hide(node, focus) {
    var at = shownAuto.indexOf(node);
    if (at >= 0) {
      while (shownAuto.length > at + 1) hide(shownAuto[shownAuto.length - 1], false);
      shownAuto.splice(at, 1);
    }
    if (!node.hasAttribute(OPEN)) return;
    node.dispatchEvent(new ToggleEvent('beforetoggle', { oldState: 'open', newState: 'closed' }));
    node.removeAttribute(OPEN);
    node.__celerisInvoker = null;
    var back = returnTo.get(node);
    returnTo.delete(node);
    if (focus && back && back !== document.body && back.focus && node.contains(document.activeElement)) back.focus();
    tellToggle(node, 'open', 'closed');
  }
  add(html, 'showPopover', function (options) { show(this, options && options.source); });
  add(html, 'hidePopover', function () {
    if (kindOf(this) === null) throw error('NotSupportedError', "Failed to execute 'hidePopover' on 'HTMLElement': Not supported on elements that do not have a valid value for the 'popover' attribute.");
    hide(this, true);
  });
  add(html, 'togglePopover', function (options) {
    var force = typeof options === 'object' && options ? options.force : options, open = this.hasAttribute(OPEN);
    if (open && force !== true) this.hidePopover();
    else if (!open && force !== false) show(this, options && options.source);
    return this.hasAttribute(OPEN);
  });
  read(html, 'popover', function () { return kindOf(this); }, function (value) {
    if (value === null || value === undefined) this.removeAttribute('popover');
    else this.setAttribute('popover', String(value));
  });
  [window.HTMLButtonElement, window.HTMLInputElement].forEach(function (Class) {
    read(Class.prototype, 'popoverTargetElement', function () {
      var id = this.getAttribute('popovertarget'), target = id ? this.getRootNode().getElementById(id) : this.__celerisPopover || null;
      return target && kindOf(target) !== null ? target : null;
    }, function (node) {
      Object.defineProperty(this, '__celerisPopover', { configurable: true, writable: true, value: node || undefined });
      this.removeAttribute('popovertarget');
    });
    read(Class.prototype, 'popoverTargetAction', function () {
      var value = (this.getAttribute('popovertargetaction') || '').toLowerCase();
      return value === 'show' || value === 'hide' ? value : 'toggle';
    }, function (value) { this.setAttribute('popovertargetaction', String(value)); });
  });
  read(window.HTMLButtonElement.prototype, 'commandForElement', function () {
    var id = this.getAttribute('commandfor');
    return id ? this.getRootNode().getElementById(id) : null;
  });
  read(window.HTMLButtonElement.prototype, 'command', function () { return this.getAttribute('command') || ''; }, function (value) { this.setAttribute('command', String(value)); });
  class CommandEvent extends Event {
    constructor(type, init) { super(type, init); this.command = init && init.command || ''; this.source = init && init.source || null; }
  }
  // What a button's click does besides submitting: shows the popover or dialog it names.
  window.__celeris_invoke = function (button) {
    var target = button.commandForElement;
    if (target) {
      var command = button.command;
      if (!target.dispatchEvent(new CommandEvent('command', { cancelable: true, command: command, source: button }))) return;
      command = command.toLowerCase();
      if (command === 'show-modal' && target.showModal) { if (!target.open) target.showModal(); }
      else if (command === 'close' && target.close) target.close(button.hasAttribute('value') ? button.value : undefined);
      else if (command === 'request-close' && target.requestClose) target.requestClose();
      else if (kindOf(target) !== null) {
        if (command === 'show-popover' || command === 'toggle-popover' && !target.hasAttribute(OPEN)) show(target, button);
        else if (command === 'hide-popover' || command === 'toggle-popover') hide(target, true);
      }
      return;
    }
    target = button.popoverTargetElement;
    if (!target) return;
    var action = button.popoverTargetAction, open = target.hasAttribute(OPEN);
    if (open && action !== 'show') hide(target, true);
    else if (!open && action !== 'hide') show(target, button);
  };
  // A press outside the open popovers closes them, and so does Escape, one at a time.
  window.addEventListener('pointerdown', function (event) {
    if (!shownAuto.length) return;
    var target = event.composedPath()[0] || event.target;
    // The button that opened one closes it with its click.
    for (var at = target; at && at.nodeType === 1; at = at.parentNode) {
      var own = at.popoverTargetElement || at.commandForElement;
      if (own && shownAuto.indexOf(own) >= 0) { target = own; break; }
    }
    hideDownTo(target && target.nodeType ? target : document, false);
  }, true);
  window.addEventListener('keydown', function (event) {
    if (event.key !== 'Escape' || event.defaultPrevented || !shownAuto.length) return;
    event.preventDefault();
    hide(shownAuto[shownAuto.length - 1], true);
  });

  // ---- Custom elements' internals ---------------------------------------------------

  var insides = new WeakMap(), FLAGS = ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort', 'rangeUnderflow', 'rangeOverflow', 'stepMismatch', 'badInput', 'customError'];
  class CustomStateSet extends Set {
    __tell() { if (this.__of) this.__of.__celerisSetStates(Array.from(this).join('\n')); }
    add(name) { super.add(String(name)); this.__tell(); return this; }
    delete(name) { var had = super.delete(String(name)); if (had) this.__tell(); return had; }
    clear() { super.clear(); this.__tell(); }
  }
  class ElementInternals {
    constructor() { throw new TypeError('Illegal constructor'); }
    get shadowRoot() { return this.__of.__celerisShadow || null; }
    get form() {
      this.__form();
      var id = this.__of.getAttribute('form');
      return id !== null ? this.__of.getRootNode().getElementById(id) : this.__of.closest('form');
    }
    get labels() { this.__form(); var own = this.__of; return Array.prototype.filter.call(own.getRootNode().querySelectorAll('label'), function (label) { return label.contains(own) || own.id && label.getAttribute('for') === own.id; }); }
    get willValidate() { this.__form(); return !this.__of.hasAttribute('disabled') && !this.__of.hasAttribute('readonly'); }
    get validity() { this.__form(); return this.__state; }
    get validationMessage() { this.__form(); return this.__message; }
    __form() {
      if (!this.__of.constructor.formAssociated) throw error('NotSupportedError', 'The target element is not a form-associated custom element.');
    }
    setFormValue(value) {
      this.__form();
      var parts = [];
      if (value instanceof FormData) value.forEach(function (one, name) { if (typeof one === 'string') parts.push(name, one); });
      else if (value !== null && value !== undefined && typeof value !== 'object') parts.push(null, String(value));
      this.__of.__celerisSetFormValue.apply(this.__of, parts);
      window.__celeris_custom_parts = true;
      Object.defineProperty(this.__of, '__celerisFormParts', { configurable: true, value: value });
    }
    setValidity(flags, message) {
      this.__form();
      var state = {}, bad = false;
      FLAGS.forEach(function (name) { state[name] = !!(flags && flags[name]); bad = bad || state[name]; });
      if (bad && !message) throw new TypeError("Failed to execute 'setValidity' on 'ElementInternals': The second argument should not be empty if one or more flags in the first argument are true.");
      state.valid = !bad;
      this.__state = state;
      this.__message = bad ? String(message) : '';
      this.__of.__celerisSetMessage(this.__message);
    }
    checkValidity() {
      if (!this.willValidate || this.__state.valid) return true;
      this.__of.dispatchEvent(new Event('invalid', { cancelable: true }));
      return false;
    }
    reportValidity() { var ok = this.checkValidity(); if (!ok) this.__of.focus(); return ok; }
  }
  add(html, 'attachInternals', function () {
    if (this.tagName.indexOf('-') < 0) throw error('NotSupportedError', "Failed to execute 'attachInternals' on 'HTMLElement': Unable to attach ElementInternals to non-custom elements.");
    if (insides.has(this)) throw error('NotSupportedError', "Failed to execute 'attachInternals' on 'HTMLElement': ElementInternals for the specified element was already attached.");
    var own = made(ElementInternals), states = new CustomStateSet();
    Object.defineProperty(states, '__of', { value: this });
    Object.defineProperties(own, { __of: { value: this }, states: { value: states, enumerable: true }, __state: { value: { valid: true }, writable: true }, __message: { value: '', writable: true } });
    FLAGS.forEach(function (name) { own.__state[name] = false; });
    insides.set(this, own);
    return own;
  });

  // ---- The clipboard ----------------------------------------------------------------

  class ClipboardItem {
    constructor(items) {
      this.__items = Object.assign({}, items);
      if (!Object.keys(this.__items).length) throw new TypeError("Failed to construct 'ClipboardItem': The items argument must not be empty.");
      this.presentationStyle = 'unspecified';
    }
    get types() { return Object.keys(this.__items); }
    getType(type) {
      if (!(type in this.__items)) return refuse('NotFoundError', "Failed to execute 'getType' on 'ClipboardItem': The type was not found");
      return Promise.resolve(this.__items[type]).then(function (value) { return value instanceof Blob ? value : new Blob([value], { type: type }); });
    }
    static supports(type) { return type === 'text/plain'; }
  }
  class Clipboard extends EventTarget {
    writeText(text) {
      if (arguments.length === 0) return Promise.reject(new TypeError("Failed to execute 'writeText' on 'Clipboard': 1 argument required, but only 0 present."));
      // Only right after the user did something here, so a page cannot fill the clipboard on its own.
      if (!navigator.userActivation.isActive) return refuse('NotAllowedError', "Failed to execute 'writeText' on 'Clipboard': Write permission denied.");
      window.__celeris_clipboard_text = String(text);
      window.__celeris_clipboard_kind = 'copy';
      return Promise.resolve();
    }
    write(items) {
      var self = this, item = Array.from(items || []).find(function (one) { return one.types.indexOf('text/plain') >= 0; });
      if (!item) return refuse('NotAllowedError', "Failed to execute 'write' on 'Clipboard': Only text/plain is supported.");
      if (!navigator.userActivation.isActive) return refuse('NotAllowedError', "Failed to execute 'write' on 'Clipboard': Write permission denied.");
      return item.getType('text/plain').then(function (blob) { return blob.text(); }).then(function (text) { return self.writeText(text); });
    }
    // What others copied is not a page's to read; pasting is.
    readText() { return refuse('NotAllowedError', "Failed to execute 'readText' on 'Clipboard': Read permission denied."); }
    read() { return refuse('NotAllowedError', "Failed to execute 'read' on 'Clipboard': Read permission denied."); }
  }
  if (window.isSecureContext !== false) offer(navigator, 'clipboard', new Clipboard());

  // ---- Locks ------------------------------------------------------------------------

  var held = [], queue = [];
  function grant() {
    for (var i = 0; i < queue.length; i++) {
      var wish = queue[i], blocked = false;
      for (var j = 0; j < i && !blocked; j++) blocked = queue[j].name === wish.name;
      if (blocked || held.some(function (lock) { return lock.name === wish.name && (lock.mode === 'exclusive' || wish.mode === 'exclusive'); })) continue;
      queue.splice(i--, 1);
      hold(wish);
    }
  }
  function hold(wish) {
    var lock = made(Lock);
    Object.defineProperties(lock, { name: { value: wish.name, enumerable: true }, mode: { value: wish.mode, enumerable: true } });
    lock.__lost = wish.reject;
    held.push(lock);
    if (wish.signal) wish.signal.removeEventListener('abort', wish.stop);
    function release() { var at = held.indexOf(lock); if (at >= 0) { held.splice(at, 1); grant(); } }
    Promise.resolve().then(function () { return wish.run(lock); }).then(function (value) { wish.resolve(value); Promise.resolve().then(release); }, function (reason) { wish.reject(reason); Promise.resolve().then(release); });
  }
  class Lock { constructor() { throw new TypeError('Illegal constructor'); } }
  class LockManager {
    request(name, options, run) {
      if (typeof options === 'function') { run = options; options = {}; }
      options = options || {};
      name = String(name);
      if (typeof run !== 'function') return Promise.reject(new TypeError("Failed to execute 'request' on 'LockManager': parameter 2 is not of type 'Function'."));
      if (name[0] === '-') return refuse('NotSupportedError', "Names starting with '-' are reserved.");
      var signal = options.signal;
      if (signal && signal.aborted) return Promise.reject(signal.reason);
      return new Promise(function (resolve, reject) {
        var wish = { name: name, mode: options.mode === 'shared' ? 'shared' : 'exclusive', run: run, resolve: resolve, reject: reject, signal: signal };
        if (options.steal) {
          held.filter(function (lock) { return lock.name === name; }).forEach(function (lock) { held.splice(held.indexOf(lock), 1); lock.__lost(error('AbortError', 'Lock broken by another request with the \'steal\' option.')); });
          return hold(wish);
        }
        if (options.ifAvailable && (queue.some(function (other) { return other.name === name; }) || held.some(function (lock) { return lock.name === name && (lock.mode === 'exclusive' || wish.mode === 'exclusive'); }))) {
          return Promise.resolve().then(function () { return run(null); }).then(resolve, reject);
        }
        if (signal) {
          wish.stop = function () { var at = queue.indexOf(wish); if (at >= 0) { queue.splice(at, 1); reject(signal.reason); grant(); } };
          signal.addEventListener('abort', wish.stop, { once: true });
        }
        queue.push(wish);
        grant();
      });
    }
    query() {
      function told(lock) { return { name: lock.name, mode: lock.mode, clientId: 'page' }; }
      return Promise.resolve({ held: held.map(told), pending: queue.map(told) });
    }
  }
  offer(navigator, 'locks', made(LockManager));

  // ---- The scheduler ----------------------------------------------------------------

  var tasks = { 'user-blocking': [], 'user-visible': [], background: [] }, taskPort = new MessageChannel(), asked = false;
  function ask() { if (!asked) { asked = true; taskPort.port2.postMessage(0); } }
  taskPort.port1.onmessage = function () {
    asked = false;
    var list = tasks['user-blocking'].length ? tasks['user-blocking'] : tasks['user-visible'].length ? tasks['user-visible'] : tasks.background;
    var task = list.shift();
    if (tasks['user-blocking'].length || tasks['user-visible'].length || tasks.background.length) ask();
    if (task) task();
  };
  class TaskPriorityChangeEvent extends Event { constructor(type, init) { super(type, init); this.previousPriority = init.previousPriority; } }
  class TaskController extends AbortController {
    constructor(init) { super(); this.signal.priority = init && init.priority || 'user-visible'; }
    setPriority(priority) {
      var before = this.signal.priority;
      if (before === priority) return;
      this.signal.priority = priority;
      this.signal.dispatchEvent(new TaskPriorityChangeEvent('prioritychange', { previousPriority: before }));
    }
  }
  class Scheduler {
    postTask(run, options) {
      options = options || {};
      var signal = options.signal, priority = options.priority || signal && signal.priority || 'user-visible';
      if (!(priority in tasks)) return Promise.reject(new TypeError("The provided value '" + priority + "' is not a valid enum value of type TaskPriority."));
      if (signal && signal.aborted) return Promise.reject(signal.reason);
      return new Promise(function (resolve, reject) {
        var over = false;
        if (signal) signal.addEventListener('abort', function () { over = true; reject(signal.reason); }, { once: true });
        function task() {
          if (over) return;
          try { resolve(run()); } catch (reason) { reject(reason); }
        }
        function queueTask() { tasks[priority].push(task); ask(); }
        if (options.delay > 0) setTimeout(queueTask, options.delay); else queueTask();
      });
    }
    yield() { return new Promise(function (resolve) { tasks['user-blocking'].push(resolve); ask(); }); }
  }
  if (!('scheduler' in window)) define('scheduler', made(Scheduler));

  // ---- Media, credentials and place ---------------------------------------------------

  class MediaDevices extends EventTarget {
    enumerateDevices() { return Promise.resolve([]); }
    getSupportedConstraints() { return {}; }
    getUserMedia(wanted) {
      if (!wanted || !wanted.audio && !wanted.video) return Promise.reject(new TypeError("Failed to execute 'getUserMedia' on 'MediaDevices': At least one of audio and video must be requested"));
      return refuse('NotFoundError', 'Requested device not found');
    }
    getDisplayMedia() { return refuse('NotAllowedError', 'Permission denied'); }
  }
  offer(navigator, 'mediaDevices', new MediaDevices());
  class MediaMetadata {
    constructor(init) { init = init || {}; this.title = String(init.title || ''); this.artist = String(init.artist || ''); this.album = String(init.album || ''); this.artwork = Array.from(init.artwork || []); }
  }
  class MediaSession {
    constructor() { this.metadata = null; this.playbackState = 'none'; Object.defineProperty(this, '__actions', { value: {} }); }
    setActionHandler(action, run) { this.__actions[action] = run; }
    setPositionState() {}
  }
  offer(navigator, 'mediaSession', new MediaSession());
  class MediaCapabilities {
    decodingInfo(asked) {
      var types = [asked && asked.video, asked && asked.audio].filter(Boolean).map(function (one) { return one.contentType; });
      if (!types.length) return Promise.reject(new TypeError("Failed to execute 'decodingInfo' on 'MediaCapabilities': neither video nor audio was given."));
      var probe = document.createElement('video');
      var able = types.every(function (type) { return asked.type === 'media-source' ? !!window.MediaSource && MediaSource.isTypeSupported(type) : probe.canPlayType(type) !== ''; });
      return Promise.resolve({ supported: able, smooth: able, powerEfficient: false });
    }
    encodingInfo() { return Promise.resolve({ supported: false, smooth: false, powerEfficient: false }); }
  }
  offer(navigator, 'mediaCapabilities', made(MediaCapabilities));
  offer(navigator, 'requestMediaKeySystemAccess', function requestMediaKeySystemAccess() { return refuse('NotSupportedError', 'Unsupported keySystem or supportedConfigurations.'); });
  class CredentialsContainer {
    get() { return Promise.resolve(null); }
    store() { return refuse('NotSupportedError', 'Credentials are not kept by this browser.'); }
    create() { return refuse('NotSupportedError', 'Credentials are not made by this browser.'); }
    preventSilentAccess() { return Promise.resolve(); }
  }
  offer(navigator, 'credentials', made(CredentialsContainer));
  class GeolocationPositionError { get message() { return 'User denied Geolocation'; } get code() { return 1; } }
  ['PERMISSION_DENIED', 'POSITION_UNAVAILABLE', 'TIMEOUT'].forEach(function (name, i) { GeolocationPositionError[name] = GeolocationPositionError.prototype[name] = i + 1; });
  class Geolocation {
    getCurrentPosition(found, failed) { if (typeof failed === 'function') soon(function () { failed(new GeolocationPositionError()); }); }
    watchPosition(found, failed) { this.getCurrentPosition(found, failed); return 0; }
    clearWatch() {}
  }
  offer(navigator, 'geolocation', made(Geolocation));
  offer(navigator, 'getGamepads', function getGamepads() { return [null, null, null, null]; });

  // ---- Cookies ----------------------------------------------------------------------

  class CookieStore extends EventTarget {
    getAll(asked) {
      var name = asked && typeof asked === 'object' ? asked.name : asked;
      return Promise.resolve(document.cookie.split('; ').filter(Boolean).map(function (text) {
        var at = text.indexOf('=');
        return { name: at < 0 ? '' : text.slice(0, at), value: text.slice(at + 1) };
      }).filter(function (cookie) { return name === undefined || cookie.name === String(name); }));
    }
    get(asked) { return this.getAll(asked).then(function (all) { return all[0] || null; }); }
    set(name, value) {
      var cookie = typeof name === 'object' ? name : { name: name, value: value };
      if (/[;=\n\r]/.test(cookie.name) || /[;\n\r]/.test(cookie.value)) return Promise.reject(new TypeError("Failed to execute 'set' on 'CookieStore': the name or value has characters it cannot."));
      var text = cookie.name + '=' + cookie.value + '; path=' + (cookie.path || '/') + '; samesite=' + (cookie.sameSite || 'strict') + '; secure';
      if (cookie.domain) text += '; domain=' + cookie.domain;
      if (cookie.expires !== undefined && cookie.expires !== null) text += '; expires=' + new Date(cookie.expires).toUTCString();
      document.cookie = text;
      return Promise.resolve();
    }
    delete(asked) {
      var cookie = typeof asked === 'object' ? asked : { name: asked };
      return this.set({ name: cookie.name, value: '', path: cookie.path, domain: cookie.domain, expires: 0 });
    }
  }
  if (window.isSecureContext !== false && !('cookieStore' in window)) define('cookieStore', new CookieStore());

  // ---- Geometry and ranges ------------------------------------------------------------

  class DOMPointReadOnly {
    constructor(x, y, z, w) { this.x = +x || 0; this.y = +y || 0; this.z = +z || 0; this.w = w === undefined ? 1 : +w; }
    matrixTransform(matrix) {
      var m = matrix || {}, of = function (name, or) { return m[name] === undefined ? or : m[name]; };
      var a = [['m11', 1], ['m12', 0], ['m13', 0], ['m14', 0], ['m21', 0], ['m22', 1], ['m23', 0], ['m24', 0], ['m31', 0], ['m32', 0], ['m33', 1], ['m34', 0], ['m41', 0], ['m42', 0], ['m43', 0], ['m44', 1]].map(function (one) { return of(one[0], one[1]); });
      var p = [this.x, this.y, this.z, this.w];
      function row(i) { return p[0] * a[i] + p[1] * a[4 + i] + p[2] * a[8 + i] + p[3] * a[12 + i]; }
      return new DOMPoint(row(0), row(1), row(2), row(3));
    }
    toJSON() { return { x: this.x, y: this.y, z: this.z, w: this.w }; }
    static fromPoint(point) { point = point || {}; return new this(point.x, point.y, point.z, point.w); }
  }
  class DOMPoint extends DOMPointReadOnly {}
  class DOMQuad {
    constructor(a, b, c, d) { this.p1 = DOMPoint.fromPoint(a); this.p2 = DOMPoint.fromPoint(b); this.p3 = DOMPoint.fromPoint(c); this.p4 = DOMPoint.fromPoint(d); }
    getBounds() {
      var all = [this.p1, this.p2, this.p3, this.p4], xs = all.map(function (p) { return p.x; }), ys = all.map(function (p) { return p.y; });
      var left = Math.min.apply(null, xs), top = Math.min.apply(null, ys);
      return new DOMRect(left, top, Math.max.apply(null, xs) - left, Math.max.apply(null, ys) - top);
    }
    static fromRect(r) { r = Object.assign({ x: 0, y: 0, width: 0, height: 0 }, { x: r && r.x, y: r && r.y, width: r && r.width, height: r && r.height }); return new DOMQuad({ x: r.x, y: r.y }, { x: r.x + r.width, y: r.y }, { x: r.x + r.width, y: r.y + r.height }, { x: r.x, y: r.y + r.height }); }
    static fromQuad(q) { return new DOMQuad(q.p1, q.p2, q.p3, q.p4); }
  }
  class AbstractRange { constructor() { throw new TypeError('Illegal constructor'); } }
  function StaticRange(init) {
    if (!new.target) throw new TypeError("Failed to construct 'StaticRange': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
    ['startContainer', 'startOffset', 'endContainer', 'endOffset'].forEach(function (name) {
      if (!init || init[name] === undefined) throw new TypeError("Failed to construct 'StaticRange': Failed to read the '" + name + "' property from 'StaticRangeInit': Required member is undefined.");
    });
    Object.assign(this, { startContainer: init.startContainer, startOffset: init.startOffset, endContainer: init.endContainer, endOffset: init.endOffset });
    this.collapsed = init.startContainer === init.endContainer && init.startOffset === init.endOffset;
  }
  StaticRange.prototype = Object.create(AbstractRange.prototype, { constructor: { value: StaticRange, writable: true, configurable: true } });
  if (window.Range) Object.setPrototypeOf(window.Range.prototype, AbstractRange.prototype);

  interfaces({ CommandEvent: CommandEvent, CustomStateSet: CustomStateSet, ElementInternals: ElementInternals, ClipboardItem: ClipboardItem, Clipboard: Clipboard, Lock: Lock, LockManager: LockManager,
    TaskPriorityChangeEvent: TaskPriorityChangeEvent, TaskController: TaskController, Scheduler: Scheduler, MediaDevices: MediaDevices, MediaMetadata: MediaMetadata, MediaSession: MediaSession,
    MediaCapabilities: MediaCapabilities, CredentialsContainer: CredentialsContainer, GeolocationPositionError: GeolocationPositionError, Geolocation: Geolocation, CookieStore: CookieStore,
    DOMPointReadOnly: DOMPointReadOnly, DOMPoint: DOMPoint, DOMQuad: DOMQuad, AbstractRange: AbstractRange, StaticRange: StaticRange });

  // ---- Members of elements, the document and the window -------------------------------

  add(element, 'getHTML', function () { return this.innerHTML; });
  add(element, 'setHTMLUnsafe', function (text) { this.innerHTML = text; });
  var moveBefore = function (node, child) {
    if (!node || node.getRootNode() !== this.getRootNode()) throw error('HierarchyRequestError', "Failed to execute 'moveBefore' on 'Element': The node is not in the same tree.");
    this.insertBefore(node, child);
  };
  add(element, 'moveBefore', moveBefore);
  if (window.DocumentFragment) add(window.DocumentFragment.prototype, 'moveBefore', moveBefore);
  read(html, 'accessKeyLabel', function () { return this.accessKey ? 'Alt+' + this.accessKey.toUpperCase() : ''; });
  read(html, 'writingSuggestions', function () { return this.getAttribute('writingsuggestions') === 'false' ? 'false' : 'true'; }, function (value) { this.setAttribute('writingsuggestions', String(value)); });

  var design = 'off';
  read(document, 'designMode', function () { return design; }, function (value) {
    value = String(value).toLowerCase();
    if (value !== 'on' && value !== 'off') return;
    design = value;
    if (document.documentElement) document.documentElement.contentEditable = value === 'on' ? 'true' : 'inherit';
  });
  add(document, 'queryCommandIndeterm', function () { return false; });
  add(document, 'queryCommandValue', function () { return ''; });
  offer(document, 'wasDiscarded', false);
  offer(document, 'prerendering', false);
  window.__celeris_set_doctype = function (name, publicId, systemId) {
    var doctype = document.implementation.createDocumentType(name, publicId, systemId);
    if (window.DocumentType) {
      var kept = doctype;
      doctype = made(window.DocumentType);
      ['nodeType', 'nodeName', 'name', 'publicId', 'systemId'].forEach(function (key) { Object.defineProperty(doctype, key, { value: kept[key], enumerable: true, configurable: true }); });
    }
    Object.defineProperties(doctype, { ownerDocument: { value: document, configurable: true }, parentNode: { value: document, configurable: true }, nodeValue: { value: null, configurable: true }, textContent: { value: null, configurable: true } });
    Object.defineProperty(document, 'doctype', { configurable: true, enumerable: true, value: doctype });
  };

  class BarProp { get visible() { return true; } }
  interfaces({ BarProp: BarProp });
  ['locationbar', 'menubar', 'personalbar', 'scrollbars', 'statusbar', 'toolbar'].forEach(function (name) { offer(window, name, made(BarProp)); });
  ['moveTo', 'moveBy', 'resizeTo', 'resizeBy'].forEach(function (name) { offer(window, name, function () {}); });
  offer(window, 'originAgentCluster', false);
  offer(window, 'external', { AddSearchProvider: function () {}, IsSearchProviderInstalled: function () {} });
})();
