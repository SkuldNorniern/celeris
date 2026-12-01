// The worker's global scope, run in a dedicated worker's engine before its
// script. Messages come in through `__celeris_worker_dispatch`; this file
// sends them out and loads imported scripts.
(function () {
  var clone = window.__celeris_clone;
  var listeners = [];
  var nativeAddEventListener = window.addEventListener;

  window.self = window;
  window.onmessage = null;
  window.postMessage = function (data) {
    __celeris_worker_self_post(clone.encode(data));
  };
  window.addEventListener = function (type, listener) {
    if (type === 'message') {
      listeners.push(listener);
      return;
    }
    if (typeof nativeAddEventListener === 'function') nativeAddEventListener.apply(window, arguments);
  };
  window.close = function () {
    __celeris_worker_close();
  };
  // Literal imports were run before the script (worker_host.rs), keyed by the
  // URL as written; other imports are fetched and evaluated here.
  window.__celeris_worker_loaded = {};
  window.importScripts = function () {
    for (var i = 0; i < arguments.length; i++) {
      var written = String(arguments[i]);
      if (window.__celeris_worker_loaded[written]) continue;
      var url = new URL(written, location.href).href;
      (0, eval)(__celeris_worker_fetch(url));
    }
  };
  window.__celeris_worker_dispatch = function (text) {
    var event = { type: 'message', data: clone.decode(text), origin: '', lastEventId: '', source: null, ports: [], target: window };
    if (typeof window.onmessage === 'function') window.onmessage(event);
    listeners.slice().forEach(function (listener) {
      if (typeof listener === 'function') listener.call(window, event);
    });
  };
})();
