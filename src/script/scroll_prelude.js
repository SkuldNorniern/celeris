// Scrolling of the document: window.scrollX/scrollY, scrollTo, scrollBy and
// scroll, and Element.scrollIntoView. The host keeps the offset (it is the
// embedder's to draw); `smooth` behavior moves at once, since frames are not
// animated yet.
(function () {
  function offset() {
    var parts = document.__celerisScroll(0, 0, 0).split(',');
    return { x: Number(parts[0]) || 0, y: Number(parts[1]) || 0 };
  }

  function toPosition(x, y) {
    if (x !== null && typeof x === 'object') {
      return { x: x.left, y: x.top, scroll: x.behavior };
    }
    return { x: x, y: y, scroll: 'auto' };
  }

  // Scrolls to an absolute offset; a missing or NaN coordinate keeps the current one.
  function scrollAbsolute(x, y) {
    var now = offset();
    var nx = x === undefined || x === null || isNaN(Number(x)) ? now.x : Number(x);
    var ny = y === undefined || y === null || isNaN(Number(y)) ? now.y : Number(y);
    document.__celerisScroll(1, nx, ny);
  }

  window.scrollTo = window.scroll = function (x, y) {
    var position = toPosition(x, y);
    scrollAbsolute(position.x, position.y);
  };
  window.scrollBy = function (x, y) {
    var position = toPosition(x, y);
    var dx = position.x === undefined || position.x === null ? 0 : Number(position.x);
    var dy = position.y === undefined || position.y === null ? 0 : Number(position.y);
    document.__celerisScroll(2, dx, dy);
  };

  Object.defineProperty(window, 'scrollX', { configurable: true, get: function () { return offset().x; } });
  Object.defineProperty(window, 'pageXOffset', { configurable: true, get: function () { return offset().x; } });
  Object.defineProperty(window, 'scrollY', { configurable: true, get: function () { return offset().y; } });
  Object.defineProperty(window, 'pageYOffset', { configurable: true, get: function () { return offset().y; } });

  // Brings the element into view: its top edge (block 'start', the default), its
  // middle ('center') or its bottom edge ('end') at the viewport's edge.
  window.Element.prototype.scrollIntoView = function (options) {
    var rect = this.getBoundingClientRect();
    var viewport = window.innerHeight || 800;
    var block = options && typeof options === 'object' && options.block ? options.block : 'start';
    var top = rect.top;
    if (block === 'center') top = rect.top - (viewport - rect.height) / 2;
    else if (block === 'end') top = rect.bottom - viewport;
    document.__celerisScroll(1, 0, top);
  };
})();
