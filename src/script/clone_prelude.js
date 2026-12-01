// Structured-clone encoding for values that cross a boundary as text:
// IndexedDB records and messages to and from workers. JSON with tags for the
// types JSON cannot carry (Date, binary, Map, Set, undefined, non-finite keys).
(function () {
  function define(target, name, value) {
    if (target[name] === undefined) target[name] = value;
  }

  function toHex(bytes) {
    var out = '';
    for (var i = 0; i < bytes.length; i++) out += ('0' + bytes[i].toString(16)).slice(-2);
    return out;
  }

  function fromHex(text) {
    var bytes = new Uint8Array(text.length / 2);
    for (var i = 0; i < bytes.length; i++) bytes[i] = parseInt(text.substr(i * 2, 2), 16);
    return bytes;
  }

  // Keys and values come back from the host as JSON with tags for the types
  // JSON cannot carry; this turns them back into page values.
  var VIEW_TYPES = {
    Int8Array: Int8Array, Uint8Array: Uint8Array, Uint8ClampedArray: Uint8ClampedArray,
    Int16Array: Int16Array, Uint16Array: Uint16Array, Int32Array: Int32Array,
    Uint32Array: Uint32Array, Float32Array: Float32Array, Float64Array: Float64Array
  };

  function reviveValue(key, value) {
    if (value === null || typeof value !== 'object' || Array.isArray(value)) return value;
    if ('$date' in value) return new Date(value.$date);
    if ('$bin' in value) {
      var bytes = fromHex(value.$bin);
      if (value.$type === 'ArrayBuffer' || !VIEW_TYPES[value.$type]) return bytes.buffer;
      var View = VIEW_TYPES[value.$type];
      return new View(bytes.buffer, 0, bytes.byteLength / View.BYTES_PER_ELEMENT);
    }
    if ('$map' in value) return new Map(value.$map);
    if ('$set' in value) return new Set(value.$set);
    if ('$num' in value) return Number(value.$num);
    if ('$undef' in value) return undefined;
    return value;
  }

  // reviveValue applied bottom-up over a parsed JSON tree.
  function reviveDeep(node) {
    if (Array.isArray(node)) {
      for (var i = 0; i < node.length; i++) node[i] = reviveDeep(node[i]);
      return node;
    }
    if (node === null || typeof node !== 'object') return node;
    for (var key in node) node[key] = reviveDeep(node[key]);
    return reviveValue(key, node);
  }

  // A value as the record stores it: JSON text with the same tags.
  function encodeValue(value) {
    var text;
    try {
      text = JSON.stringify(value, function (key, v) {
        var raw = this[key];
        if (raw instanceof Date) return { $date: raw.getTime() };
        if (raw instanceof ArrayBuffer) return { $bin: toHex(new Uint8Array(raw)), $type: 'ArrayBuffer' };
        if (ArrayBuffer.isView(raw)) {
          var type = 'Uint8Array';
          for (var name in VIEW_TYPES) if (raw instanceof VIEW_TYPES[name]) type = name;
          return { $bin: toHex(new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength)), $type: type };
        }
        if (raw instanceof Map) return { $map: Array.from(raw.entries()) };
        if (raw instanceof Set) return { $set: Array.from(raw.values()) };
        if (typeof raw === 'function' || typeof raw === 'symbol') {
          throw new DOMException('The object could not be cloned.', 'DataCloneError');
        }
        return v;
      });
    } catch (e) {
      if (e instanceof DOMException) throw e;
      throw new DOMException('The object could not be cloned.', 'DataCloneError');
    }
    return text === undefined ? '{"$undef":true}' : text;
  }

  define(window, '__celeris_clone', {
    encode: encodeValue,
    decode: function (text) { return reviveDeep(JSON.parse(text)); },
    reviveValue: reviveValue,
    reviveDeep: reviveDeep,
    toHex: toHex,
    fromHex: fromHex
  });
})();
