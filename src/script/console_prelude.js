// The page's console: every message goes to the host with its level, and values are shown the way
// developer tools show them.
(function () {
  var send = __celeris_console, wrap = document.__celeris_wrap;
  var slice = Array.prototype.slice, tagOf = Object.prototype.toString, describe = Object.getOwnPropertyDescriptor, keysOf = Object.keys, parentOf = Object.getPrototypeOf;
  var MAX_ITEMS = 100, MAX_LINES = 200, MAX_TEXT = 10000;

  function clip(text, most) { return text.length > most ? text.slice(0, most) + '…' : text; }
  function quoted(text) { return "'" + clip(text, 200).replace(/\\/g, '\\\\').replace(/'/g, "\\'").replace(/\n/g, '\\n') + "'"; }
  function nameOf(value) {
    var proto = parentOf(value);
    if (proto === null) return '[Object: null prototype]';
    var made = describe(proto, 'constructor');
    return made && typeof made.value === 'function' && made.value.name || tagOf.call(value).slice(8, -1);
  }
  function element(node) {
    var text = '<' + node.localName;
    ['id', 'class', 'name', 'href', 'src'].forEach(function (name) {
      var value = node.getAttribute(name);
      if (value) text += ' ' + name + '="' + clip(value, 60) + '"';
    });
    return text + '>';
  }
  // A value without looking inside it, or undefined for one with parts.
  function plain(value) {
    if (value === null) return 'null';
    switch (typeof value) {
      case 'string': return quoted(value);
      case 'number': return Object.is(value, -0) ? '-0' : String(value);
      case 'bigint': return value + 'n';
      case 'symbol': return value.toString();
      case 'function': return (/^class\b/.test(Function.prototype.toString.call(value)) ? 'class ' : 'ƒ ') + (value.name || '(anonymous)');
      case 'object': break;
      default: return String(value);
    }
    if (value instanceof Error) return value.stack ? String(value.stack) : value.name + ': ' + value.message;
    if (value instanceof RegExp) return String(value);
    if (value instanceof Date) return isNaN(value) ? 'Invalid Date' : value.toISOString();
    if (typeof Node === 'function' && value instanceof Node) {
      if (value.nodeType === 1) return element(value);
      return value.nodeName + (value.nodeType === 3 ? ' ' + quoted(value.data) : '');
    }
  }
  // What an object holds: [name, value text maker] pairs, and what its brackets are.
  function parts(value) {
    var out = [], array = Array.isArray(value) || ArrayBuffer.isView(value) && !(value instanceof DataView);
    if (array) {
      for (var i = 0; i < value.length && i < MAX_ITEMS; i++) out.push([null, value[i], !(i in value)]);
      if (value.length > MAX_ITEMS) out.push([null, null, false, '… ' + (value.length - MAX_ITEMS) + ' more']);
      return { open: '[', close: ']', name: (nameOf(value) === 'Array' ? '' : nameOf(value)) + '(' + value.length + ') ', items: out };
    }
    var kind = tagOf.call(value);
    if (value instanceof Map || value instanceof Set) {
      var map = value instanceof Map;
      value.forEach(function (item, key) { if (out.length < MAX_ITEMS) out.push([map ? show(key, 1) + ' => ' : null, item]); });
      return { open: '{', close: '}', name: nameOf(value) + '(' + value.size + ') ', items: out };
    }
    keysOf(value).slice(0, MAX_ITEMS).forEach(function (key) {
      var held = describe(value, key);
      out.push([(/^[\w$]+$/.test(key) ? key : quoted(key)) + ': ', held && held.value, false, held && held.get ? '(...)' : undefined]);
    });
    var name = nameOf(value);
    return { open: '{', close: '}', name: name === 'Object' && kind === '[object Object]' ? '' : name + ' ', items: out };
  }
  function show(value, depth) {
    var text = plain(value);
    if (text !== undefined) return text;
    var held = parts(value);
    if (depth <= 0) return held.name ? held.name.trim() : '{…}';
    var shown = held.items.slice(0, held.open === '[' ? 20 : 6).map(function (item) {
      return (item[0] || '') + (item[3] || (item[2] ? 'empty' : clip(show(item[1], depth - 1), 100)));
    });
    if (shown.length < held.items.length) shown.push('…');
    return held.name + held.open + shown.join(', ') + held.close;
  }
  // The same over several lines, for the opened message.
  function full(value, depth, indent, around, budget) {
    var text = plain(value);
    if (text !== undefined) return text;
    if (around.indexOf(value) >= 0) return '[Circular]';
    var held = parts(value);
    if (depth <= 0 || held.items.length === 0) return held.items.length ? show(value, 0) : held.name + held.open + held.close;
    var inner = indent + '  ', lines = [];
    around.push(value);
    for (var i = 0; i < held.items.length; i++) {
      if (--budget.lines < 0) { lines.push(inner + '…'); break; }
      var item = held.items[i];
      lines.push(inner + (item[0] || '') + (item[3] || (item[2] ? 'empty' : full(item[1], depth - 1, inner, around, budget))));
    }
    around.pop();
    return held.name + held.open + '\n' + lines.join('\n') + '\n' + indent + held.close;
  }
  function hasParts(value) { return value !== null && typeof value === 'object' && plain(value) === undefined; }
  function safely(work, value) { try { return work(); } catch (_) { try { return String(value); } catch (_) { return '[object]'; } } }

  function message(args) {
    var rest = slice.call(args), out = [];
    if (typeof rest[0] === 'string' && rest.length > 1 && rest[0].indexOf('%') >= 0) {
      var text = rest.shift().replace(/%([sdifoOc%])/g, function (whole, kind) {
        if (kind === '%') return '%';
        if (!rest.length) return whole;
        var value = rest.shift();
        if (kind === 'c') return '';
        if (kind === 's') return typeof value === 'string' ? value : safely(function () { return show(value, 1); }, value);
        if (kind === 'd' || kind === 'i') return typeof value === 'symbol' ? 'NaN' : typeof value === 'bigint' ? value + 'n' : String(parseInt(value, 10));
        if (kind === 'f') return typeof value === 'symbol' ? 'NaN' : String(parseFloat(value));
        return safely(function () { return show(value, 2); }, value);
      });
      out.push(text);
    }
    var opened = rest.filter(hasParts);
    rest.forEach(function (value) { out.push(typeof value === 'string' ? value : safely(function () { return show(value, 2); }, value)); });
    var line = clip(out.join(' '), MAX_TEXT);
    opened.slice(0, 5).forEach(function (value) {
      var more = safely(function () { return full(value, 3, '', [], { lines: MAX_LINES }); }, value);
      if (more.indexOf('\n') >= 0) line += '\n' + more;
    });
    return clip(line, MAX_TEXT * 4);
  }

  var indent = '', counts = {}, timers = {};
  function say(level, args) {
    var text = message(args);
    send(level, indent ? indent + text.replace(/\n/g, '\n' + indent) : text);
  }
  function set(name, work) { Object.defineProperty(work, 'name', { value: name, configurable: true }); console[name] = work; }
  ['log', 'info', 'warn', 'error', 'debug'].forEach(function (level) {
    set(level, function () { say(level, arguments); });
  });
  set('dir', function (value) { say('log', [value]); });
  set('dirxml', function () { say('log', arguments); });
  set('table', function (rows) {
    if (rows === null || typeof rows !== 'object') return say('log', arguments);
    var columns = [''], lines = [];
    keysOf(rows).slice(0, MAX_ITEMS).forEach(function (key) {
      var row = rows[key], cells = [key];
      if (row !== null && typeof row === 'object') {
        keysOf(row).forEach(function (name) {
          if (columns.indexOf(name) < 0) columns.push(name);
          cells[columns.indexOf(name)] = safely(function () { return show(row[name], 0); }, row);
        });
      } else {
        if (columns.indexOf('Value') < 0) columns.push('Value');
        cells[columns.indexOf('Value')] = show(row, 0);
      }
      lines.push(cells);
    });
    lines.unshift(columns);
    var widths = columns.map(function (_, i) { return Math.min(40, Math.max.apply(null, lines.map(function (line) { return String(line[i] || '').length; }))); });
    send('log', 'table(' + (lines.length - 1) + ')\n' + clip(lines.map(function (line) {
      return columns.map(function (_, i) { return clip(String(line[i] || ''), 40).padEnd(widths[i]); }).join('  ');
    }).join('\n'), MAX_TEXT * 4));
  });
  set('assert', function (held) {
    if (held) return;
    var rest = slice.call(arguments, 1);
    say('error', ['Assertion failed' + (rest.length ? ':' : '')].concat(rest));
  });
  set('trace', function () {
    var stack = String(new Error().stack || '').split('\n').slice(1).filter(function (line) { return line.indexOf('celeris:') < 0; }).join('\n');
    send('log', (arguments.length ? message(arguments) : 'console.trace') + '\n' + stack);
  });
  set('group', function () { if (arguments.length) say('log', arguments); indent += '  '; });
  set('groupCollapsed', function () { if (arguments.length) say('log', arguments); indent += '  '; });
  set('groupEnd', function () { indent = indent.slice(2); });
  set('count', function (label) { label = label === undefined ? 'default' : String(label); counts[label] = (counts[label] || 0) + 1; say('log', [label + ': ' + counts[label]]); });
  set('countReset', function (label) { counts[label === undefined ? 'default' : String(label)] = 0; });
  set('time', function (label) { timers[label === undefined ? 'default' : String(label)] = performance.now(); });
  function passed(label, args) {
    label = label === undefined ? 'default' : String(label);
    if (timers[label] === undefined) return say('warn', ["Timer '" + label + "' does not exist"]);
    say('log', [label + ': ' + (performance.now() - timers[label]).toFixed(2) + ' ms'].concat(slice.call(args, 1)));
  }
  set('timeLog', function (label) { passed(label, arguments); });
  set('timeEnd', function (label) { passed(label, [label]); delete timers[label === undefined ? 'default' : String(label)]; });
  set('clear', function () { send('clear', ''); });

  // Runs what the user typed into the developer tools. `node` is the element they have selected.
  Object.defineProperty(window, '__celeris_inspect_run', { configurable: true, value: function (source, node) {
    var helpers = {
      $0: node ? wrap.call(document, node) : null,
      $: function (selector, root) { return (root || document).querySelector(selector); },
      $$: function (selector, root) { return Array.from((root || document).querySelectorAll(selector)); }
    };
    var lent = Object.keys(helpers).filter(function (name) { return !(name in window); });
    lent.forEach(function (name) { Object.defineProperty(window, name, { configurable: true, writable: true, value: helpers[name] }); });
    var run = eval, waits = /\bawait\b/.test(source);
    function answer(value) { send('result', typeof value === 'string' ? quoted(value) : message([value])); }
    function failed(error) { send('error', 'Uncaught ' + message([error])); }
    try {
      var text = source.trim().replace(/;+$/, ''), value;
      if (waits) {
        try { value = run('(async function () { return (' + text + '\n); })()'); }
        catch (error) { if (!(error instanceof SyntaxError)) throw error; value = run('(async function () {' + source + '\n})()'); }
        value.then(answer, failed);
        return;
      }
      if (text[0] === '{') {
        try { answer(run('(' + text + '\n)')); return; } catch (error) { if (!(error instanceof SyntaxError)) throw error; }
      }
      // What is declared at the prompt stays for the next line.
      answer(run(source.replace(/^\s*(?:let|const)\s/, 'var ')));
    } catch (error) { failed(error); } finally {
      lent.forEach(function (name) { delete window[name]; });
    }
  } });
})();
