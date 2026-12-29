// The CSS Font Loading API: FontFace and document.fonts. The faces live in the layout
// (fonts/faces.rs); each object here holds its face's number.
(function () {
  var host = document.__celerisFonts.bind(document);
  delete document.__celerisFonts;
  var made = Symbol('face');
  var byId = new Map();
  var NAMES = { family: 'font-family', style: 'font-style', weight: 'font-weight', stretch: 'font-stretch', unicodeRange: 'unicode-range',
    variant: 'font-variant', featureSettings: 'font-feature-settings', variationSettings: 'font-variation-settings', display: 'font-display',
    ascentOverride: 'ascent-override', descentOverride: 'descent-override', lineGapOverride: 'line-gap-override', sizeAdjust: 'size-adjust' };
  var FIRST = { style: 'normal', weight: '400', stretch: 'normal', unicodeRange: 'U+0-10FFFF', variant: 'normal', featureSettings: 'normal', variationSettings: 'normal',
    display: 'auto', ascentOverride: 'normal', descentOverride: 'normal', lineGapOverride: 'normal', sizeAdjust: '100%' };

  function later() {
    var out = {};
    out.promise = new Promise(function (resolve, reject) { out.resolve = resolve; out.reject = reject; });
    // A page need not listen to every face.
    out.promise.catch(function () {});
    return out;
  }
  // Characters that would end the value or the rule.
  function safe(text) { return !/[;{}]/.test(text); }

  class FontFace {
    #id = 0; #status = 'unloaded'; #loaded = later(); #values = Object.assign({}, FIRST); #fromPage = false;
    constructor(family, source, descriptors) {
      if (family === made) {
        this.#id = source[0];
        this.#fromPage = true;
        var self = this;
        source[1].forEach(function (pair) {
          for (var name in NAMES) if (NAMES[name] === pair[0]) self.#values[name] = pair[1];
        });
        this.__tell(source[2]);
        return;
      }
      if (arguments.length < 2) throw new TypeError('FontFace needs a family and a source');
      this.#values.family = String(family);
      for (var name in FIRST) if (descriptors && descriptors[name] !== undefined) {
        var value = String(descriptors[name]);
        if (!value.trim() || !safe(value)) { this.#fail(new DOMException('Bad ' + name, 'SyntaxError')); return; }
        this.#values[name] = value;
      }
      var bytes = source instanceof ArrayBuffer || ArrayBuffer.isView(source);
      var css = 'font-family:' + JSON.stringify(this.#values.family);
      for (var key in FIRST) if (this.#values[key] !== FIRST[key]) css += ';' + NAMES[key] + ':' + this.#values[key];
      this.#id = bytes ? host('add', css, source) : host('add', css + ';src:' + String(source));
      if (!this.#id) { this.#fail(new DOMException('No usable source', 'SyntaxError')); return; }
      byId.set(this.#id, this);
      if (bytes) this.load();
    }
    #fail(error) { this.#status = 'error'; this.#loaded.reject(error); }
    // The layout's word on the face.
    __tell(status) {
      if (this.#status === status || this.#status === 'loaded' || this.#status === 'error') return false;
      this.#status = status;
      if (status === 'loaded') this.#loaded.resolve(this);
      if (status === 'error') this.#loaded.reject(new DOMException('The font could not be loaded', 'NetworkError'));
      return true;
    }
    __value(name) { return this.#values[name]; }
    get __id() { return this.#id; }
    get __fromPage() { return this.#fromPage; }
    get status() { return this.#status; }
    get loaded() { return this.#loaded.promise; }
    load() {
      if (this.#status === 'unloaded') {
        host('need', this.#id);
        this.#status = 'loading';
        fonts.__began(this);
      }
      return this.#loaded.promise;
    }
  }
  Object.keys(NAMES).forEach(function (name) {
    var values = new WeakMap();
    // The object reads its own copy; what is set later is only kept.
    Object.defineProperty(FontFace.prototype, name, { configurable: true, enumerable: true,
      get: function () { return values.has(this) ? values.get(this) : this.__value(name); },
      set: function (value) { values.set(this, String(value)); } });
  });

  class FontFaceSetLoadEvent extends Event {
    constructor(type, init) { super(type, init); this.fontfaces = Object.freeze(Array.from(init && init.fontfaces || [])); }
  }

  class FontFaceSet extends EventTarget {
    #added = new Set(); #ready = later(); #settled = false; #loading = new Set(); #done = []; #failed = [];
    constructor(key) { if (key !== made) throw new TypeError('Illegal constructor'); super(); }
    #faces() {
      var out = [], added = this.#added;
      JSON.parse(host('list')).forEach(function (row) {
        var face = byId.get(row[0]);
        if (!face) byId.set(row[0], face = new FontFace(made, row));
        else face.__tell(row[2]);
        if (row[3]) out.push(face);
      });
      added.forEach(function (face) { if (out.indexOf(face) < 0) out.push(face); });
      return out;
    }
    get size() { return this.#faces().length; }
    add(face) {
      if (!(face instanceof FontFace)) throw new TypeError('Not a FontFace');
      if (face.__fromPage) throw new DOMException('The face comes from a style sheet', 'InvalidModificationError');
      this.#added.add(face);
      if (face.__id) host('attach', face.__id, true);
      return this;
    }
    delete(face) {
      if (!this.#added.delete(face)) return false;
      if (face.__id) host('attach', face.__id, false);
      return true;
    }
    clear() { var self = this; Array.from(this.#added).forEach(function (face) { self.delete(face); }); }
    has(face) { return this.#faces().indexOf(face) >= 0; }
    forEach(run, self) { var set = this; this.#faces().forEach(function (face) { run.call(self, face, face, set); }); }
    values() { return this.#faces().values(); }
    keys() { return this.values(); }
    entries() { return this.#faces().map(function (face) { return [face, face]; }).values(); }
    get status() { return this.#loading.size ? 'loading' : 'loaded'; }
    get ready() { this.__settle(); return this.#ready.promise; }
    #matching(font, text) {
      var parts = /^\s*(.*?)(?:^|\s)((?:\d*\.)?\d+(?:px|r?em|pt|pc|%|v[wh]|ex|ch|cm|mm|in|q)|(?:xx?-)?(?:small|large)|medium|smaller|larger)(?:\s*\/\s*\S+)?\s+(\S.*)$/i.exec(String(font));
      if (!parts) throw new DOMException("'" + font + "' is not a font", 'SyntaxError');
      var weight = /(?:^|\s)(bold|[1-9]\d{0,3})(?=\s|$)/i.exec(parts[1]);
      weight = !weight ? 400 : /bold/i.test(weight[1]) ? 700 : Number(weight[1]);
      this.#faces();
      return host('match', parts[3], weight, /italic|oblique/i.test(parts[1]), text === undefined ? ' ' : String(text))
        .split(',').filter(Boolean).map(function (id) { return byId.get(Number(id)); });
    }
    check(font, text) { return this.#matching(font, text).every(function (face) { return face.status === 'loaded'; }); }
    load(font, text) {
      var faces;
      try { faces = this.#matching(font, text); } catch (error) { return Promise.reject(error); }
      return Promise.all(faces.map(function (face) { return face.load(); }));
    }
    __began(face) {
      if (!this.#loading.size) {
        if (this.#settled) { this.#ready = later(); this.#settled = false; }
        this.#tell('loading', []);
      }
      this.#loading.add(face);
    }
    #tell(type, faces) {
      var set = this;
      setTimeout(function () {
        var event = new FontFaceSetLoadEvent(type, { fontfaces: faces });
        set.dispatchEvent(event);
      }, 0);
    }
    // Reads the state of every face again.
    __look() {
      var self = this;
      this.#faces();
      byId.forEach(function (face) {
        if (face.status === 'loading' && !self.#loading.has(face)) self.__began(face);
        if (face.status !== 'loading' && self.#loading.delete(face)) (face.status === 'loaded' ? self.#done : self.#failed).push(face);
      });
      if (!this.#loading.size && this.#done.length + this.#failed.length) {
        this.#tell('loadingdone', this.#done);
        if (this.#failed.length) this.#tell('loadingerror', this.#failed);
        this.#done = [];
        this.#failed = [];
      }
      this.__settle();
    }
    __settle() {
      if (this.#settled || document.readyState === 'loading' || this.#loading.size || host('busy')) return;
      this.#settled = true;
      this.#ready.resolve(this);
    }
  }
  FontFaceSet.prototype[Symbol.iterator] = FontFaceSet.prototype.values;
  ['loading', 'loadingdone', 'loadingerror'].forEach(function (type) {
    var handlers = new WeakMap();
    Object.defineProperty(FontFaceSet.prototype, 'on' + type, { configurable: true, enumerable: true,
      get: function () { return handlers.get(this) || null; },
      set: function (run) {
        var before = handlers.get(this);
        if (before) this.removeEventListener(type, before);
        handlers.delete(this);
        if (typeof run === 'function') { handlers.set(this, run); this.addEventListener(type, run); }
      } });
  });
  [['FontFace', FontFace], ['FontFaceSet', FontFaceSet], ['FontFaceSetLoadEvent', FontFaceSetLoadEvent]].forEach(function (entry) {
    Object.defineProperty(entry[1].prototype, Symbol.toStringTag, { configurable: true, value: entry[0] });
    Object.defineProperty(window, entry[0], { configurable: true, writable: true, value: entry[1] });
  });

  var fonts = new FontFaceSet(made), used = false;
  delete document.fonts;
  Object.defineProperty(document, 'fonts', { configurable: true, enumerable: true, get: function () { used = true; return fonts; } });
  // Called when a face began to load or came. Costs nothing on pages that never ask.
  window.__celeris_fonts_told = function () { if (used || byId.size) fonts.__look(); };
  document.addEventListener('DOMContentLoaded', function () { if (used) fonts.__look(); });
  window.addEventListener('load', function () { if (used) fonts.__look(); });

  function TextMetrics() { throw new TypeError('Illegal constructor'); }
  if (!('TextMetrics' in window)) Object.defineProperty(window, 'TextMetrics', { configurable: true, writable: true, value: TextMetrics });
  // Text on a canvas is as wide as the page would draw it.
  var context = window.CanvasRenderingContext2D && CanvasRenderingContext2D.prototype;
  if (context) context.measureText = function (text) {
    var font = String(this.font || '10px sans-serif');
    var parts = /^\s*(.*?)(?:^|\s)((?:\d*\.)?\d+)(px|pt|em|rem)(?:\s*\/\s*\S+)?\s+(\S.*)$/i.exec(font) || [0, '', 10, 'px', 'sans-serif'];
    var size = parts[2] * { px: 1, pt: 4 / 3, em: 16, rem: 16 }[parts[3].toLowerCase()];
    var weight = /(?:^|\s)(bold|[1-9]\d{0,3})(?=\s|$)/i.exec(parts[1]);
    weight = !weight ? 400 : /bold/i.test(weight[1]) ? 700 : Number(weight[1]);
    var got = host('measure', String(text), size, weight, /italic|oblique/i.test(parts[1]), parts[4]).split(',').map(Number);
    var align = String(this.textAlign || 'start'), left = align === 'center' ? got[0] / 2 : align === 'right' || align === 'end' ? got[0] : 0;
    var metrics = Object.create(window.TextMetrics.prototype);
    return Object.assign(metrics, { width: got[0], actualBoundingBoxLeft: left, actualBoundingBoxRight: got[0] - left,
      actualBoundingBoxAscent: got[1], actualBoundingBoxDescent: got[2], fontBoundingBoxAscent: got[1], fontBoundingBoxDescent: got[2],
      emHeightAscent: got[1], emHeightDescent: got[2], hangingBaseline: got[1] * 0.8, alphabeticBaseline: 0, ideographicBaseline: -got[2] });
  };
})();
