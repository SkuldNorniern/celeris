// IndexedDB for the page: databases, object stores, indexes, transactions,
// requests and cursors. The records live in the host (`__celeris_idb`, see
// indexed_db_host.rs); this file keeps the spec's shape and its task model.
// Requests run as tasks (setTimeout), and a transaction completes in the
// first task after its last request when nothing else is queued.
(function () {
  function define(target, name, value) {
    if (target[name] === undefined) target[name] = value;
  }

  // ---- keys -------------------------------------------------------------
  // The wire format the host parses: n<num>; d<ms>; s<hex units>; b<hex>; a<n>; items.

  function dataError(message) {
    return new DOMException(message, 'DataError');
  }

  function hex4(unit) {
    return ('000' + unit.toString(16)).slice(-4);
  }

  // Structured-clone helpers shared with messages (clone_prelude.js).
  var clone = window.__celeris_clone;
  var toHex = clone.toHex;
  var fromHex = clone.fromHex;
  var reviveValue = clone.reviveValue;
  var reviveDeep = clone.reviveDeep;
  var encodeValue = clone.encode;

  function keyWire(key) {
    if (typeof key === 'number') {
      if (key !== key) throw dataError('The parameter is not a valid key.');
      return 'n' + String(key) + ';';
    }
    if (key instanceof Date) {
      var time = key.getTime();
      if (time !== time) throw dataError('The parameter is not a valid key.');
      return 'd' + String(time) + ';';
    }
    if (typeof key === 'string') {
      var units = '';
      for (var c = 0; c < key.length; c++) units += hex4(key.charCodeAt(c));
      return 's' + units + ';';
    }
    if (key instanceof ArrayBuffer) return 'b' + toHex(new Uint8Array(key)) + ';';
    if (ArrayBuffer.isView(key)) return 'b' + toHex(new Uint8Array(key.buffer, key.byteOffset, key.byteLength)) + ';';
    if (Array.isArray(key)) {
      var items = '';
      for (var i = 0; i < key.length; i++) items += keyWire(key[i]);
      return 'a' + key.length + ';' + items;
    }
    throw dataError('The parameter is not a valid key.');
  }

  function listWire(items) {
    return 'a' + items.length + ';' + items.join('');
  }

  function isValidKey(key) {
    try { keyWire(key); return true; } catch (e) { return false; }
  }

  // The value at a key path ('' is the value itself), or undefined.
  function keyAt(value, path) {
    if (Array.isArray(path)) {
      var keys = [];
      for (var i = 0; i < path.length; i++) {
        var part = keyAt(value, path[i]);
        if (part === undefined) return undefined;
        keys.push(part);
      }
      return keys;
    }
    if (path === '') return value;
    var current = value;
    var names = String(path).split('.');
    for (var n = 0; n < names.length; n++) {
      if (current === null || (typeof current !== 'object' && typeof current !== 'string')) return undefined;
      current = current[names[n]];
      if (current === undefined) return undefined;
    }
    return current;
  }

  function setKeyAt(value, path, key) {
    var names = String(path).split('.');
    var target = value;
    for (var n = 0; n < names.length - 1; n++) {
      if (target[names[n]] === undefined || target[names[n]] === null) target[names[n]] = {};
      target = target[names[n]];
    }
    target[names[names.length - 1]] = key;
  }

  function validKeyPath(path) {
    if (typeof path === 'string') return true;
    return Array.isArray(path) && path.length > 0 && path.every(function (p) { return typeof p === 'string'; });
  }

  // ---- host -------------------------------------------------------------

  function host() {
    var text = __celeris_idb.apply(null, Array.prototype.slice.call(arguments));
    var result = reviveDeep(JSON.parse(text));
    if (result.error !== undefined) throw new DOMException(result.message, result.error);
    return result.ok;
  }

  function currentOrigin() {
    var origin = location.origin;
    if (origin === 'null' || origin === undefined) {
      throw new DOMException('The operation is insecure.', 'SecurityError');
    }
    return origin;
  }

  // ---- events -----------------------------------------------------------

  function listenersOf(target, type) {
    if (!target.__listeners) target.__listeners = {};
    return target.__listeners[type] || (target.__listeners[type] = []);
  }

  // Runs the handlers for `type` on `target`, then bubbles to the parent when
  // the event bubbles. A throwing handler is reported and returned as `threw`.
  function fire(target, type, event, bubbles) {
    event.type = type;
    event.target = target;
    event.currentTarget = target;
    var handler = target['on' + type];
    var callbacks = listenersOf(target, type).slice();
    if (typeof handler === 'function') callbacks.unshift(handler);
    for (var i = 0; i < callbacks.length; i++) {
      try {
        callbacks[i].call(target, event);
      } catch (error) {
        event.threw = error;
        setTimeout(function (e) { throw e; }.bind(null, error), 0);
      }
    }
    if (bubbles && target.__parent) fire(target.__parent, type, event, true);
    return event;
  }

  function newEvent(extra) {
    var event = { bubbles: false, cancelable: false, defaultPrevented: false, threw: undefined };
    event.preventDefault = function () { event.defaultPrevented = true; };
    event.stopPropagation = function () {};
    event.stopImmediatePropagation = function () {};
    for (var key in extra) event[key] = extra[key];
    return event;
  }

  function addListener(target) {
    target.addEventListener = function (type, listener) {
      if (typeof listener === 'function') listenersOf(target, type).push(listener);
    };
    target.removeEventListener = function (type, listener) {
      var list = listenersOf(target, type);
      var at = list.indexOf(listener);
      if (at >= 0) list.splice(at, 1);
    };
    target.dispatchEvent = function (event) { return fire(target, event.type, event, false).defaultPrevented === false; };
  }

  // ---- requests and transactions ---------------------------------------

  function IDBRequest(source, transaction) {
    this.source = source;
    this.transaction = transaction;
    this.readyState = 'pending';
    this.__result = undefined;
    this.error = null;
    this.onsuccess = null;
    this.onerror = null;
    this.__parent = transaction;
    addListener(this);
  }
  Object.defineProperty(IDBRequest.prototype, 'result', {
    get: function () {
      if (this.readyState !== 'done') throw new DOMException('The request has not finished.', 'InvalidStateError');
      return this.__result;
    }
  });

  function IDBOpenDBRequest(source) {
    IDBRequest.call(this, source, null);
    this.onupgradeneeded = null;
    this.onblocked = null;
    this.__parent = null;
  }
  IDBOpenDBRequest.prototype = Object.create(IDBRequest.prototype);

  // The transaction queues requests; `schedule` runs one queue step per task.
  function IDBTransaction(db, scope, mode) {
    this.db = db;
    this.mode = mode;
    this.objectStoreNames = scope.slice();
    this.error = null;
    this.onabort = null;
    this.oncomplete = null;
    this.onerror = null;
    this.__scope = scope;
    this.__queue = [];
    this.__done = false;
    this.__aborted = false;
    this.__scheduled = false;
    this.__stores = {};
    this.__parent = db;
    this.__onFinish = null;
    // Writes are journaled so an abort can take them back (readonly has none).
    this.__journal = mode === 'readonly' ? 0 : host('begin', db.__origin, db.name);
    this.__onCommit = null;
    this.__onAbort = null;
    addListener(this);
    schedule(this);
  }

  IDBTransaction.prototype.abort = function () {
    if (this.__done) throw new DOMException('The transaction has already finished.', 'InvalidStateError');
    abortTransaction(this, new DOMException('The transaction was aborted, so the request cannot be fulfilled.', 'AbortError'));
  };

  IDBTransaction.prototype.objectStore = function (name) {
    if (this.__done) throw new DOMException('The transaction has finished.', 'InvalidStateError');
    if (this.__scope.indexOf(String(name)) < 0) {
      throw new DOMException("Failed to execute 'objectStore' on 'IDBTransaction': The specified object store was not found.", 'NotFoundError');
    }
    var key = String(name);
    return this.__stores[key] || (this.__stores[key] = new IDBObjectStore(this, key));
  };

  function schedule(txn) {
    if (txn.__scheduled || txn.__done) return;
    txn.__scheduled = true;
    setTimeout(function () {
      txn.__scheduled = false;
      step(txn);
    }, 0);
  }

  function step(txn) {
    if (txn.__done) return;
    if (txn.__queue.length === 0) {
      finish(txn);
      return;
    }
    runRequest(txn, txn.__queue.shift());
    schedule(txn);
  }

  // A finished transaction takes back its writes (abort) or keeps them and
  // writes the database file (complete).
  function finish(txn) {
    txn.__done = true;
    var origin = txn.db.__origin;
    var name = txn.db.name;
    if (txn.__aborted) {
      if (txn.__journal) host('rollback', origin, name, txn.__journal);
      if (txn.__onAbort) txn.__onAbort();
      fire(txn, 'abort', newEvent({ bubbles: true }), true);
    } else {
      if (txn.__journal) host('commit', origin, name, txn.__journal);
      if (txn.__onCommit) txn.__onCommit();
      if (txn.__writes || txn.__upgrade) host('flush', origin, name);
      fire(txn, 'complete', newEvent({}), false);
    }
    if (txn.__onFinish) txn.__onFinish(txn.__aborted);
  }

  function abortTransaction(txn, error) {
    if (txn.__done || txn.__aborted) return;
    txn.__aborted = true;
    txn.error = error;
    var pending = txn.__queue.splice(0);
    pending.forEach(function (req) {
      req.request.readyState = 'done';
      req.request.error = new DOMException('The transaction was aborted.', 'AbortError');
      fire(req.request, 'error', newEvent({ bubbles: true, cancelable: true }), true);
    });
    schedule(txn);
  }

  // Runs one queued request as its task would: result or error, then events.
  function runRequest(txn, queued) {
    var request = queued.request;
    if (txn.__aborted) return;
    var event;
    try {
      var result = queued.run();
      request.readyState = 'done';
      request.__result = result;
      request.error = null;
      event = fire(request, 'success', newEvent({}), false);
    } catch (error) {
      request.readyState = 'done';
      request.__result = undefined;
      request.error = error instanceof DOMException ? error : new DOMException(String(error && error.message), 'UnknownError');
      event = fire(request, 'error', newEvent({ bubbles: true, cancelable: true }), true);
      if (!event.defaultPrevented) abortTransaction(txn, request.error);
    }
    if (event && event.threw && !txn.__aborted) abortTransaction(txn, new DOMException('A request handler threw.', 'AbortError'));
  }

  function enqueue(txn, run, source) {
    if (txn.__done || txn.__aborted) {
      throw new DOMException('The transaction has finished.', 'TransactionInactiveError');
    }
    var request = new IDBRequest(source, txn);
    txn.__queue.push({ request: request, run: run });
    schedule(txn);
    return request;
  }

  function requireWritable(txn) {
    if (txn.mode === 'readonly') throw new DOMException('The transaction is read-only.', 'ReadOnlyError');
  }

  // ---- key ranges ---------------------------------------------------------

  function IDBKeyRange(lower, upper, lowerOpen, upperOpen) {
    this.lower = lower;
    this.upper = upper;
    this.lowerOpen = !!lowerOpen;
    this.upperOpen = !!upperOpen;
  }
  IDBKeyRange.only = function (value) {
    keyWire(value);
    return new IDBKeyRange(value, value, false, false);
  };
  IDBKeyRange.lowerBound = function (value, open) {
    keyWire(value);
    return new IDBKeyRange(value, undefined, open, true);
  };
  IDBKeyRange.upperBound = function (value, open) {
    keyWire(value);
    return new IDBKeyRange(undefined, value, true, open);
  };
  IDBKeyRange.bound = function (lower, upper, lowerOpen, upperOpen) {
    keyWire(lower);
    keyWire(upper);
    return new IDBKeyRange(lower, upper, lowerOpen, upperOpen);
  };
  IDBKeyRange.prototype.includes = function (key) {
    keyWire(key);
    var self = this;
    if (self.lower !== undefined && (self.lowerOpen ? compareKeys(key, self.lower) <= 0 : compareKeys(key, self.lower) < 0)) return false;
    if (self.upper !== undefined && (self.upperOpen ? compareKeys(key, self.upper) >= 0 : compareKeys(key, self.upper) > 0)) return false;
    return true;
  };

  // Host arguments for a query: a key, a range, or absent (the whole store).
  function rangeArgs(query) {
    if (query === undefined || query === null) return [null, false, null, false];
    if (query instanceof IDBKeyRange) {
      return [
        query.lower === undefined ? null : keyWire(query.lower), query.lowerOpen,
        query.upper === undefined ? null : keyWire(query.upper), query.upperOpen
      ];
    }
    var only = keyWire(query);
    return [only, false, only, false];
  }

  var RANK = { number: 0, date: 1, string: 2, binary: 3, array: 4 };
  function keyRank(key) {
    if (typeof key === 'number') return RANK.number;
    if (key instanceof Date) return RANK.date;
    if (typeof key === 'string') return RANK.string;
    if (key instanceof ArrayBuffer || ArrayBuffer.isView(key)) return RANK.binary;
    return RANK.array;
  }
  function compareKeys(a, b) {
    var ra = keyRank(a), rb = keyRank(b);
    if (ra !== rb) return ra < rb ? -1 : 1;
    if (ra === RANK.number) return a < b ? -1 : a > b ? 1 : 0;
    if (ra === RANK.date) return a.getTime() < b.getTime() ? -1 : a.getTime() > b.getTime() ? 1 : 0;
    if (ra === RANK.string) return a < b ? -1 : a > b ? 1 : 0;
    if (ra === RANK.binary) {
      var x = new Uint8Array(a instanceof ArrayBuffer ? a : a.buffer), y = new Uint8Array(b instanceof ArrayBuffer ? b : b.buffer);
      for (var i = 0; i < Math.min(x.length, y.length); i++) if (x[i] !== y[i]) return x[i] < y[i] ? -1 : 1;
      return x.length === y.length ? 0 : x.length < y.length ? -1 : 1;
    }
    for (var j = 0; j < Math.min(a.length, b.length); j++) {
      var c = compareKeys(a[j], b[j]);
      if (c !== 0) return c;
    }
    return a.length === b.length ? 0 : a.length < b.length ? -1 : 1;
  }

  // ---- schema -------------------------------------------------------------

  function describe(db) {
    return host('describe', db.__origin, db.name);
  }

  // Key paths cross the host as text; an array key path is JSON behind a
  // marker character.
  function pathToHost(path) {
    return Array.isArray(path) ? '' + JSON.stringify(path) : path;
  }

  function pathFromHost(text) {
    if (text === null || text === undefined) return null;
    return text.charAt(0) === '' ? JSON.parse(text.slice(1)) : text;
  }

  function storeMeta(db, name) {
    var schema = describe(db);
    for (var i = 0; schema && i < schema.stores.length; i++) {
      var meta = schema.stores[i];
      if (meta.name !== name) continue;
      meta.keyPath = pathFromHost(meta.keyPath);
      meta.indexes.forEach(function (index) { index.keyPath = pathFromHost(index.keyPath); });
      return meta;
    }
    return null;
  }

  function indexMeta(store, name) {
    var indexes = store.indexes;
    for (var i = 0; i < indexes.length; i++) if (indexes[i].name === name) return indexes[i];
    return null;
  }

  // The index entries a value files under, as wire lists per index.
  function entriesFor(store, value) {
    var parts = [];
    store.indexes.forEach(function (index) {
      var found = keyAt(value, index.keyPath);
      if (found === undefined) return;
      var keys = [];
      if (index.multiEntry && Array.isArray(found)) {
        found.forEach(function (k) {
          if (isValidKey(k) && !keys.some(function (seen) { return compareKeys(seen, k) === 0; })) keys.push(k);
        });
      } else if (isValidKey(found)) {
        keys.push(found);
      }
      parts.push('a2;' + keyWire(index.name) + listWire(keys.map(keyWire)));
    });
    return parts.length ? listWire(parts) : null;
  }

  // ---- object stores -----------------------------------------------------

  function IDBObjectStore(txn, name) {
    this.transaction = txn;
    this.name = name;
    var meta = storeMeta(txn.db, name) || {};
    this.keyPath = meta.keyPath === undefined ? null : meta.keyPath;
    this.autoIncrement = !!meta.autoIncrement;
    this.indexNames = (meta.indexes || []).map(function (i) { return i.name; });
  }

  function currentStore(store) {
    var meta = storeMeta(store.transaction.db, store.name);
    if (!meta) throw new DOMException('The object store was deleted.', 'InvalidStateError');
    return meta;
  }

  function hostQuery(txn, store, index, query, reverse, after, limit) {
    var range = rangeArgs(query);
    return host(
      'query', txn.db.__origin, txn.db.name, store, index,
      range[0], range[1], range[2], range[3], reverse,
      after ? after.key : null, after ? after.primary : null, limit
    );
  }

  IDBObjectStore.prototype.__write = function (value, key, noOverwrite) {
    var store = this;
    var txn = this.transaction;
    requireWritable(txn);
    var wrapped = { value: value, key: key };
    return enqueue(txn, function () {
      var meta = currentStore(store);
      var primary = wrapped.key;
      var stored = wrapped.value;
      if (meta.keyPath !== null) {
        if (primary !== undefined) throw dataError('The object store uses in-line keys and the key parameter was provided.');
        primary = keyAt(stored, meta.keyPath);
        if (primary === undefined && meta.autoIncrement) {
          primary = host('nextKey', txn.db.__origin, txn.db.name, store.name, txn.__journal);
          if (typeof stored !== 'object' || stored === null) throw dataError('The object store uses in-line keys, but the value is not an object.');
          setKeyAt(stored, meta.keyPath, primary);
        }
      } else if (primary === undefined && meta.autoIncrement) {
        primary = host('nextKey', txn.db.__origin, txn.db.name, store.name, txn.__journal);
      }
      if (primary === undefined) throw dataError('Evaluating the object store\'s key path did not yield a value.');
      keyWire(primary);
      var text = encodeValue(stored);
      var entries = entriesFor(meta, stored);
      var written = host('put', txn.db.__origin, txn.db.name, store.name, keyWire(primary), text, entries, noOverwrite, txn.__journal);
      txn.__writes = true;
      return written;
    }, this);
  };

  IDBObjectStore.prototype.put = function (value, key) { return this.__write(value, key, false); };
  IDBObjectStore.prototype.add = function (value, key) { return this.__write(value, key, true); };

  IDBObjectStore.prototype.get = function (query) {
    var store = this;
    var txn = this.transaction;
    return enqueue(txn, function () {
      var hits = hostQuery(txn, store.name, null, query, false, null, 1);
      return hits.length ? hits[0].v : undefined;
    }, this);
  };

  IDBObjectStore.prototype.getKey = function (query) {
    var store = this;
    var txn = this.transaction;
    return enqueue(txn, function () {
      var hits = hostQuery(txn, store.name, null, query, false, null, 1);
      return hits.length ? hits[0].p : undefined;
    }, this);
  };

  IDBObjectStore.prototype.getAll = function (query, count) {
    var store = this;
    var txn = this.transaction;
    var limit = count === undefined ? 0 : count;
    return enqueue(txn, function () {
      return hostQuery(txn, store.name, null, query, false, null, limit).map(function (h) { return h.v; });
    }, this);
  };

  IDBObjectStore.prototype.getAllKeys = function (query, count) {
    var store = this;
    var txn = this.transaction;
    var limit = count === undefined ? 0 : count;
    return enqueue(txn, function () {
      return hostQuery(txn, store.name, null, query, false, null, limit).map(function (h) { return h.p; });
    }, this);
  };

  IDBObjectStore.prototype.count = function (query) {
    var store = this;
    var txn = this.transaction;
    return enqueue(txn, function () {
      return hostQuery(txn, store.name, null, query, false, null, 0).length;
    }, this);
  };

  IDBObjectStore.prototype.delete = function (query) {
    var store = this;
    var txn = this.transaction;
    requireWritable(txn);
    return enqueue(txn, function () {
      var range = rangeArgs(query);
      var removed = host('remove', txn.db.__origin, txn.db.name, store.name, range[0], range[1], range[2], range[3], txn.__journal);
      if (removed) txn.__writes = true;
      return undefined;
    }, this);
  };

  IDBObjectStore.prototype.clear = function () {
    var store = this;
    var txn = this.transaction;
    requireWritable(txn);
    return enqueue(txn, function () {
      host('clear', txn.db.__origin, txn.db.name, store.name, txn.__journal);
      txn.__writes = true;
      return undefined;
    }, this);
  };

  IDBObjectStore.prototype.openCursor = function (query, direction) {
    return openCursorOn(this, this, null, query, direction, true);
  };

  IDBObjectStore.prototype.openKeyCursor = function (query, direction) {
    return openCursorOn(this, this, null, query, direction, false);
  };

  IDBObjectStore.prototype.index = function (name) {
    var meta = storeMeta(this.transaction.db, this.name);
    var index = meta && indexMeta(meta, String(name));
    if (!index) throw new DOMException("Failed to execute 'index' on 'IDBObjectStore': The specified index was not found.", 'NotFoundError');
    return new IDBIndex(this, index);
  };

  IDBObjectStore.prototype.createIndex = function (name, keyPath, options) {
    var store = this;
    var txn = this.transaction;
    if (!txn.__upgrade) throw new DOMException('The object store can only be altered from a versionchange transaction.', 'InvalidStateError');
    var unique = !!(options && options.unique);
    var multi = !!(options && options.multiEntry);
    if (!validKeyPath(keyPath)) throw new DOMException("Failed to execute 'createIndex': The keyPath argument contains an invalid key path.", 'SyntaxError');
    var backfill = backfillFor(store, keyPath, multi);
    host('createIndex', txn.db.__origin, txn.db.name, this.name, String(name), pathToHost(keyPath), unique, multi, backfill, txn.__journal);
    this.indexNames.push(String(name));
    return new IDBIndex(this, { name: String(name), keyPath: keyPath, unique: unique, multiEntry: multi });
  };

  IDBObjectStore.prototype.deleteIndex = function (name) {
    var txn = this.transaction;
    if (!txn.__upgrade) throw new DOMException('The object store can only be altered from a versionchange transaction.', 'InvalidStateError');
    host('deleteIndex', txn.db.__origin, txn.db.name, this.name, String(name), txn.__journal);
    this.indexNames = this.indexNames.filter(function (n) { return n !== String(name); });
  };

  // The wire rows that back-fill a new index from the store's current records.
  function backfillFor(store, keyPath, multi) {
    var txn = store.transaction;
    var rows = hostQuery(txn, store.name, null, null, false, null, 0);
    var parts = [];
    rows.forEach(function (row) {
      var found = keyAt(row.v, keyPath);
      if (found === undefined) return;
      var keys = [];
      if (multi && Array.isArray(found)) {
        found.forEach(function (k) { if (isValidKey(k)) keys.push(keyWire(k)); });
      } else if (isValidKey(found)) {
        keys.push(keyWire(found));
      }
      if (keys.length) parts.push('a2;' + keyWire(row.p) + listWire(keys));
    });
    return listWire(parts);
  }

  // ---- indexes ------------------------------------------------------------

  function IDBIndex(store, meta) {
    this.objectStore = store;
    this.name = meta.name;
    this.keyPath = meta.keyPath;
    this.unique = !!meta.unique;
    this.multiEntry = !!meta.multiEntry;
  }

  IDBIndex.prototype.__query = function (query, mode, count) {
    var index = this;
    var txn = this.objectStore.transaction;
    return enqueue(txn, function () {
      var hits = hostQuery(txn, index.objectStore.name, index.name, query, false, null, count || 0);
      if (mode === 'count') return hits.length;
      if (mode === 'key') return hits.map(function (h) { return h.k; });
      if (mode === 'primary') return hits.map(function (h) { return h.p; });
      return hits.map(function (h) { return h.v; });
    }, this);
  };

  IDBIndex.prototype.get = function (query) {
    var index = this;
    var txn = this.objectStore.transaction;
    return enqueue(txn, function () {
      var hits = hostQuery(txn, index.objectStore.name, index.name, query, false, null, 1);
      return hits.length ? hits[0].v : undefined;
    }, this);
  };

  IDBIndex.prototype.getKey = function (query) {
    var index = this;
    var txn = this.objectStore.transaction;
    return enqueue(txn, function () {
      var hits = hostQuery(txn, index.objectStore.name, index.name, query, false, null, 1);
      return hits.length ? hits[0].p : undefined;
    }, this);
  };

  IDBIndex.prototype.getAll = function (query, count) { return this.__query(query, 'value', count); };
  IDBIndex.prototype.getAllKeys = function (query, count) { return this.__query(query, 'primary', count); };
  IDBIndex.prototype.count = function (query) { return this.__query(query, 'count'); };
  IDBIndex.prototype.openCursor = function (query, direction) { return openCursorOn(this.objectStore, this, this, query, direction, true); };
  IDBIndex.prototype.openKeyCursor = function (query, direction) { return openCursorOn(this.objectStore, this, this, query, direction, false); };

  // ---- cursors ------------------------------------------------------------

  // A cursor walks its range through the host one row per step. Each step is
  // a request on the openCursor request, which fires again with the same
  // cursor (or null once the range is done).
  function IDBCursor(store, source, index, range, direction, withValue) {
    this.source = source;
    this.direction = direction;
    this.key = undefined;
    this.primaryKey = undefined;
    this.__store = store;
    this.__index = index ? index.name : null;
    this.__range = range;
    this.__withValue = withValue;
    this.__position = null;
    this.__request = null;
    this.__reverse = direction === 'prev' || direction === 'prevunique';
    this.__unique = direction === 'nextunique' || direction === 'prevunique';
  }

  // Moves to the first row after `after` within `range` (the cursor's own
  // range by default). Returns the cursor, or null when nothing is left.
  function cursorStep(cursor, after, range) {
    var txn = cursor.__store.transaction;
    var bound = range === undefined ? cursor.__range : range;
    var hits = hostQuery(txn, cursor.__store.name, cursor.__index, bound, cursor.__reverse, after, 1);
    if (!hits.length) {
      cursor.key = undefined;
      cursor.primaryKey = undefined;
      if (cursor.__withValue) cursor.value = undefined;
      cursor.__position = null;
      return null;
    }
    var hit = hits[0];
    cursor.key = hit.k;
    cursor.primaryKey = hit.p;
    if (cursor.__withValue) cursor.value = hit.v;
    cursor.__position = { key: keyWire(hit.k), primary: keyWire(hit.p) };
    return cursor;
  }

  // Queues a step that reuses the cursor's openCursor request.
  function queueStep(cursor, run) {
    var txn = cursor.__store.transaction;
    if (txn.__done || txn.__aborted) {
      throw new DOMException('The transaction has finished.', 'TransactionInactiveError');
    }
    var request = cursor.__request;
    request.readyState = 'pending';
    txn.__queue.push({ request: request, run: run });
    schedule(txn);
  }

  // continue(key) and advance(count) share this: `key` seeks forward or
  // backward to the first row at or past it, `count` steps that many rows.
  function moveCursor(cursor, key, count) {
    if (cursor.__position === null) throw new DOMException('The cursor is exhausted.', 'InvalidStateError');
    if (key !== undefined) {
      keyWire(key);
      var order = compareKeys(key, cursor.key);
      if ((cursor.__reverse && order >= 0) || (!cursor.__reverse && order <= 0)) {
        throw dataError('The parameter is not a valid key for this cursor direction.');
      }
    }
    queueStep(cursor, function () {
      if (key !== undefined) {
        var orig = cursor.__range;
        var seek = cursor.__reverse
          ? new IDBKeyRange(orig ? orig.lower : undefined, key, orig ? orig.lowerOpen : false, false)
          : new IDBKeyRange(key, orig ? orig.upper : undefined, false, orig ? orig.upperOpen : false);
        return cursorStep(cursor, null, seek);
      }
      var result = null;
      for (var i = 0; i < count; i++) {
        if (cursor.__position === null) return null;
        var after = { key: cursor.__position.key, primary: cursor.__unique ? null : cursor.__position.primary };
        result = cursorStep(cursor, after);
        if (!result) return null;
      }
      return result;
    });
  }

  IDBCursor.prototype.continue = function (key) {
    moveCursor(this, key, 1);
  };

  IDBCursor.prototype.advance = function (count) {
    if (!(count > 0)) throw new TypeError("Failed to execute 'advance' on 'IDBCursor': the count must be greater than 0.");
    moveCursor(this, undefined, count);
  };

  IDBCursor.prototype.delete = function () {
    var cursor = this;
    var txn = cursor.__store.transaction;
    requireWritable(txn);
    if (cursor.__position === null) throw new DOMException('The cursor is exhausted.', 'InvalidStateError');
    var primary = cursor.__position.primary;
    var store = cursor.__store;
    return enqueue(txn, function () {
      host('remove', txn.db.__origin, txn.db.name, store.name, primary, false, primary, false, txn.__journal);
      txn.__writes = true;
      return undefined;
    }, cursor.source);
  };

  IDBCursor.prototype.update = function (value) {
    var store = this.__store;
    return store.put(value, store.keyPath === null ? this.primaryKey : undefined);
  };

  // `index` is the IDBIndex being walked, or null for the store itself.
  function openCursorOn(store, source, index, query, direction, withValue) {
    var txn = store.transaction;
    var cursor = new IDBCursor(store, source, index, rangeArgsRange(query), direction || 'next', withValue);
    var request = enqueue(txn, function () {
      return cursorStep(cursor, null);
    }, source);
    cursor.__request = request;
    return request;
  }

  function rangeArgsRange(query) {
    if (query === undefined || query === null) return null;
    if (query instanceof IDBKeyRange) return query;
    return IDBKeyRange.only(query);
  }
  // ---- databases ---------------------------------------------------------

  function IDBDatabase(name, origin) {
    this.name = name;
    this.version = 0;
    this.onversionchange = null;
    this.onclose = null;
    this.__origin = origin;
    this.__closed = false;
    this.__upgrade = null;
    this.__parent = null;
    addListener(this);
  }
  Object.defineProperty(IDBDatabase.prototype, 'objectStoreNames', {
    get: function () {
      var names = (describe(this) || { stores: [] }).stores.map(function (s) { return s.name; }).sort();
      names.contains = function (n) { return names.indexOf(String(n)) >= 0; };
      return names;
    }
  });

  IDBDatabase.prototype.transaction = function (names, mode) {
    if (this.__closed) throw new DOMException('The database connection is closing.', 'InvalidStateError');
    var list = Array.isArray(names) ? names.map(String) : [String(names)];
    if (list.length === 0) throw new DOMException('The storage mode is empty.', 'InvalidAccessError');
    var schema = describe(this) || { stores: [] };
    list.forEach(function (n) {
      if (!schema.stores.some(function (s) { return s.name === n; })) {
        throw new DOMException("Failed to execute 'transaction' on 'IDBDatabase': One of the specified object stores was not found.", 'NotFoundError');
      }
    });
    var txnMode = mode === undefined ? 'readonly' : String(mode);
    if (txnMode !== 'readonly' && txnMode !== 'readwrite') {
      throw new TypeError("Failed to execute 'transaction' on 'IDBDatabase': The mode provided ('" + txnMode + "') is not one of 'readonly' or 'readwrite'.");
    }
    return new IDBTransaction(this, list, txnMode);
  };

  IDBDatabase.prototype.createObjectStore = function (name, options) {
    var upgrade = this.__upgrade;
    if (!upgrade) throw new DOMException('The database is not running a version change transaction.', 'InvalidStateError');
    var keyPath = options && options.keyPath !== undefined ? options.keyPath : null;
    if (keyPath !== null && !validKeyPath(keyPath)) throw new DOMException("Failed to execute 'createObjectStore': The keyPath argument contains an invalid key path.", 'SyntaxError');
    var auto = !!(options && options.autoIncrement);
    host('createStore', this.__origin, this.name, String(name), pathToHost(keyPath), auto, upgrade.__journal);
    upgrade.objectStoreNames.push(String(name));
    upgrade.__scope.push(String(name));
    return upgrade.objectStore(String(name));
  };

  IDBDatabase.prototype.deleteObjectStore = function (name) {
    var upgrade = this.__upgrade;
    if (!upgrade) throw new DOMException('The database is not running a version change transaction.', 'InvalidStateError');
    host('deleteStore', this.__origin, this.name, String(name), upgrade.__journal);
    upgrade.objectStoreNames = upgrade.objectStoreNames.filter(function (n) { return n !== String(name); });
  };

  IDBDatabase.prototype.close = function () {
    this.__closed = true;
    unregister(this);
  };

  // ---- indexedDB ----------------------------------------------------------

  // open() and deleteDatabase() run as tasks; an upgrade runs its
  // upgradeneeded handler, then its queued requests, and sets the version
  // once they complete.
  // Open connections by origin and database name, so a version change can ask
  // them to close (versionchange) and can see when they have not (blocked).
  var connections = {};
  function connectionsOf(origin, name) {
    var key = origin + '\u0000' + name;
    return connections[key] || (connections[key] = []);
  }
  function openConnections(origin, name) {
    return connectionsOf(origin, name).filter(function (c) { return !c.__closed; });
  }
  function register(db) {
    connectionsOf(db.__origin, db.name).push(db);
  }
  function unregister(db) {
    var list = connectionsOf(db.__origin, db.name);
    var at = list.indexOf(db);
    if (at >= 0) list.splice(at, 1);
  }

  // Runs `then` once no connection to the database is open. Open connections
  // get versionchange; while one stays open the request gets blocked.
  function whenUnblocked(request, origin, name, oldVersion, newVersion, then) {
    openConnections(origin, name).forEach(function (c) {
      fire(c, 'versionchange', newEvent({ oldVersion: oldVersion, newVersion: newVersion }), false);
    });
    function check() {
      if (openConnections(origin, name).length === 0) {
        then();
        return;
      }
      if (!request.__blocked) {
        request.__blocked = true;
        fire(request, 'blocked', newEvent({ oldVersion: oldVersion, newVersion: newVersion }), false);
      }
      setTimeout(check, 1);
    }
    check();
  }

  function openDatabase(name, version) {
    var origin = currentOrigin();
    var request = new IDBOpenDBRequest(indexedDB);
    var databaseName = String(name);
    var requested = version === undefined ? undefined : Number(version);
    if (requested !== undefined && (!isFinite(requested) || requested < 1 || Math.floor(requested) !== requested)) {
      throw new TypeError("Failed to execute 'open' on 'IDBFactory': The version provided must be a positive integer.");
    }
    setTimeout(openTask, 0);
    function openTask() {
      var opened;
      try {
        opened = host('open', origin, databaseName, requested === undefined ? null : requested);
      } catch (error) {
        request.readyState = 'done';
        request.error = error;
        fire(request, 'error', newEvent({ bubbles: true, cancelable: true }), false);
        return;
      }
      if (opened.upgrade) {
        whenUnblocked(request, origin, databaseName, opened.old, opened.new, function () { startOpen(opened); });
        return;
      }
      startOpen(opened);
    }

    function startOpen(opened) {
      var db = new IDBDatabase(databaseName, origin);
      db.version = opened.old;
      if (!opened.upgrade) {
        db.version = opened.new;
        register(db);
        request.readyState = 'done';
        request.__result = db;
        fire(request, 'success', newEvent({}), false);
        return;
      }
      var scope = (describe(db) || { stores: [] }).stores.map(function (s) { return s.name; });
      var txn = new IDBTransaction(db, scope, 'readwrite');
      txn.__upgrade = true;
      txn.__parent = db;
      db.__upgrade = txn;
      db.__transaction = txn;
      request.transaction = txn;
      request.__result = db;
      request.readyState = 'done';
      fire(request, 'upgradeneeded', newEvent({ oldVersion: opened.old, newVersion: opened.new }), false);
      // The version is set when the upgrade commits; an aborted upgrade of a new
      // database leaves nothing behind.
      txn.__onCommit = function () {
        host('setVersion', origin, databaseName, opened.new);
        db.version = opened.new;
      };
      txn.__onAbort = function () {
        if (opened.old === 0) host('delete', origin, databaseName);
      };
      txn.__onFinish = function (aborted) {
        db.__upgrade = null;
        if (aborted) {
          request.readyState = 'done';
          request.error = new DOMException('The upgrade transaction was aborted.', 'AbortError');
          fire(request, 'error', newEvent({ bubbles: true, cancelable: true }), false);
          return;
        }
        register(db);
        request.readyState = 'done';
        request.transaction = null;
        fire(request, 'success', newEvent({}), false);
      };
    }
    return request;
  }

  var indexedDB = {
    open: function (name, version) { return openDatabase(name, version); },
    deleteDatabase: function (name) {
      var origin = currentOrigin();
      var request = new IDBOpenDBRequest(indexedDB);
      var databaseName = String(name);
      setTimeout(function () {
        var before = host('describe', origin, databaseName);
        var oldVersion = before ? before.version : 0;
        whenUnblocked(request, origin, databaseName, oldVersion, null, function () {
          try {
            host('delete', origin, databaseName);
            request.readyState = 'done';
            request.__result = undefined;
            fire(request, 'success', newEvent({ oldVersion: oldVersion, newVersion: null }), false);
          } catch (error) {
            request.readyState = 'done';
            request.error = error;
            fire(request, 'error', newEvent({ bubbles: true, cancelable: true }), false);
          }
        });
      }, 0);
      return request;
    },
    cmp: function (a, b) {
      keyWire(a);
      keyWire(b);
      return compareKeys(a, b);
    }
  };
  addListener(indexedDB);

  define(window, 'indexedDB', indexedDB);
  define(window, 'IDBKeyRange', IDBKeyRange);
  define(window, 'IDBDatabase', IDBDatabase);
  define(window, 'IDBTransaction', IDBTransaction);
  define(window, 'IDBObjectStore', IDBObjectStore);
  define(window, 'IDBIndex', IDBIndex);
  define(window, 'IDBRequest', IDBRequest);
  define(window, 'IDBOpenDBRequest', IDBOpenDBRequest);
  define(window, 'IDBCursor', IDBCursor);
})();
