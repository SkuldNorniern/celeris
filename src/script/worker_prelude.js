// `Worker` for the page: each one is a dedicated worker thread (worker_host.rs).
// Messages are structured-clone encoded (clone_prelude.js) and arrive as
// events when the page pumps.
(function () {
  var clone = window.__celeris_clone;
  var workers = {};

  function dispatch(target, type, event) {
    event.type = type;
    event.target = target;
    var handler = target['on' + type];
    if (typeof handler === 'function') handler.call(target, event);
    var listeners = target.__listeners[type] || [];
    listeners.slice().forEach(function (listener) {
      if (typeof listener === 'function') listener.call(target, event);
    });
  }

  window.Worker = function Worker(url) {
    if (arguments.length === 0) throw new TypeError("Failed to construct 'Worker': 1 argument required, but only 0 present.");
    var resolved = new URL(String(url), document.baseURI).href;
    this.onmessage = null;
    this.onerror = null;
    this.__listeners = { message: [], error: [] };
    this.__id = __celeris_worker_start(resolved);
    this.__terminated = false;
    workers[this.__id] = this;
  };

  window.Worker.prototype.postMessage = function (data) {
    if (this.__terminated) return;
    __celeris_worker_post(this.__id, clone.encode(data));
  };

  window.Worker.prototype.terminate = function () {
    if (this.__terminated) return;
    this.__terminated = true;
    __celeris_worker_terminate(this.__id);
    delete workers[this.__id];
  };

  window.Worker.prototype.addEventListener = function (type, listener) {
    if (this.__listeners[type]) this.__listeners[type].push(listener);
  };

  window.Worker.prototype.removeEventListener = function (type, listener) {
    if (!this.__listeners[type]) return;
    this.__listeners[type] = this.__listeners[type].filter(function (l) { return l !== listener; });
  };

  // Called by the pump when workers reported something.
  window.__celeris_worker_dispatch_events = function () {
    var reports = JSON.parse(__celeris_worker_poll());
    for (var i = 0; i < reports.length; i++) {
      var report = reports[i];
      var worker = workers[report.id];
      if (!worker) continue;
      if (report.type === 'message') {
        dispatch(worker, 'message', { data: clone.decode(report.data), origin: '', lastEventId: '', source: null, ports: [] });
      } else {
        dispatch(worker, 'error', { message: report.message, filename: '', lineno: 0, colno: 0, error: null });
      }
    }
  };
})();
