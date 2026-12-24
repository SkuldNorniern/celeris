// The Performance API: the clock, marks and measures, the navigation timing
// and PerformanceObserver. Loads of single resources are not recorded.
(function () {
  var started = Date.now();
  function now() { return Date.now() - started; }

  function type(name, base, members) {
    var ctor = function () { throw new TypeError('Illegal constructor'); };
    return install(ctor, name, base, members);
  }
  function install(ctor, name, base, members) {
    ctor.prototype = Object.create(base ? base.prototype : Object.prototype);
    Object.defineProperty(ctor.prototype, 'constructor', { value: ctor, writable: true, configurable: true });
    Object.defineProperty(ctor.prototype, Symbol.toStringTag, { value: name, configurable: true });
    Object.defineProperty(ctor, 'name', { value: name, configurable: true });
    for (var key in members) ctor.prototype[key] = members[key];
    window[name] = ctor;
    return ctor;
  }
  function getters(ctor, table) {
    Object.keys(table).forEach(function (key) {
      Object.defineProperty(ctor.prototype, key, { get: table[key], enumerable: true, configurable: true });
    });
  }
  // The interface's attributes are on its prototype, so JSON needs them spelled out.
  function plain() {
    var out = {};
    for (var key in this) if (typeof this[key] !== 'function') out[key] = this[key];
    return out;
  }

  // ---- entries ----------------------------------------------------------------

  var PerformanceEntry = type('PerformanceEntry', null, { toJSON: plain });
  function entry(ctor, name, kind, start, duration) {
    var made = Object.create(ctor.prototype);
    made.name = name;
    made.entryType = kind;
    made.startTime = start;
    made.duration = duration;
    return made;
  }
  function checkedTime(value) {
    var time = Number(value);
    if (time !== time || Math.abs(time) === Infinity) throw new TypeError('The provided double value is non-finite.');
    if (time < 0) throw new TypeError("'" + value + "' cannot have a negative time stamp.");
    return time;
  }
  function detailOf(options) {
    if (!options || options.detail === undefined || options.detail === null) return null;
    return window.structuredClone ? structuredClone(options.detail) : options.detail;
  }
  var PerformanceMark = install(function PerformanceMark(name, options) {
    if (!new.target) throw new TypeError("Failed to construct 'PerformanceMark': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
    if (arguments.length === 0) throw new TypeError("Failed to construct 'PerformanceMark': 1 argument required, but only 0 present.");
    var start = options && options.startTime !== undefined ? checkedTime(options.startTime) : now();
    var made = entry(PerformanceMark, String(name), 'mark', start, 0);
    made.detail = detailOf(options);
    return made;
  }, 'PerformanceMark', PerformanceEntry);
  var PerformanceMeasure = type('PerformanceMeasure', PerformanceEntry);
  var PerformanceResourceTiming = type('PerformanceResourceTiming', PerformanceEntry);
  var PerformanceNavigationTiming = type('PerformanceNavigationTiming', PerformanceResourceTiming);

  // ---- the navigation ---------------------------------------------------------

  // The document's script world starts once its response is there, so what comes before is 0.
  var reached = { domInteractive: 0, domContentLoadedEventStart: 0, domContentLoadedEventEnd: 0, domComplete: 0, loadEventStart: 0, loadEventEnd: 0 };
  var navigation = entry(PerformanceNavigationTiming, window.location ? location.href : '', 'navigation', 0, 0);
  navigation.initiatorType = 'navigation';
  navigation.nextHopProtocol = '';
  navigation.type = 'navigate';
  navigation.serverTiming = [];
  ['workerStart', 'redirectStart', 'redirectEnd', 'fetchStart', 'domainLookupStart', 'domainLookupEnd', 'connectStart',
    'connectEnd', 'secureConnectionStart', 'requestStart', 'responseStart', 'responseEnd', 'transferSize',
    'encodedBodySize', 'decodedBodySize', 'unloadEventStart', 'unloadEventEnd', 'redirectCount', 'activationStart'
  ].forEach(function (key) { navigation[key] = 0; });
  Object.keys(reached).forEach(function (key) {
    Object.defineProperty(navigation, key, { get: function () { return reached[key]; }, enumerable: true, configurable: true });
  });

  var PerformanceTiming = type('PerformanceTiming', null, { toJSON: plain });
  var table = {};
  ['navigationStart', 'fetchStart', 'domainLookupStart', 'domainLookupEnd', 'connectStart', 'connectEnd', 'requestStart',
    'responseStart', 'responseEnd', 'domLoading'].forEach(function (key) { table[key] = function () { return started; }; });
  ['unloadEventStart', 'unloadEventEnd', 'redirectStart', 'redirectEnd', 'secureConnectionStart'
  ].forEach(function (key) { table[key] = function () { return 0; }; });
  Object.keys(reached).forEach(function (key) { table[key] = function () { return reached[key] && started + reached[key]; }; });
  getters(PerformanceTiming, table);
  var timing = Object.create(PerformanceTiming.prototype);

  var PerformanceNavigation = type('PerformanceNavigation', null, { TYPE_NAVIGATE: 0, TYPE_RELOAD: 1, TYPE_BACK_FORWARD: 2, TYPE_RESERVED: 255, toJSON: plain });
  getters(PerformanceNavigation, { type: function () { return 0; }, redirectCount: function () { return 0; } });
  var legacyNavigation = Object.create(PerformanceNavigation.prototype);

  // A stage reached in the first millisecond still reads as reached.
  function reach(names) {
    names.forEach(function (name) { reached[name] = Math.max(now(), 1); });
  }
  document.addEventListener('DOMContentLoaded', function () {
    reach(['domInteractive', 'domContentLoadedEventStart', 'domContentLoadedEventEnd']);
  }, true);
  window.addEventListener('load', function (event) {
    if (event.target !== window && event.target !== document) return;
    reach(['domComplete', 'loadEventStart', 'loadEventEnd']);
    navigation.duration = reached.loadEventEnd;
    queue(navigation);
  });

  // ---- performance ------------------------------------------------------------

  var marks = [];
  var measures = [];
  function byStart(a, b) { return a.startTime - b.startTime; }
  function without(list, args) {
    if (args.length === 0 || args[0] === undefined) return [];
    var name = String(args[0]);
    return list.filter(function (one) { return one.name !== name; });
  }
  function timeOf(mark) {
    if (typeof mark === 'number') return checkedTime(mark);
    var name = String(mark);
    for (var i = marks.length - 1; i >= 0; i--) if (marks[i].name === name) return marks[i].startTime;
    if (name in PerformanceTiming.prototype && name !== 'toJSON' && name !== 'constructor') return Math.max(timing[name] - started, 0);
    throw new DOMException("Failed to execute 'measure' on 'Performance': The mark '" + name + "' does not exist.", 'SyntaxError');
  }

  var Performance = type('Performance', window.EventTarget, {
    now: now,
    mark: function mark(name, options) {
      if (arguments.length === 0) throw new TypeError("Failed to execute 'mark' on 'Performance': 1 argument required, but only 0 present.");
      var made = new PerformanceMark(name, options);
      marks.push(made);
      queue(made);
      return made;
    },
    measure: function measure(name, from, to) {
      if (arguments.length === 0) throw new TypeError("Failed to execute 'measure' on 'Performance': 1 argument required, but only 0 present.");
      var options = from !== null && typeof from === 'object' ? from : null;
      // One that says nothing is none.
      if (options && ['start', 'end', 'duration', 'detail'].every(function (name) { return options[name] === undefined; })) { options = null; from = undefined; }
      var duration;
      if (options) {
        if (to !== undefined) throw new TypeError("Failed to execute 'measure' on 'Performance': If a non-empty PerformanceMeasureOptions object was passed, |end_mark| must not be passed.");
        from = options.start;
        to = options.end;
        duration = options.duration;
        if (duration !== undefined && from !== undefined && to !== undefined) throw new TypeError("Failed to execute 'measure' on 'Performance': If a non-empty PerformanceMeasureOptions object was passed, it must not have all of its 'start', 'duration', and 'end' properties defined");
      }
      var length = duration === undefined ? undefined : checkedTime(duration);
      var end = to !== undefined ? timeOf(to) : length !== undefined && from !== undefined ? timeOf(from) + length : now();
      var start = from !== undefined && from !== null ? timeOf(from) : length !== undefined ? end - length : 0;
      var made = entry(PerformanceMeasure, String(name), 'measure', start, end - start);
      made.detail = detailOf(options);
      measures.push(made);
      queue(made);
      return made;
    },
    clearMarks: function clearMarks() { marks = without(marks, arguments); },
    clearMeasures: function clearMeasures() { measures = without(measures, arguments); },
    clearResourceTimings: function clearResourceTimings() {},
    setResourceTimingBufferSize: function setResourceTimingBufferSize() {},
    getEntries: function getEntries() { return [navigation].concat(marks, measures).sort(byStart); },
    getEntriesByType: function getEntriesByType(kind) {
      kind = String(kind);
      return kind === 'navigation' ? [navigation] : kind === 'mark' ? marks.slice().sort(byStart) : kind === 'measure' ? measures.slice().sort(byStart) : [];
    },
    getEntriesByName: function getEntriesByName(name, kind) {
      name = String(name);
      return (kind === undefined ? this.getEntries() : this.getEntriesByType(kind)).filter(function (one) { return one.name === name; });
    },
    toJSON: function toJSON() { return { timeOrigin: started, timing: timing.toJSON(), navigation: legacyNavigation.toJSON() }; }
  });
  getters(Performance, {
    timeOrigin: function () { return started; },
    timing: function () { return timing; },
    navigation: function () { return legacyNavigation; },
    memory: function () { return { usedJSHeapSize: 0, totalJSHeapSize: 0, jsHeapSizeLimit: 0 }; }
  });
  window.performance = Object.create(Performance.prototype);
  performance.onresourcetimingbufferfull = null;

  // ---- observers --------------------------------------------------------------

  var KINDS = ['mark', 'measure', 'navigation'];
  var observers = [];
  var scheduled = false;

  var PerformanceObserverEntryList = type('PerformanceObserverEntryList', null, {
    getEntries: function getEntries() { return this.__entries.slice(); },
    getEntriesByType: function getEntriesByType(kind) { return this.__entries.filter(function (one) { return one.entryType === String(kind); }); },
    getEntriesByName: function getEntriesByName(name, kind) {
      return this.__entries.filter(function (one) { return one.name === String(name) && (kind === undefined || one.entryType === String(kind)); });
    }
  });
  function deliver() {
    scheduled = false;
    observers.slice().forEach(function (observer) {
      var records = observer.takeRecords();
      if (records.length === 0) return;
      var list = Object.create(PerformanceObserverEntryList.prototype);
      Object.defineProperty(list, '__entries', { value: records.sort(byStart) });
      try { observer.__callback.call(observer, list, observer, { droppedEntriesCount: 0 }); } catch (error) { window.reportError(error); }
    });
  }
  function schedule() {
    if (scheduled) return;
    scheduled = true;
    setTimeout(deliver, 0);
  }
  function queue(made) {
    observers.forEach(function (observer) {
      if (observer.__kinds.indexOf(made.entryType) < 0) return;
      observer.__records.push(made);
      schedule();
    });
  }
  var PerformanceObserver = install(function PerformanceObserver(callback) {
    if (!new.target) throw new TypeError("Failed to construct 'PerformanceObserver': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
    if (typeof callback !== 'function') throw new TypeError("Failed to construct 'PerformanceObserver': parameter 1 is not of type 'Function'.");
    Object.defineProperties(this, {
      __callback: { value: callback },
      __kinds: { value: [], writable: true },
      __records: { value: [], writable: true }
    });
  }, 'PerformanceObserver', null, {
    observe: function observe(options) {
      if (!options || options.entryTypes === undefined && options.type === undefined) throw new TypeError("Failed to execute 'observe' on 'PerformanceObserver': An observe() call must include either entryTypes or type arguments.");
      var asked = (options.entryTypes !== undefined ? Array.from(options.entryTypes) : [options.type]).map(String)
        .filter(function (kind) { return KINDS.indexOf(kind) >= 0; });
      if (asked.length === 0) return;
      this.__kinds = options.entryTypes !== undefined ? asked : this.__kinds.concat(asked);
      if (observers.indexOf(this) < 0) observers.push(this);
      if (options.type !== undefined && options.buffered) {
        var past = asked[0] === 'navigation' && !reached.loadEventEnd ? [] : performance.getEntriesByType(asked[0]);
        if (past.length === 0) return;
        this.__records = this.__records.concat(past);
        schedule();
      }
    },
    disconnect: function disconnect() {
      var self = this;
      observers = observers.filter(function (one) { return one !== self; });
      this.__kinds = [];
      this.__records = [];
    },
    takeRecords: function takeRecords() {
      var records = this.__records;
      this.__records = [];
      return records;
    }
  });
  Object.defineProperty(PerformanceObserver, 'supportedEntryTypes', { get: function () { return Object.freeze(KINDS.slice()); }, enumerable: true, configurable: true });
})();
