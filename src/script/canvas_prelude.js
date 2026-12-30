// The 2D canvas: CanvasRenderingContext2D, Path2D, OffscreenCanvas, ImageBitmap and what goes with
// them. The pixels are the engine's (canvas.rs); a context keeps its state and hands over shapes in
// canvas pixels as lists of numbers: 0 x y moves, 1 draws a line, 2 and 3 curves, 4 closes.
(function () {
  var draw = window.__celeris_canvas;
  delete window.__celeris_canvas;
  if (!draw) return;
  var source = null;
  if (typeof document !== 'undefined' && document && document.__celerisCanvas) {
    source = document.__celerisCanvas.bind(document);
    delete document.__celerisCanvas;
  }
  var colour = window.__celeris_parse_color;
  var base64 = window.__celeris_base64_encode;
  var FloatList = Float32Array, WordList = Uint32Array, Clamped = Uint8ClampedArray;
  var floor = Math.floor, abs = Math.abs, max = Math.max, min = Math.min, PI = Math.PI;
  var finite = Number.isFinite;

  function fail(name, message) { return new DOMException(message, name); }
  function put(object, name, value) { Object.defineProperty(object, name, { value: value, writable: true, configurable: true, enumerable: true }); }
  function read(object, name, get, set) { Object.defineProperty(object, name, { get: get, set: set, configurable: true, enumerable: true }); }
  function expose(name, ctor) {
    Object.defineProperty(window, name, { value: ctor, writable: true, configurable: true });
    Object.defineProperty(ctor.prototype, Symbol.toStringTag, { value: name, configurable: true });
  }
  function illegal() { throw new TypeError('Illegal constructor'); }
  var made = {};

  // A surface's memory goes with the object that has it.
  var gone = typeof FinalizationRegistry === 'function' ? new FinalizationRegistry(function (id) { draw('free', id); }) : null;
  function surface(width, height) { return draw('new', 0, null, null, null, width, height); }
  function size(value, or) {
    var n = value === null ? NaN : typeof value === 'string' ? parseInt(value, 10) : Number(value);
    return n >= 0 && n <= 2147483647 ? floor(n) : or;
  }

  // ---- Bitmaps ------------------------------------------------------------------

  // What an element, an OffscreenCanvas or an ImageBitmap has: a surface of `width` by `height`.
  var bitmaps = new WeakMap();
  function bitmap(owner, width, height, id) {
    var it = { id: id === undefined ? surface(width, height) : id, width: width, height: height, context: null };
    bitmaps.set(owner, it);
    if (gone && it.id) gone.register(it, it.id);
    return it;
  }
  function bitmapOf(canvas) {
    var it = bitmaps.get(canvas);
    if (!it) {
      it = bitmap(canvas, size(canvas.getAttribute('width'), 300), size(canvas.getAttribute('height'), 150));
      if (it.id) draw('show', it.id, null, null, null, canvas.__celeris_node());
    }
    return it;
  }
  function resize(it, width, height) {
    it.width = width;
    it.height = height;
    if (it.id) draw('size', it.id, null, null, null, width, height);
    if (it.context && it.context.__clear) it.context.__clear();
  }

  // ---- Matrices -----------------------------------------------------------------

  function multiply(a, b) {
    return [a[0] * b[0] + a[2] * b[1], a[1] * b[0] + a[3] * b[1], a[0] * b[2] + a[2] * b[3], a[1] * b[2] + a[3] * b[3],
      a[0] * b[4] + a[2] * b[5] + a[4], a[1] * b[4] + a[3] * b[5] + a[5]];
  }
  function matrixOf(value) {
    if (value === undefined || value === null) return [1, 0, 0, 1, 0, 0];
    function pick(one, two, or) { return Number(value[one] !== undefined ? value[one] : value[two] !== undefined ? value[two] : or); }
    return [pick('a', 'm11', 1), pick('b', 'm12', 0), pick('c', 'm21', 0), pick('d', 'm22', 1), pick('e', 'm41', 0), pick('f', 'm42', 0)];
  }
  function matrixObject(m) {
    if (typeof DOMMatrix === 'function') { try { return new DOMMatrix(m.slice()); } catch (e) {} }
    return { a: m[0], b: m[1], c: m[2], d: m[3], e: m[4], f: m[5], m11: m[0], m12: m[1], m21: m[2], m22: m[3], m41: m[4], m42: m[5],
      is2D: true, isIdentity: m.join() === '1,0,0,1,0,0' };
  }

  // ---- Shapes -------------------------------------------------------------------

  // `at` is where the pen is and `from` where the figure began, both in canvas pixels.
  function Shape() { this.list = []; this.at = null; this.from = null; }
  Shape.prototype.move = function (m, x, y) {
    var px = m[0] * x + m[2] * y + m[4], py = m[1] * x + m[3] * y + m[5];
    this.list.push(0, px, py);
    this.at = this.from = [px, py];
  };
  Shape.prototype.line = function (m, x, y) {
    if (!this.at) return this.move(m, x, y);
    var px = m[0] * x + m[2] * y + m[4], py = m[1] * x + m[3] * y + m[5];
    this.list.push(1, px, py);
    this.at = [px, py];
  };
  Shape.prototype.quad = function (m, cx, cy, x, y) {
    if (!this.at) this.move(m, cx, cy);
    var px = m[0] * x + m[2] * y + m[4], py = m[1] * x + m[3] * y + m[5];
    this.list.push(2, m[0] * cx + m[2] * cy + m[4], m[1] * cx + m[3] * cy + m[5], px, py);
    this.at = [px, py];
  };
  Shape.prototype.cubic = function (m, ax, ay, bx, by, x, y) {
    if (!this.at) this.move(m, ax, ay);
    var px = m[0] * x + m[2] * y + m[4], py = m[1] * x + m[3] * y + m[5];
    this.list.push(3, m[0] * ax + m[2] * ay + m[4], m[1] * ax + m[3] * ay + m[5], m[0] * bx + m[2] * by + m[4], m[1] * bx + m[3] * by + m[5], px, py);
    this.at = [px, py];
  };
  Shape.prototype.close = function () {
    if (!this.at) return;
    this.list.push(4);
    this.at = this.from;
  };
  Shape.prototype.ellipse = function (m, x, y, rx, ry, turn, start, end, back) {
    var full = 2 * PI, sweep = end - start;
    if (back ? -sweep >= full : sweep >= full) sweep = back ? -full : full;
    else {
      sweep %= full;
      if (back && sweep > 0) sweep -= full;
      if (!back && sweep < 0) sweep += full;
    }
    // From a circle around the origin to the ellipse.
    var c = Math.cos(turn), s = Math.sin(turn);
    var own = multiply(m, [rx * c, rx * s, -ry * s, ry * c, x, y]);
    this.line(own, Math.cos(start), Math.sin(start));
    var steps = Math.ceil(abs(sweep) / (PI / 2) - 1e-9), step = sweep / steps, k = 4 / 3 * Math.tan(step / 4);
    for (var i = 0; i < steps; i++) {
      var a = start + step * i, b = a + step;
      var ca = Math.cos(a), sa = Math.sin(a), cb = Math.cos(b), sb = Math.sin(b);
      this.cubic(own, ca - k * sa, sa + k * ca, cb + k * sb, sb - k * cb, cb, sb);
    }
  };
  Shape.prototype.arcTo = function (m, x1, y1, x2, y2, r) {
    if (!this.at) this.move(m, x1, y1);
    var det = m[0] * m[3] - m[1] * m[2];
    if (!det) return;
    var qx = this.at[0] - m[4], qy = this.at[1] - m[5];
    var x0 = (m[3] * qx - m[2] * qy) / det, y0 = (m[0] * qy - m[1] * qx) / det;
    var ax = x0 - x1, ay = y0 - y1, bx = x2 - x1, by = y2 - y1;
    var la = Math.hypot(ax, ay), lb = Math.hypot(bx, by), cross = ax * by - ay * bx;
    if (!la || !lb || !r || abs(cross) < 1e-9 * la * lb) return this.line(m, x1, y1);
    ax /= la; ay /= la; bx /= lb; by /= lb;
    var half = Math.acos(max(-1, min(1, ax * bx + ay * by))) / 2, far = r / Math.tan(half), out = r / Math.sin(half);
    var mx = ax + bx, my = ay + by, lm = Math.hypot(mx, my);
    var cx = x1 + mx / lm * out, cy = y1 + my / lm * out;
    var sx = x1 + ax * far, sy = y1 + ay * far, ex = x1 + bx * far, ey = y1 + by * far;
    this.ellipse(m, cx, cy, r, r, 0, Math.atan2(sy - cy, sx - cx), Math.atan2(ey - cy, ex - cx), cross > 0);
  };
  Shape.prototype.box = function (m, x, y, w, h) {
    this.move(m, x, y);
    this.line(m, x + w, y);
    this.line(m, x + w, y + h);
    this.line(m, x, y + h);
    this.close();
  };
  Shape.prototype.round = function (m, x, y, w, h, radii) {
    var list = radii === undefined ? [0] : typeof radii === 'object' && radii !== null && typeof radii[Symbol.iterator] === 'function' ? Array.from(radii) : [radii];
    if (list.length < 1 || list.length > 4) throw new RangeError("Failed to execute 'roundRect': " + list.length + ' radii provided. Between one and four radii are necessary.');
    list = list.map(function (r) {
      var pair = typeof r === 'object' && r !== null ? [Number(r.x || 0), Number(r.y || 0)] : [Number(r), Number(r)];
      if (pair[0] < 0 || pair[1] < 0) throw new RangeError("Failed to execute 'roundRect': Radius value is negative.");
      return pair;
    });
    if (list.some(function (pair) { return !finite(pair[0]) || !finite(pair[1]); })) return;
    var tl = list[0], tr = list[1] || tl, br = list[2] || tl, bl = list[3] || tr, swap;
    var left = min(x, x + w), top = min(y, y + h), wide = abs(w), high = abs(h);
    if (w < 0) { swap = tl; tl = tr; tr = swap; swap = bl; bl = br; br = swap; }
    if (h < 0) { swap = tl; tl = bl; bl = swap; swap = tr; tr = br; br = swap; }
    var fit = min(1, wide / (tl[0] + tr[0] || 1e-9), wide / (bl[0] + br[0] || 1e-9), high / (tl[1] + bl[1] || 1e-9), high / (tr[1] + br[1] || 1e-9));
    function r(pair, i) { return pair[i] * fit; }
    var right = left + wide, bottom = top + high, q = PI / 2;
    this.move(m, left + r(tl, 0), top);
    this.line(m, right - r(tr, 0), top);
    if (r(tr, 0)) this.ellipse(m, right - r(tr, 0), top + r(tr, 1), r(tr, 0), r(tr, 1), 0, -q, 0, false);
    this.line(m, right, bottom - r(br, 1));
    if (r(br, 0)) this.ellipse(m, right - r(br, 0), bottom - r(br, 1), r(br, 0), r(br, 1), 0, 0, q, false);
    this.line(m, left + r(bl, 0), bottom);
    if (r(bl, 0)) this.ellipse(m, left + r(bl, 0), bottom - r(bl, 1), r(bl, 0), r(bl, 1), 0, q, PI, false);
    this.line(m, left, top + r(tl, 1));
    if (r(tl, 0)) this.ellipse(m, left + r(tl, 0), top + r(tl, 1), r(tl, 0), r(tl, 1), 0, PI, PI + q, false);
    this.close();
    this.move(m, x, y);
  };
  // Adds another shape, moved by `m`.
  Shape.prototype.add = function (other, m) {
    var from = other.list, out = this.list, i = 0;
    while (i < from.length) {
      var kind = from[i++];
      out.push(kind);
      for (var n = kind === 4 ? 0 : kind < 2 ? 1 : kind; n > 0; n--) {
        var x = from[i++], y = from[i++];
        out.push(m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
      }
    }
    function moved(p) { return p && [m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5]]; }
    if (other.at) { this.at = moved(other.at); this.from = moved(other.from); }
  };
  // The path data of SVG.
  function fromData(text) {
    var shape = new Shape(), I = [1, 0, 0, 1, 0, 0];
    var words = String(text).match(/[a-zA-Z]|[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?/g) || [], at = 0;
    var x = 0, y = 0, sx = 0, sy = 0, px = 0, py = 0, last = '', command = '';
    var takes = { M: 2, L: 2, H: 1, V: 1, C: 6, S: 4, Q: 4, T: 2, A: 7, Z: 0 };
    while (at < words.length) {
      if (/[a-zA-Z]/.test(words[at])) command = words[at++];
      else if (command === '' || command === 'z' || command === 'Z') break;
      var big = command.toUpperCase(), count = takes[big];
      if (count === undefined) break;
      if (last === '' && big !== 'M') break;
      var n = [];
      while (n.length < count) {
        var word = words[at];
        if (word === undefined || /^[a-zA-Z]$/.test(word)) return shape;
        // The flags of an arc may stand together.
        if (big === 'A' && (n.length === 3 || n.length === 4) && word.length > 1 && /^[01]/.test(word)) {
          n.push(Number(word[0]));
          words[at] = word.slice(1);
          continue;
        }
        n.push(Number(word));
        at++;
      }
      var dx = command === big ? 0 : x, dy = command === big ? 0 : y;
      if (big === 'M') { x = n[0] + dx; y = n[1] + dy; shape.move(I, x, y); sx = x; sy = y; command = command === 'M' ? 'L' : 'l'; }
      else if (big === 'L') { x = n[0] + dx; y = n[1] + dy; shape.line(I, x, y); }
      else if (big === 'H') { x = n[0] + dx; shape.line(I, x, y); }
      else if (big === 'V') { y = n[0] + dy; shape.line(I, x, y); }
      else if (big === 'C' || big === 'S') {
        var a = big === 'C' ? [n[0] + dx, n[1] + dy] : last === 'C' || last === 'S' ? [2 * x - px, 2 * y - py] : [x, y];
        var o = big === 'C' ? 2 : 0;
        px = n[o] + dx; py = n[o + 1] + dy; x = n[o + 2] + dx; y = n[o + 3] + dy;
        shape.cubic(I, a[0], a[1], px, py, x, y);
      } else if (big === 'Q' || big === 'T') {
        if (big === 'Q') { px = n[0] + dx; py = n[1] + dy; }
        else if (last === 'Q' || last === 'T') { px = 2 * x - px; py = 2 * y - py; }
        else { px = x; py = y; }
        x = n[count - 2] + dx; y = n[count - 1] + dy;
        shape.quad(I, px, py, x, y);
      } else if (big === 'A') { arc(n, x, y, x = n[5] + dx, y = n[6] + dy); }
      else { shape.close(); x = sx; y = sy; }
      last = big;
    }
    function arc(n, x1, y1, x2, y2) {
      var rx = abs(n[0]), ry = abs(n[1]), turn = n[2] * PI / 180, c = Math.cos(turn), s = Math.sin(turn);
      if (x1 === x2 && y1 === y2) return;
      if (!rx || !ry) return shape.line(I, x2, y2);
      var hx = (x1 - x2) / 2, hy = (y1 - y2) / 2, ux = c * hx + s * hy, uy = c * hy - s * hx;
      var over = ux * ux / (rx * rx) + uy * uy / (ry * ry);
      if (over > 1) { rx *= Math.sqrt(over); ry *= Math.sqrt(over); }
      var under = rx * rx * uy * uy + ry * ry * ux * ux;
      var k = Math.sqrt(max(0, (rx * rx * ry * ry - under) / under)) * (!!n[3] === !!n[4] ? -1 : 1);
      var cx = k * rx * uy / ry, cy = -k * ry * ux / rx;
      shape.ellipse(I, c * cx - s * cy + (x1 + x2) / 2, s * cx + c * cy + (y1 + y2) / 2, rx, ry, turn,
        Math.atan2((uy - cy) / ry, (ux - cx) / rx), Math.atan2((-uy - cy) / ry, (-ux - cx) / rx), !n[4]);
      shape.list.splice(-2, 2, x2, y2);
      shape.at = [x2, y2];
    }
    return shape;
  }

  // The methods a context and a Path2D share. `of` gives the shape and `by` the matrix.
  function pathMethods(proto, of, by) {
    function all(list, count) { for (var i = 0; i < count; i++) if (!finite(list[i] = Number(list[i]))) return false; return true; }
    function method(name, count, act) {
      var it = { [name]: function () {
        if (arguments.length < count) throw new TypeError("Failed to execute '" + name + "': " + count + ' arguments required, but only ' + arguments.length + ' present.');
        var n = Array.prototype.slice.call(arguments);
        if (all(n, count)) act(of(this), by(this), n);
      } }[name];
      Object.defineProperty(it, 'length', { value: count, configurable: true });
      put(proto, name, it);
    }
    function radius(r) { if (r < 0) throw fail('IndexSizeError', 'The radius provided (' + r + ') is negative.'); }
    method('closePath', 0, function (shape) { shape.close(); });
    method('moveTo', 2, function (shape, m, n) { shape.move(m, n[0], n[1]); });
    method('lineTo', 2, function (shape, m, n) { shape.line(m, n[0], n[1]); });
    method('quadraticCurveTo', 4, function (shape, m, n) { shape.quad(m, n[0], n[1], n[2], n[3]); });
    method('bezierCurveTo', 6, function (shape, m, n) { shape.cubic(m, n[0], n[1], n[2], n[3], n[4], n[5]); });
    method('arcTo', 5, function (shape, m, n) { radius(n[4]); shape.arcTo(m, n[0], n[1], n[2], n[3], n[4]); });
    method('rect', 4, function (shape, m, n) { shape.box(m, n[0], n[1], n[2], n[3]); shape.move(m, n[0], n[1]); });
    method('roundRect', 4, function (shape, m, n) { shape.round(m, n[0], n[1], n[2], n[3], n[4]); });
    method('arc', 5, function (shape, m, n) { radius(n[2]); shape.ellipse(m, n[0], n[1], n[2], n[2], 0, n[3], n[4], !!n[5]); });
    method('ellipse', 7, function (shape, m, n) { radius(n[2]); radius(n[3]); shape.ellipse(m, n[0], n[1], n[2], n[3], n[4], n[5], n[6], !!n[7]); });
  }

  var UNIT = [1, 0, 0, 1, 0, 0];
  var shapes = new WeakMap();
  class Path2D {
    constructor(from) {
      var shape = new Shape();
      if (from !== undefined && shapes.has(from)) shape.add(shapes.get(from), UNIT);
      else if (from !== undefined) shape = fromData(from);
      shapes.set(this, shape);
    }
    addPath(path, transform) {
      if (!shapes.has(path)) throw new TypeError("Failed to execute 'addPath' on 'Path2D': parameter 1 is not of type 'Path2D'.");
      var m = matrixOf(transform);
      if (m.every(finite)) shapes.get(this).add(shapes.get(path), m);
    }
  }
  pathMethods(Path2D.prototype, function (path) { return shapes.get(path); }, function () { return UNIT; });
  expose('Path2D', Path2D);

  // ---- Colours, gradients and patterns ---------------------------------------------

  var known = new Map();
  // A colour as numbers from 0 to 1.
  function rgba(text) {
    var got = known.get(text);
    if (got) return got;
    var n = /^#(..)(..)(..)$/.exec(text);
    if (n) got = [parseInt(n[1], 16) / 255, parseInt(n[2], 16) / 255, parseInt(n[3], 16) / 255, 1];
    else {
      n = text.slice(text.indexOf('(') + 1).split(',').map(parseFloat);
      got = [n[0] / 255, n[1] / 255, n[2] / 255, n[3]];
    }
    if (known.size > 500) known.clear();
    known.set(text, got);
    return got;
  }
  var inks = new WeakMap();
  function CanvasGradient(token, head) {
    if (token !== made) illegal();
    inks.set(this, { head: head, stops: [], list: null });
  }
  put(CanvasGradient.prototype, 'addColorStop', function addColorStop(offset, color) {
    var at = Number(offset);
    if (!finite(at)) throw new TypeError("Failed to execute 'addColorStop' on 'CanvasGradient': The provided double value is non-finite.");
    if (!(at >= 0 && at <= 1)) throw fail('IndexSizeError', 'The value provided (' + at + ') is outside the range (0.0, 1.0).');
    var parsed = colour(String(color));
    if (parsed === null) throw fail('SyntaxError', "The value provided ('" + color + "') could not be parsed as a color.");
    var ink = inks.get(this), i = ink.stops.length;
    while (i > 0 && ink.stops[i - 1][0] > at) i--;
    ink.stops.splice(i, 0, [at].concat(rgba(parsed)));
    ink.list = null;
  });
  expose('CanvasGradient', CanvasGradient);
  function CanvasPattern(token, it, across, down) {
    if (token !== made) illegal();
    inks.set(this, { picture: it, across: across, down: down, matrix: UNIT, list: null });
  }
  put(CanvasPattern.prototype, 'setTransform', function setTransform(transform) {
    var m = matrixOf(transform), ink = inks.get(this);
    if (m.every(finite)) { ink.matrix = m; ink.list = null; }
  });
  expose('CanvasPattern', CanvasPattern);
  function listOf(style) {
    var ink;
    if (typeof style === 'string') {
      ink = known.get(style);
      if (!ink) ink = rgba(style);
      if (!ink.list) ink.list = new FloatList([0].concat(ink));
      return ink.list;
    }
    ink = inks.get(style);
    if (!ink.list) {
      if (ink.picture) {
        ink.list = new FloatList([4, 0, ink.across ? 1 : 0, ink.down ? 1 : 0].concat(ink.matrix));
        new WordList(ink.list.buffer)[1] = ink.picture.id;
      } else ink.list = new FloatList(ink.stops.reduce(function (all, stop) { return all.concat(stop); }, ink.head.slice()));
    }
    // A gradient without a stop paints nothing.
    return ink.picture || ink.stops.length ? ink.list : null;
  }

  // ---- Pictures to draw ------------------------------------------------------------

  var pictures = new WeakMap();
  // The bitmap of what a page draws: null when it has not come yet or there is nothing in it.
  function pictureOf(image, what) {
    var it = bitmaps.get(image);
    if (it) {
      if (it.closed) throw fail('InvalidStateError', 'The image source is detached.');
      if (!it.width || !it.height) { if (image instanceof ImageBitmap) return null; throw fail('InvalidStateError', 'The image argument is a canvas element with a width or height of 0.'); }
      return it;
    }
    var name = image && image.localName;
    if (name === 'canvas') return pictureOf((bitmapOf(image), image), what);
    if (name === 'video') return null;
    if (name !== 'img' && name !== 'image') throw new TypeError("Failed to execute '" + what + "' on 'CanvasRenderingContext2D': The provided value is not of type '(CSSImageValue or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or OffscreenCanvas or SVGImageElement or VideoFrame)'.");
    var key = image.getAttribute('srcset') + '\n' + (image.getAttribute('src') || image.getAttribute('href'));
    var had = pictures.get(image);
    if (had && had.key === key) return had.it;
    if (!source) return null;
    var got = source('picture', image.__celeris_node());
    if (!got) {
      if (image.__celerisFailed) throw fail('InvalidStateError', "The HTMLImageElement provided is in the 'broken' state.");
      return null;
    }
    got = got.split(',').map(Number);
    it = { id: got[0], width: got[1], height: got[2] };
    if (gone) gone.register(it, it.id);
    pictures.set(image, { key: key, it: it });
    return it;
  }

  // ---- The context -----------------------------------------------------------------

  var MIXES = ['source-over', 'source-in', 'source-out', 'source-atop', 'destination-over', 'destination-in', 'destination-out', 'destination-atop', 'lighter',
    'copy', 'xor', 'multiply', 'screen', 'overlay', 'darken', 'lighten', 'color-dodge', 'color-burn', 'hard-light', 'soft-light', 'difference', 'exclusion', 'hue',
    'saturation', 'color', 'luminosity'];
  var CHOICES = {
    lineCap: ['butt', 'round', 'square'], lineJoin: ['miter', 'round', 'bevel'], globalCompositeOperation: MIXES,
    textAlign: ['start', 'end', 'left', 'right', 'center'], textBaseline: ['alphabetic', 'top', 'hanging', 'middle', 'ideographic', 'bottom'],
    direction: ['inherit', 'ltr', 'rtl'], fontKerning: ['auto', 'normal', 'none'], imageSmoothingQuality: ['low', 'medium', 'high'],
    fontStretch: ['normal', 'ultra-condensed', 'extra-condensed', 'condensed', 'semi-condensed', 'semi-expanded', 'expanded', 'extra-expanded', 'ultra-expanded'],
    fontVariantCaps: ['normal', 'small-caps', 'all-small-caps', 'petite-caps', 'all-petite-caps', 'unicase', 'titling-caps'],
    textRendering: ['auto', 'optimizeSpeed', 'optimizeLegibility', 'geometricPrecision'], filter: ['none']
  };
  // What a drawing call needs to know of these is in `look`.
  var LOOKS = { lineWidth: 1, miterLimit: 1, lineDashOffset: 1, lineCap: 1, lineJoin: 1, shadowBlur: 1, shadowOffsetX: 1, shadowOffsetY: 1, shadowColor: 1,
    globalAlpha: 1, globalCompositeOperation: 1, imageSmoothingEnabled: 1 };
  function fresh() {
    return { fillStyle: '#000000', strokeStyle: '#000000', lineWidth: 1, globalAlpha: 1, font: '10px sans-serif', textAlign: 'start',
      textBaseline: 'alphabetic', lineCap: 'butt', lineJoin: 'miter', miterLimit: 10, globalCompositeOperation: 'source-over', shadowBlur: 0,
      shadowColor: 'rgba(0, 0, 0, 0)', shadowOffsetX: 0, shadowOffsetY: 0, direction: 'inherit', imageSmoothingEnabled: true,
      imageSmoothingQuality: 'low', lineDashOffset: 0, filter: 'none', fontKerning: 'auto', fontStretch: 'normal', fontVariantCaps: 'normal',
      textRendering: 'auto', letterSpacing: '0px', wordSpacing: '0px', matrix: UNIT, dash: [], face: null, look: null };
  }
  function lookOf(state) {
    if (!state.look) {
      state.look = new FloatList(state.matrix.concat([state.globalAlpha, state.shadowBlur, state.shadowOffsetX, state.shadowOffsetY, state.lineWidth,
        state.miterLimit, state.lineDashOffset, CHOICES.lineCap.indexOf(state.lineCap), CHOICES.lineJoin.indexOf(state.lineJoin),
        state.imageSmoothingEnabled ? 1 : 0, MIXES.indexOf(state.globalCompositeOperation)], rgba(state.shadowColor), state.dash));
    }
    return state.look;
  }
  function setMatrix(it, m) { it.state.matrix = m; it.state.look = null; }

  var contexts = new WeakMap();
  function its(context) {
    var it = contexts.get(context);
    if (!it) throw new TypeError('Illegal invocation');
    return it;
  }
  function attach(context, canvas, box, options) {
    var it = { canvas: canvas, box: box, state: fresh(), stack: [], shape: new Shape(), options: options || {} };
    contexts.set(context, it);
    box.context = { __clear: function () { it.state = fresh(); it.stack = []; it.shape = new Shape(); } };
    read(context, 'canvas', function () { return canvas; });
  }
  function CanvasRenderingContext2D(token, canvas, box, options) {
    if (token !== made) illegal();
    attach(this, canvas, box, options);
  }
  function OffscreenCanvasRenderingContext2D(token, canvas, box, options) {
    if (token !== made) illegal();
    attach(this, canvas, box, options);
  }

  function parseFont(text) {
    var parts = /^\s*((?:(?:normal|italic|oblique|bold|bolder|lighter|small-caps|[1-9]\d{0,2}|1000|(?:ultra-|extra-|semi-)?(?:condensed|expanded))\s+)*)((?:\d*\.)?\d+)(px|pt|pc|in|cm|mm|q|em|rem|%)(?:\s*\/\s*[\w.%]+)?\s+(\S.*?)\s*$/i.exec(text);
    if (!parts) return null;
    var size = parts[2] * { px: 1, pt: 4 / 3, pc: 16, 'in': 96, cm: 96 / 2.54, mm: 96 / 25.4, q: 96 / 101.6, em: 10, rem: 16, '%': 0.1 }[parts[3].toLowerCase()];
    var weight = /(?:^|\s)(bold|bolder|lighter|[1-9]\d{0,3})(?=\s|$)/i.exec(parts[1]);
    weight = !weight ? 400 : /^bold/i.test(weight[1]) ? 700 : /lighter/i.test(weight[1]) ? 100 : Number(weight[1]);
    var italic = /italic|oblique/i.test(parts[1]), caps = /small-caps/i.test(parts[1]);
    var text2 = (italic ? 'italic ' : '') + (caps ? 'small-caps ' : '') + (weight === 400 ? '' : weight === 700 ? 'bold ' : weight + ' ') + Math.round(size * 1000) / 1000 + 'px ' + parts[4];
    return { text: text2, size: size, weight: weight, italic: italic, families: parts[4] };
  }

  var proto = CanvasRenderingContext2D.prototype;
  function state(name, take) {
    read(proto, name, function () { return its(this).state[name]; }, function (value) {
      var it = its(this).state, got = take(value);
      if (got === undefined) return;
      it[name] = got;
      if (LOOKS[name]) it.look = null;
    });
  }
  ['fillStyle', 'strokeStyle'].forEach(function (name) {
    state(name, function (value) {
      if (typeof value === 'object' && value !== null && inks.has(value)) return value;
      var parsed = colour(String(value));
      return parsed === null ? undefined : parsed;
    });
  });
  state('shadowColor', function (value) { var parsed = colour(String(value)); return parsed === null ? undefined : parsed; });
  ['lineWidth', 'miterLimit'].forEach(function (name) { state(name, function (value) { var n = Number(value); return finite(n) && n > 0 ? n : undefined; }); });
  state('shadowBlur', function (value) { var n = Number(value); return finite(n) && n >= 0 ? n : undefined; });
  state('globalAlpha', function (value) { var n = Number(value); return n >= 0 && n <= 1 ? n : undefined; });
  ['shadowOffsetX', 'shadowOffsetY', 'lineDashOffset'].forEach(function (name) { state(name, function (value) { var n = Number(value); return finite(n) ? n : undefined; }); });
  Object.keys(CHOICES).forEach(function (name) { state(name, function (value) { value = String(value); return CHOICES[name].indexOf(value) >= 0 ? value : undefined; }); });
  state('imageSmoothingEnabled', function (value) { return !!value; });
  ['letterSpacing', 'wordSpacing'].forEach(function (name) {
    state(name, function (value) { value = String(value).trim(); return /^[-+]?(\d*\.)?\d+(px|em|rem|pt)$/.test(value) ? value : undefined; });
  });
  read(proto, 'font', function () { return its(this).state.font; }, function (value) {
    var it = its(this).state, face = parseFont(String(value));
    if (face) { it.font = face.text; it.face = face; }
  });

  function on(name, act) { put(proto, name, act); }
  on('save', function save() {
    var it = its(this), copy = Object.assign({}, it.state);
    it.stack.push(copy);
    draw('save', it.box.id);
  });
  on('restore', function restore() {
    var it = its(this);
    if (!it.stack.length) return;
    it.state = it.stack.pop();
    draw('restore', it.box.id);
  });
  on('reset', function reset() { var box = its(this).box; resize(box, box.width, box.height); });
  on('isContextLost', function isContextLost() { return false; });
  on('getContextAttributes', function getContextAttributes() {
    var o = its(this).options;
    return { alpha: true, colorSpace: 'srgb', desynchronized: false, willReadFrequently: !!o.willReadFrequently };
  });
  on('transform', function transform(a, b, c, d, e, f) {
    var m = [a, b, c, d, e, f].map(Number), it = its(this);
    if (m.every(finite)) setMatrix(it, multiply(it.state.matrix, m));
  });
  on('setTransform', function setTransform(a, b, c, d, e, f) {
    var m = arguments.length < 2 ? matrixOf(a) : [a, b, c, d, e, f].map(Number);
    if (m.every(finite)) setMatrix(its(this), m);
  });
  on('resetTransform', function resetTransform() { setMatrix(its(this), UNIT); });
  on('getTransform', function getTransform() { return matrixObject(its(this).state.matrix); });
  on('translate', function translate(x, y) {
    x = Number(x); y = Number(y);
    var it = its(this), m = it.state.matrix;
    if (finite(x) && finite(y)) setMatrix(it, [m[0], m[1], m[2], m[3], m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]);
  });
  on('scale', function scale(x, y) {
    x = Number(x); y = Number(y);
    var it = its(this), m = it.state.matrix;
    if (finite(x) && finite(y)) setMatrix(it, [m[0] * x, m[1] * x, m[2] * y, m[3] * y, m[4], m[5]]);
  });
  on('rotate', function rotate(angle) {
    angle = Number(angle);
    var it = its(this), c = Math.cos(angle), s = Math.sin(angle);
    if (finite(angle)) setMatrix(it, multiply(it.state.matrix, [c, s, -s, c, 0, 0]));
  });
  on('setLineDash', function setLineDash(segments) {
    var list = Array.from(segments, Number), it = its(this).state;
    if (list.some(function (n) { return !finite(n) || n < 0; })) return;
    it.dash = list.length % 2 ? list.concat(list) : list;
    it.look = null;
  });
  on('getLineDash', function getLineDash() { return its(this).state.dash.slice(); });

  pathMethods(proto, function (context) { return its(context).shape; }, function (context) { return its(context).state.matrix; });
  on('beginPath', function beginPath() { its(this).shape = new Shape(); });
  // The shape and the rule of `fill([path], [rule])` and its like.
  function shapeOf(it, args) {
    var path = shapes.get(args[0]);
    if (!path && typeof args[0] === 'object' && args[0] !== null) throw new TypeError("parameter 1 is not of type 'Path2D'.");
    var rule = args[path ? 1 : 0];
    if (rule !== undefined && rule !== 'nonzero' && rule !== 'evenodd') throw new TypeError("The provided value '" + rule + "' is not a valid enum value of type CanvasFillRule.");
    // A Path2D is placed by the matrix of now.
    return { list: (path || it.shape).list, odd: rule === 'evenodd', user: !!path };
  }
  function paint(it, how, list, style, odd, user) {
    var ink = listOf(it.state[style]);
    if (ink && list.length) draw(how, it.box.id, list, ink, lookOf(it.state), odd ? 1 : 0, user ? 1 : 0);
  }
  on('fill', function fill() { var it = its(this), shape = shapeOf(it, arguments); paint(it, 'fill', shape.list, 'fillStyle', shape.odd, shape.user); });
  on('stroke', function stroke(path) { var it = its(this), shape = shapeOf(it, path === undefined ? [] : [path]); paint(it, 'stroke', shape.list, 'strokeStyle', false, shape.user); });
  on('clip', function clip() {
    var it = its(this), shape = shapeOf(it, arguments), list = shape.list;
    if (shape.user) { var moved = new Shape(); moved.add(shapes.get(arguments[0]), it.state.matrix); list = moved.list; }
    draw('clip', it.box.id, list, null, null, shape.odd ? 1 : 0);
  });
  function box(x, y, w, h) { return [0, x, y, 1, x + w, y, 1, x + w, y + h, 1, x, y + h, 4]; }
  function four(args) {
    if (args.length < 4) throw new TypeError('4 arguments required, but only ' + args.length + ' present.');
    var n = [Number(args[0]), Number(args[1]), Number(args[2]), Number(args[3])];
    return finite(n[0]) && finite(n[1]) && finite(n[2]) && finite(n[3]) ? n : null;
  }
  on('fillRect', function fillRect(x, y, w, h) { var n = four(arguments); if (n && n[2] && n[3]) paint(its(this), 'fill', box(n[0], n[1], n[2], n[3]), 'fillStyle', false, true); });
  on('strokeRect', function strokeRect(x, y, w, h) {
    var n = four(arguments);
    if (n && (n[2] || n[3])) paint(its(this), 'stroke', n[2] && n[3] ? box(n[0], n[1], n[2], n[3]) : [0, n[0], n[1], 1, n[0] + n[2], n[1] + n[3]], 'strokeStyle', false, true);
  });
  on('clearRect', function clearRect(x, y, w, h) { var it = its(this), n = four(arguments); if (n) draw('clear', it.box.id, n, null, lookOf(it.state)); });
  on('isPointInPath', function isPointInPath() {
    var it = its(this), args = Array.prototype.slice.call(arguments), path = shapes.get(args[0]), at = path ? 1 : 0;
    var shape = shapeOf(it, path ? [path && args[0], args[3]] : [args[2]]), x = Number(args[at]), y = Number(args[at + 1]), list = shape.list;
    if (path) { var moved = new Shape(); moved.add(path, it.state.matrix); list = moved.list; }
    return finite(x) && finite(y) && draw('hit', it.box.id, list, null, null, shape.odd ? 1 : 0, 0, x, y);
  });
  on('isPointInStroke', function isPointInStroke() {
    var it = its(this), args = arguments, path = shapes.get(args[0]), at = path ? 1 : 0, moved = new Shape();
    if (path) moved.add(path, it.state.matrix); else moved = it.shape;
    var x = Number(args[at]), y = Number(args[at + 1]);
    return finite(x) && finite(y) && draw('hitline', it.box.id, moved.list, null, lookOf(it.state), 0, 0, x, y);
  });
  on('drawFocusIfNeeded', function drawFocusIfNeeded() {});

  on('createLinearGradient', function createLinearGradient(x0, y0, x1, y1) {
    var n = four(arguments);
    if (!n) throw new TypeError("Failed to execute 'createLinearGradient' on 'CanvasRenderingContext2D': The provided double value is non-finite.");
    return new CanvasGradient(made, [1, n[0], n[1], 0, n[2], n[3], 0]);
  });
  on('createRadialGradient', function createRadialGradient(x0, y0, r0, x1, y1, r1) {
    var n = [x0, y0, r0, x1, y1, r1].map(Number);
    if (!n.every(finite)) throw new TypeError("Failed to execute 'createRadialGradient' on 'CanvasRenderingContext2D': The provided double value is non-finite.");
    if (n[2] < 0 || n[5] < 0) throw fail('IndexSizeError', 'The radius provided is less than 0.');
    return new CanvasGradient(made, [2].concat(n));
  });
  on('createConicGradient', function createConicGradient(angle, x, y) {
    var n = [x, y, angle].map(Number);
    if (!n.every(finite)) throw new TypeError("Failed to execute 'createConicGradient' on 'CanvasRenderingContext2D': The provided double value is non-finite.");
    return new CanvasGradient(made, [3].concat(n, [0, 0, 0]));
  });
  on('createPattern', function createPattern(image, repetition) {
    repetition = repetition === null || repetition === '' ? 'repeat' : String(repetition);
    var at = ['repeat', 'repeat-x', 'repeat-y', 'no-repeat'].indexOf(repetition);
    if (at < 0) throw fail('SyntaxError', "The provided type ('" + repetition + "') is not one of 'repeat', 'no-repeat', 'repeat-x', or 'repeat-y'.");
    var from = pictureOf(image, 'createPattern');
    if (!from) return null;
    // A pattern keeps what the picture was when it was made.
    var it = { id: draw('copy', from.id), width: from.width, height: from.height };
    if (gone && it.id) gone.register(it, it.id);
    return new CanvasPattern(made, it, at < 2, at === 0 || at === 2);
  });

  on('drawImage', function drawImage(image) {
    var count = arguments.length;
    if (count !== 3 && count !== 5 && count !== 9) throw new TypeError("Failed to execute 'drawImage' on 'CanvasRenderingContext2D': Valid arities are: [3, 5, 9], but " + count + ' arguments provided.');
    var it = its(this), from = pictureOf(image, 'drawImage');
    if (!from) return;
    var n = Array.prototype.slice.call(arguments, 1).map(Number);
    if (!n.every(finite)) return;
    if (count === 3) n = [0, 0, from.width, from.height, n[0], n[1], from.width, from.height];
    else if (count === 5) n = [0, 0, from.width, from.height].concat(n);
    draw('draw', it.box.id, n, null, lookOf(it.state), from.id);
  });

  // ---- Text ------------------------------------------------------------------------

  var measured = new Map();
  function spacing(it, face) {
    var n = /^(.*?)(px|em|rem|pt)$/.exec(it.letterSpacing);
    return n[1] * { px: 1, em: face.size, rem: 16, pt: 4 / 3 }[n[2]];
  }
  function clean(text) { return String(text).replace(/[\t\n\f\r]/g, ' '); }
  function measure(it, text) {
    var face = it.face || (it.face = parseFont(it.font)), room = spacing(it, face), key = it.font + '\n' + room + '\n' + text;
    var got = measured.get(key);
    if (got) return got;
    got = source ? source('measure', text, face.size, face.weight, face.italic, face.families, room).split(',').map(Number)
      : [text.length * face.size * 0.5, face.size * 0.8, face.size * 0.2, 0, 0, 0, 0];
    if (measured.size > 1000) measured.clear();
    measured.set(key, got);
    return got;
  }
  // A page's font that has come may give text another width.
  var told = window.__celeris_fonts_told;
  if (told) window.__celeris_fonts_told = function () { measured.clear(); told(); };
  function shiftX(it, width) {
    var align = it.textAlign, rtl = it.direction === 'rtl';
    if (align === 'center') return width / 2;
    return align === 'right' || align === (rtl ? 'start' : 'end') ? width : 0;
  }
  function shiftY(it, got) {
    return { alphabetic: 0, top: got[1], hanging: got[1] * 0.8, middle: (got[1] - got[2]) / 2, ideographic: -got[2], bottom: -got[2] }[it.textBaseline];
  }
  function write(context, how, style, args) {
    var it = its(context), text = clean(args[0]), x = Number(args[1]), y = Number(args[2]), most = args[3] === undefined ? Infinity : Number(args[3]);
    if (args.length < 3) throw new TypeError('3 arguments required, but only ' + args.length + ' present.');
    if (!source || !finite(x) || !finite(y) || !(most > 0) || !text.trim()) return;
    var got = measure(it.state, text), face = it.state.face, squeeze = got[0] > most ? most / got[0] : 1;
    var dx = x - shiftX(it.state, got[0]) * squeeze, dy = y + shiftY(it.state, got);
    var list = source('outline', text, face.size, face.weight, face.italic, face.families, spacing(it.state, face), squeeze, dx, dy);
    if (list && list.length) paint(it, how, new FloatList(list.buffer), style, false, true);
  }
  on('fillText', function fillText(text, x, y, maxWidth) { write(this, 'fill', 'fillStyle', arguments); });
  on('strokeText', function strokeText(text, x, y, maxWidth) { write(this, 'stroke', 'strokeStyle', arguments); });
  var TextMetrics = window.TextMetrics;
  if (typeof TextMetrics !== 'function') { TextMetrics = function TextMetrics() { illegal(); }; }
  expose('TextMetrics', TextMetrics);
  on('measureText', function measureText(text) {
    var it = its(this).state, got = measure(it, clean(text)), left = shiftX(it, got[0]), down = shiftY(it, got);
    var metrics = Object.create(TextMetrics.prototype);
    return Object.assign(metrics, { width: got[0], actualBoundingBoxLeft: left - got[3], actualBoundingBoxRight: got[5] - left,
      actualBoundingBoxAscent: -got[4] - down, actualBoundingBoxDescent: got[6] + down, fontBoundingBoxAscent: got[1] - down, fontBoundingBoxDescent: got[2] + down,
      emHeightAscent: got[1] - down, emHeightDescent: got[2] + down, hangingBaseline: got[1] * 0.8 - down, alphabeticBaseline: -down || 0, ideographicBaseline: -got[2] - down });
  });

  // ---- Pixels ----------------------------------------------------------------------

  function whole(value, name) {
    var n = Number(value);
    if (!finite(n)) throw new TypeError('Value is not of type long.');
    n = Math.trunc(n);
    if (!n && name) throw fail('IndexSizeError', 'The source ' + name + ' is 0.');
    return n;
  }
  function ImageData(data, width, height) {
    if (!new.target) throw new TypeError("Class constructor ImageData cannot be invoked without 'new'");
    if (data !== null && typeof data === 'object') {
      if (!(data instanceof Clamped)) throw new TypeError("Failed to construct 'ImageData': parameter 1 is not of type 'Uint8ClampedArray'.");
      width = whole(width, 'width');
      if (!data.length || data.length % 4) throw fail('InvalidStateError', 'The input data length is not a multiple of 4.');
      if (data.length / 4 % width) throw fail('IndexSizeError', 'The input data length is not a multiple of (4 * width).');
      if (height !== undefined && whole(height, 'height') !== data.length / 4 / width) throw fail('IndexSizeError', 'The input data length is not equal to (4 * width * height).');
      height = data.length / 4 / width;
    } else {
      height = abs(whole(width, 'height'));
      width = abs(whole(data, 'width'));
      if (width * height * 4 > 1073741824) throw new RangeError('Out of memory at ImageData creation');
      data = new Clamped(width * height * 4);
    }
    var fixed = { data: data, width: width, height: height, colorSpace: 'srgb' };
    for (var name in fixed) Object.defineProperty(this, name, { value: fixed[name], enumerable: true, configurable: true });
  }
  expose('ImageData', ImageData);
  on('createImageData', function createImageData(w, h) {
    return w instanceof ImageData ? new ImageData(w.width, w.height) : new ImageData(abs(whole(w, 'width')), abs(whole(h, 'height')));
  });
  function locked(what) { return fail('SecurityError', "Failed to execute '" + what + "': The canvas has been tainted by cross-origin data."); }
  on('getImageData', function getImageData(x, y, w, h) {
    x = whole(x); y = whole(y); w = whole(w, 'width'); h = whole(h, 'height');
    if (w < 0) { x += w; w = -w; }
    if (h < 0) { y += h; h = -h; }
    if (w * h * 4 > 268435456) throw new RangeError('Out of memory at ImageData creation');
    var it = its(this), bytes = draw('get', it.box.id, null, null, null, x, y, w, h);
    if (!bytes) {
      if (it.box.id) throw locked('getImageData');
      return new ImageData(w, h);
    }
    return new ImageData(new Clamped(bytes.buffer), w, h);
  });
  on('putImageData', function putImageData(image, x, y, dx, dy, dw, dh) {
    if (!(image instanceof ImageData)) throw new TypeError("Failed to execute 'putImageData' on 'CanvasRenderingContext2D': parameter 1 is not of type 'ImageData'.");
    var part = arguments.length > 3 ? [whole(dx), whole(dy), whole(dw), whole(dh)] : [0, 0, image.width, image.height];
    if (part[2] < 0) { part[0] += part[2]; part[2] = -part[2]; }
    if (part[3] < 0) { part[1] += part[3]; part[3] = -part[3]; }
    draw('put', its(this).box.id, image.data, new FloatList([image.width, image.height, whole(x), whole(y)].concat(part)));
  });
  expose('CanvasRenderingContext2D', CanvasRenderingContext2D);
  Object.getOwnPropertyNames(proto).forEach(function (name) {
    if (name !== 'constructor' && name !== 'drawFocusIfNeeded' && name !== 'getContextAttributes') Object.defineProperty(OffscreenCanvasRenderingContext2D.prototype, name, Object.getOwnPropertyDescriptor(proto, name));
  });
  expose('OffscreenCanvasRenderingContext2D', OffscreenCanvasRenderingContext2D);

  // The file of a bitmap. Every type asked for but PNG is answered with PNG, as the standard has it.
  function encode(it, what) {
    var bytes = draw('png', it.id);
    if (!bytes && it.id && !draw('readable', it.id)) throw locked(what);
    return bytes || null;
  }

  // ---- ImageBitmap -----------------------------------------------------------------

  function ImageBitmap(token, width, height, id) {
    if (token !== made) illegal();
    bitmap(this, width, height, id);
  }
  function dimension(name) { return function () { var it = bitmaps.get(this); return it.closed ? 0 : it[name]; }; }
  read(ImageBitmap.prototype, 'width', dimension('width'));
  read(ImageBitmap.prototype, 'height', dimension('height'));
  put(ImageBitmap.prototype, 'close', function close() { var it = bitmaps.get(this); if (!it.closed) { it.closed = true; draw('free', it.id); } });
  expose('ImageBitmap', ImageBitmap);
  // A canvas to work on that no page sees.
  function scratch(width, height) {
    var canvas = new OffscreenCanvas(width, height);
    return { context: canvas.getContext('2d'), take: function () { return canvas.transferToImageBitmap(); } };
  }
  put(window, 'createImageBitmap', function createImageBitmap(image, sx, sy, sw, sh) {
    var args = arguments, options = args.length === 2 ? sx : args[5];
    return new Promise(function (resolve) {
      var from;
      if (typeof Blob === 'function' && image instanceof Blob) {
        var id = draw('decode', 0, image.__bytes);
        var dims = id ? draw('sides', id) : 0;
        if (!id) throw fail('InvalidStateError', 'The source image could not be decoded.');
        from = new ImageBitmap(made, dims[0] | dims[1] << 8 | dims[2] << 16, dims[4] | dims[5] << 8 | dims[6] << 16, id);
      } else if (image instanceof ImageData) {
        var whole = scratch(image.width, image.height);
        whole.context.putImageData(image, 0, 0);
        from = whole.take();
      } else from = image;
      var it = pictureOf(from, 'createImageBitmap');
      if (!it) throw fail('InvalidStateError', 'The source image is not ready.');
      var part = args.length >= 5 ? [sx, sy, sw, sh].map(Number) : [0, 0, it.width, it.height];
      if (!part[2] || !part[3]) throw new RangeError('The crop rect width or height is 0.');
      if (part[2] < 0) { part[0] += part[2]; part[2] = -part[2]; }
      if (part[3] < 0) { part[1] += part[3]; part[3] = -part[3]; }
      var wide = options && options.resizeWidth, high = options && options.resizeHeight;
      wide = wide || (high ? Math.ceil(part[2] * high / part[3]) : part[2]);
      high = high || Math.ceil(part[3] * wide / part[2]);
      var out = scratch(wide, high);
      if (options && options.imageOrientation === 'flipY') out.context.setTransform(1, 0, 0, -1, 0, high);
      out.context.drawImage(from, part[0], part[1], part[2], part[3], 0, 0, wide, high);
      resolve(out.take());
    });
  });

  // ---- The canvases ----------------------------------------------------------------

  function ImageBitmapRenderingContext(token, canvas, box) {
    if (token !== made) illegal();
    read(this, 'canvas', function () { return canvas; });
    bitmaps.set(this, box);
  }
  put(ImageBitmapRenderingContext.prototype, 'transferFromImageBitmap', function transferFromImageBitmap(image) {
    var box = bitmaps.get(this), it = image && bitmaps.get(image);
    draw('size', box.id, null, null, null, it ? it.width : box.width, it ? it.height : box.height);
    if (!it) return;
    var plain = fresh();
    draw('draw', box.id, new FloatList([0, 0, it.width, it.height, 0, 0, it.width, it.height]), null, lookOf(plain), it.id);
    image.close();
  });
  expose('ImageBitmapRenderingContext', ImageBitmapRenderingContext);

  function contextOf(canvas, box, kind, options, Context) {
    kind = String(kind);
    if (kind !== '2d' && kind !== 'bitmaprenderer') return null;
    if (!box.made) {
      box.made = kind;
      box.api = kind === '2d' ? new Context(made, canvas, box, options) : new ImageBitmapRenderingContext(made, canvas, box);
    }
    return box.made === kind ? box.api : null;
  }

  class OffscreenCanvas extends EventTarget {
    constructor(width, height) {
      super();
      if (arguments.length < 2) throw new TypeError("Failed to construct 'OffscreenCanvas': 2 arguments required, but only " + arguments.length + ' present.');
      bitmap(this, size(width, 0), size(height, 0));
    }
    get width() { return bitmaps.get(this).width; }
    set width(value) { var it = bitmaps.get(this); resize(it, size(value, 0), it.height); }
    get height() { return bitmaps.get(this).height; }
    set height(value) { var it = bitmaps.get(this); resize(it, it.width, size(value, 0)); }
    getContext(kind, options) { return contextOf(this, bitmaps.get(this), kind, options, OffscreenCanvasRenderingContext2D); }
    convertToBlob() {
      var it = bitmaps.get(this);
      return new Promise(function (resolve) {
        var bytes = encode(it, 'convertToBlob');
        if (!bytes) throw fail('IndexSizeError', 'The size of the OffscreenCanvas is zero.');
        resolve(new Blob([bytes], { type: 'image/png' }));
      });
    }
    transferToImageBitmap() {
      var it = bitmaps.get(this);
      if (!it.made) throw fail('InvalidStateError', 'Cannot transfer an ImageBitmap from an OffscreenCanvas with no context');
      var out = new ImageBitmap(made, it.width, it.height, draw('copy', it.id));
      draw('wipe', it.id);
      return out;
    }
  }
  expose('OffscreenCanvas', OffscreenCanvas);

  var element = window.HTMLCanvasElement && HTMLCanvasElement.prototype;
  if (!element || typeof document === 'undefined' || !source) return;
  put(element, 'getContext', function getContext(kind, options) { return contextOf(this, bitmapOf(this), kind, options, CanvasRenderingContext2D); });
  put(element, 'toDataURL', function toDataURL() {
    var bytes = encode(bitmapOf(this), 'toDataURL');
    return bytes ? 'data:image/png;base64,' + base64(bytes) : 'data:,';
  });
  put(element, 'toBlob', function toBlob(callback) {
    if (typeof callback !== 'function') throw new TypeError("Failed to execute 'toBlob' on 'HTMLCanvasElement': parameter 1 is not of type 'Function'.");
    var bytes = encode(bitmapOf(this), 'toBlob');
    setTimeout(function () { callback(bytes ? new Blob([bytes], { type: 'image/png' }) : null); }, 0);
  });
  // Naming a side again, even the same one, clears the canvas.
  var set = element.setAttribute, remove = element.removeAttribute;
  function changed(canvas, name) {
    if (!/^(width|height)$/i.test(name)) return;
    var it = bitmaps.get(canvas);
    if (it) resize(it, size(canvas.getAttribute('width'), 300), size(canvas.getAttribute('height'), 150));
  }
  Object.defineProperty(element, 'setAttribute', { configurable: true, writable: true, value: function setAttribute(name, value) { set.call(this, name, value); changed(this, name); } });
  Object.defineProperty(element, 'removeAttribute', { configurable: true, writable: true, value: function removeAttribute(name) { remove.call(this, name); changed(this, name); } });
  [['width', 300], ['height', 150]].forEach(function (side) {
    read(element, side[0], function () { return size(this.getAttribute(side[0]), side[1]); }, function (value) { this.setAttribute(side[0], String(size(Number(value) || 0, side[1]))); });
  });
})();
