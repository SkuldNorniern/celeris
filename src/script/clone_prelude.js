// Structured-clone encoding for values that cross a boundary as text:
// IndexedDB records and messages to and from workers. JSON with tags for the
// types JSON cannot carry (Date, binary, Map, Set, undefined, non-finite keys).
(function () {
  function define(target, name, value) {
    if (target[name] === undefined) target[name] = value;
  }

  // The host converts natively; the loops are only a fallback for a host without it.
  function toHex(bytes) {
    if (typeof __celeris_hex_encode === 'function') return __celeris_hex_encode(bytes);
    var out = '';
    for (var i = 0; i < bytes.length; i++) out += ('0' + bytes[i].toString(16)).slice(-2);
    return out;
  }

  function fromHex(text) {
    if (typeof __celeris_hex_decode === 'function') return __celeris_hex_decode(text);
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
    // Undo the key escaping of encode: '$$k' was the page's key '$k'.
    var keys = Object.keys(value);
    if (keys.some(function (k) { return k.charAt(0) === '$' && k.charAt(1) === '$'; })) {
      var plain = {};
      keys.forEach(function (k) { plain[k.charAt(0) === '$' && k.charAt(1) === '$' ? k.slice(1) : k] = value[k]; });
      return plain;
    }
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

  // A value as the record stores it: JSON text with the same tags. This walks
  // the value itself: JSON.stringify would not take the replacer's object results.
  function encodeValue(value) {
    var stack = [];
    function cloneError() {
      return new DOMException('The object could not be cloned.', 'DataCloneError');
    }
    function tagged(fields) {
      return '{' + Object.keys(fields).map(function (k) {
        return JSON.stringify(k) + ':' + fields[k];
      }).join(',') + '}';
    }
    function encodeKey(k) {
      return k.charAt(0) === '$' ? '$' + k : k;
    }
    function encode(v) {
      if (v === undefined) return '{"$undef":true}';
      if (v === null) return 'null';
      if (typeof v === 'boolean') return v ? 'true' : 'false';
      if (typeof v === 'number') {
        if (v !== v) return '{"$num":"NaN"}';
        if (v === Infinity) return '{"$num":"Infinity"}';
        if (v === -Infinity) return '{"$num":"-Infinity"}';
        return v === 0 ? '0' : String(v);
      }
      if (typeof v === 'string') return JSON.stringify(v);
      if (typeof v === 'function' || typeof v === 'symbol') throw cloneError();
      if (v instanceof Date) return tagged({ $date: v.getTime() === v.getTime() ? String(v.getTime()) : '"NaN"' });
      if (v instanceof ArrayBuffer) return tagged({ $bin: JSON.stringify(toHex(new Uint8Array(v))), $type: '"ArrayBuffer"' });
      if (ArrayBuffer.isView(v)) {
        var type = 'Uint8Array';
        for (var name in VIEW_TYPES) if (v instanceof VIEW_TYPES[name]) type = name;
        return tagged({ $bin: JSON.stringify(toHex(new Uint8Array(v.buffer, v.byteOffset, v.byteLength))), $type: JSON.stringify(type) });
      }
      if (stack.indexOf(v) >= 0) throw cloneError();
      stack.push(v);
      var out;
      if (v instanceof Map) {
        out = tagged({ $map: '[' + Array.from(v.entries()).map(function (pair) { return '[' + encode(pair[0]) + ',' + encode(pair[1]) + ']'; }).join(',') + ']' });
      } else if (v instanceof Set) {
        out = tagged({ $set: '[' + Array.from(v.values()).map(encode).join(',') + ']' });
      } else if (Array.isArray(v)) {
        out = '[' + Array.from(v, function (item) { return encode(item); }).join(',') + ']';
      } else {
        out = '{' + Object.keys(v).map(function (k) {
          return JSON.stringify(encodeKey(k)) + ':' + encode(v[k]);
        }).join(',') + '}';
      }
      stack.pop();
      return out;
    }
    return encode(value);
  }

  // structuredClone: the value through the same encoding messages use.
  define(window, 'structuredClone', function structuredClone(value) {
    return reviveDeep(JSON.parse(encodeValue(value)));
  });

  define(window, '__celeris_clone', {
    encode: encodeValue,
    decode: function (text) { return reviveDeep(JSON.parse(text)); },
    reviveValue: reviveValue,
    reviveDeep: reviveDeep,
    toHex: toHex,
    fromHex: fromHex
  });
})();
