// The properties and methods of the HTML element interfaces: attributes read as properties,
// tables, select lists, dialogs and labels.
(function () {
  'use strict';
  function protoOf(name) { return window[name] && window[name].prototype; }
  function property(proto, name, get, set) {
    if (proto) Object.defineProperty(proto, name, { configurable: true, enumerable: true, get: get, set: set });
  }
  function method(proto, name, run) {
    if (proto) Object.defineProperty(proto, name, { configurable: true, enumerable: true, writable: true, value: run });
  }

  // ---- Attributes as properties -------------------------------------------------

  // `name` or `name:attribute`.
  function each(names, act) {
    names.split(' ').forEach(function (entry) {
      var parts = entry.split(':');
      act(parts[0], parts[1] || parts[0].toLowerCase());
    });
  }
  function strings(proto, names) {
    each(names, function (name, attribute) {
      property(proto, name, function () { return this.getAttribute(attribute) || ''; }, function (value) { this.setAttribute(attribute, String(value)); });
    });
  }
  function flags(proto, names) {
    each(names, function (name, attribute) {
      property(proto, name, function () { return this.hasAttribute(attribute); }, function (on) {
        if (on) this.setAttribute(attribute, '');
        else this.removeAttribute(attribute);
      });
    });
  }
  function numbers(proto, names, missing, least) {
    each(names, function (name, attribute) {
      property(proto, name, function () {
        var value = parseInt(this.getAttribute(attribute), 10);
        return value >= least ? value : missing;
      }, function (value) { this.setAttribute(attribute, String(Math.trunc(Number(value)) || 0)); });
    });
  }
  function urls(proto, names) {
    each(names, function (name, attribute) {
      property(proto, name, function () {
        var value = this.getAttribute(attribute);
        if (!value) return '';
        try { return new URL(value, document.baseURI).href; } catch (e) { return value; }
      }, function (value) { this.setAttribute(attribute, String(value)); });
    });
  }
  // One of `known`, else `missing` (no attribute) or `invalid` (another value).
  function choice(proto, name, attribute, known, missing, invalid) {
    property(proto, name, function () {
      var value = this.getAttribute(attribute);
      if (value === null) return missing;
      value = value.toLowerCase();
      return known.indexOf(value) >= 0 ? value : invalid;
    }, function (value) {
      if (value === null && missing === null) this.removeAttribute(attribute);
      else this.setAttribute(attribute, String(value));
    });
  }

  // relList, sandbox and the like: the words of an attribute.
  function TokenList(element, attribute, known) {
    Object.defineProperties(this, { __element: { value: element }, __attribute: { value: attribute }, __known: { value: known } });
  }
  function words(list) { return (list.__element ? list.__element.getAttribute(list.__attribute) || '' : list.value).split(/\s+/).filter(function (word, i, all) { return word && all.indexOf(word) === i; }); }
  function writeWords(list, all) { if (list.__element) list.__element.setAttribute(list.__attribute, all.join(' ')); else list.value = all.join(' '); }
  TokenList.prototype = window.DOMTokenList ? Object.create(DOMTokenList.prototype) : {};
  method(TokenList.prototype, 'contains', function (word) { return words(this).indexOf(String(word)) >= 0; });
  method(TokenList.prototype, 'item', function (index) { return words(this)[index] || null; });
  method(TokenList.prototype, 'add', function () { writeWords(this, words(this).concat(Array.prototype.map.call(arguments, String)).filter(function (word, i, all) { return all.indexOf(word) === i; })); });
  method(TokenList.prototype, 'remove', function () {
    var gone = Array.prototype.map.call(arguments, String);
    writeWords(this, words(this).filter(function (word) { return gone.indexOf(word) < 0; }));
  });
  method(TokenList.prototype, 'toggle', function (word, force) {
    var want = force === undefined ? !this.contains(word) : !!force;
    if (want) this.add(word); else this.remove(word);
    return want;
  });
  method(TokenList.prototype, 'replace', function (old, word) {
    var all = words(this), at = all.indexOf(String(old));
    if (at < 0) return false;
    all[at] = String(word);
    writeWords(this, all);
    return true;
  });
  method(TokenList.prototype, 'supports', function (word) {
    if (!this.__known) throw new TypeError("Failed to execute 'supports' on 'DOMTokenList': DOMTokenList has no supported tokens.");
    return this.__known.indexOf(String(word).toLowerCase()) >= 0; });
  method(TokenList.prototype, 'forEach', function (act, self) { words(this).forEach(function (word, i) { act.call(self, word, i, this); }, this); });
  method(TokenList.prototype, 'toString', function () { return this.value; });
  ['keys', 'values', 'entries'].forEach(function (name) { method(TokenList.prototype, name, function () { return words(this)[name](); }); });
  TokenList.prototype[Symbol.iterator] = TokenList.prototype.values;
  property(TokenList.prototype, 'length', function () { return words(this).length; });
  property(TokenList.prototype, 'value', function () { return this.__element.getAttribute(this.__attribute) || ''; }, function (value) { this.__element.setAttribute(this.__attribute, String(value)); });
  // `classList` has its own object; what it does not do itself is done here.
  (function (own) {
    Object.getOwnPropertyNames(TokenList.prototype).forEach(function (name) {
      if (!Object.prototype.hasOwnProperty.call(own, name)) Object.defineProperty(own, name, Object.getOwnPropertyDescriptor(TokenList.prototype, name));
    });
    own[Symbol.iterator] = TokenList.prototype.values;
    if (window.DOMTokenList) Object.setPrototypeOf(own, DOMTokenList.prototype);
    [own, TokenList.prototype].forEach(function (proto) {
      for (var i = 0; i < 32; i++) (function (at) {
        Object.defineProperty(proto, at, { configurable: true, get: function () { return words(this)[at]; } });
      })(i);
    });
  })(Object.getPrototypeOf(document.createElement('p').classList));
  function tokens(proto, name, attribute, known) {
    var lists = new WeakMap();
    property(proto, name, function () {
      if (!lists.has(this)) lists.set(this, new TokenList(this, attribute, known));
      return lists.get(this);
    }, function (value) { this.setAttribute(attribute, String(value)); });
  }

  var html = protoOf('HTMLElement'), element = window.Element.prototype;
  strings(element, 'slot');
  tokens(element, 'part', 'part', []);
  method(element, 'webkitMatchesSelector', function (selector) { return this.matches(selector); });
  method(element, 'getElementsByTagNameNS', function (namespace, name) { return this.getElementsByTagName(name); });
  // The ARIA attributes: null without one.
  ('Atomic AutoComplete BrailleLabel BrailleRoleDescription Busy Checked ColCount ColIndex ColIndexText ColSpan Current Description Disabled ' +
    'Expanded HasPopup Hidden Invalid KeyShortcuts Label Level Live Modal MultiLine MultiSelectable Orientation Placeholder PosInSet Pressed ReadOnly ' +
    'Relevant Required RoleDescription RowCount RowIndex RowIndexText RowSpan Selected SetSize Sort ValueMax ValueMin ValueNow ValueText').split(' ').forEach(function (name) {
    var attribute = 'aria-' + name.toLowerCase();
    property(element, 'aria' + name, function () { return this.getAttribute(attribute); }, function (value) {
      if (value === null || value === undefined) this.removeAttribute(attribute);
      else this.setAttribute(attribute, String(value));
    });
  });
  strings(html, 'nonce enterKeyHint inputMode');
  property(html, 'translate', function () {
    var said = this.closest('[translate]');
    return !said || said.getAttribute('translate').toLowerCase() !== 'no';
  }, function (on) { this.setAttribute('translate', on ? 'yes' : 'no'); });
  method(element, 'checkVisibility', function (options) {
    if (!this.isConnected || getComputedStyle(this).display === 'contents') return false;
    for (var at = this; at && at.nodeType === 1; at = at.__celerisUp) {
      var style = getComputedStyle(at);
      if (style.display === 'none') return false;
      if (options && (options.opacityProperty || options.checkOpacity) && Number(style.opacity) === 0) return false;
    }
    return !(options && (options.visibilityProperty || options.checkVisibilityCSS) && getComputedStyle(this).visibility !== 'visible');
  });

  var crossOrigin = ['anonymous', 'use-credentials'];
  ['HTMLImageElement', 'HTMLScriptElement', 'HTMLLinkElement', 'HTMLMediaElement', 'HTMLVideoElement', 'HTMLAudioElement'].forEach(function (name) {
    choice(protoOf(name), 'crossOrigin', 'crossorigin', crossOrigin, null, 'anonymous');
  });
  ['HTMLImageElement', 'HTMLScriptElement', 'HTMLLinkElement'].forEach(function (name) {
    choice(protoOf(name), 'fetchPriority', 'fetchpriority', ['high', 'low', 'auto'], 'auto', 'auto');
    strings(protoOf(name), 'referrerPolicy');
  });
  ['HTMLImageElement', 'HTMLIFrameElement'].forEach(function (name) {
    choice(protoOf(name), 'loading', 'loading', ['lazy', 'eager'], 'eager', 'eager');
  });
  strings(protoOf('HTMLImageElement'), 'srcset sizes useMap border align');
  numbers(protoOf('HTMLImageElement'), 'hspace vspace', 0, 0);
  flags(protoOf('HTMLImageElement'), 'isMap');
  choice(protoOf('HTMLImageElement'), 'decoding', 'decoding', ['sync', 'async', 'auto'], 'auto', 'auto');
  strings(protoOf('HTMLSourceElement'), 'srcset sizes media');
  strings(protoOf('HTMLMetaElement'), 'httpEquiv:http-equiv content media scheme');
  strings(protoOf('HTMLAnchorElement'), 'download ping hreflang referrerPolicy charset coords shape rev');
  strings(protoOf('HTMLAreaElement'), 'download ping referrerPolicy coords shape');
  flags(protoOf('HTMLAreaElement'), 'noHref');
  property(protoOf('HTMLAnchorElement'), 'text', function () { return this.textContent; }, function (text) { this.textContent = text; });
  var linkTypes = ['noreferrer', 'noopener', 'opener'];
  tokens(protoOf('HTMLAnchorElement'), 'relList', 'rel', linkTypes);
  tokens(protoOf('HTMLAreaElement'), 'relList', 'rel', linkTypes);
  tokens(protoOf('HTMLFormElement'), 'relList', 'rel', linkTypes);
  tokens(protoOf('HTMLLinkElement'), 'relList', 'rel', ['alternate', 'dns-prefetch', 'icon', 'manifest', 'modulepreload', 'preconnect', 'prefetch', 'preload', 'stylesheet']);
  strings(protoOf('HTMLLinkElement'), 'media hreflang as integrity imageSrcset imageSizes charset rev');
  flags(protoOf('HTMLScriptElement'), 'defer noModule');
  strings(protoOf('HTMLScriptElement'), 'charset integrity event');
  property(protoOf('HTMLScriptElement'), 'text', function () {
    return Array.prototype.map.call(this.childNodes, function (node) { return node.nodeType === 3 ? node.data : ''; }).join('');
  }, function (text) { this.textContent = text; });
  // A script a page makes is async until told otherwise; `__celerisAsync` keeps what it was told.
  property(protoOf('HTMLScriptElement'), 'async', function () {
    return this.__celerisAsync !== undefined ? this.__celerisAsync : this.hasAttribute('async') || !this.isConnected;
  }, function (on) {
    Object.defineProperty(this, '__celerisAsync', { value: !!on, configurable: true });
    if (on) this.setAttribute('async', ''); else this.removeAttribute('async');
  });
  strings(protoOf('HTMLStyleElement'), 'media');
  strings(protoOf('HTMLIFrameElement'), 'srcdoc allow referrerPolicy scrolling frameBorder marginWidth marginHeight align');
  flags(protoOf('HTMLIFrameElement'), 'allowFullscreen');
  tokens(protoOf('HTMLIFrameElement'), 'sandbox', 'sandbox', ['allow-forms', 'allow-modals', 'allow-popups', 'allow-popups-to-escape-sandbox',
    'allow-same-origin', 'allow-scripts', 'allow-top-navigation', 'allow-top-navigation-by-user-activation']);
  urls(protoOf('HTMLVideoElement'), 'poster');
  urls(protoOf('HTMLObjectElement'), 'data');
  strings(protoOf('HTMLObjectElement'), 'useMap');
  ['HTMLQuoteElement', 'HTMLModElement'].forEach(function (name) { urls(protoOf(name), 'cite'); });
  strings(protoOf('HTMLModElement'), 'dateTime');
  strings(protoOf('HTMLTimeElement'), 'dateTime');
  strings(protoOf('HTMLBodyElement'), 'bgColor text link vLink aLink background');
  strings(protoOf('HTMLHtmlElement'), 'version');
  numbers(protoOf('HTMLTableColElement'), 'span', 1, 1);
  numbers(protoOf('HTMLOListElement'), 'start', 1, -Infinity);
  flags(protoOf('HTMLOListElement'), 'reversed compact');
  property(protoOf('HTMLMapElement'), 'areas', function () { return this.querySelectorAll('area'); });

  // ---- Form controls --------------------------------------------------------------

  var input = protoOf('HTMLInputElement'), area = protoOf('HTMLTextAreaElement'), select = protoOf('HTMLSelectElement'),
    button = protoOf('HTMLButtonElement'), form = protoOf('HTMLFormElement');
  var inputTypes = ['hidden', 'text', 'search', 'tel', 'url', 'email', 'password', 'date', 'month', 'week', 'time', 'datetime-local',
    'number', 'range', 'color', 'checkbox', 'radio', 'file', 'submit', 'image', 'reset', 'button'];
  choice(input, 'type', 'type', inputTypes, 'text', 'text');
  choice(button, 'type', 'type', ['submit', 'reset', 'button'], 'submit', 'submit');
  property(select, 'type', function () { return this.hasAttribute('multiple') ? 'select-multiple' : 'select-one'; });
  property(area, 'type', function () { return 'textarea'; });
  property(protoOf('HTMLFieldSetElement'), 'type', function () { return 'fieldset'; });
  property(protoOf('HTMLOutputElement'), 'type', function () { return 'output'; });
  var enctypes = ['application/x-www-form-urlencoded', 'multipart/form-data', 'text/plain'];
  ['enctype', 'encoding'].forEach(function (name) { choice(form, name, 'enctype', enctypes, enctypes[0], enctypes[0]); });
  choice(form, 'method', 'method', ['get', 'post', 'dialog'], 'get', 'get');
  choice(form, 'autocomplete', 'autocomplete', ['on', 'off'], 'on', 'on');
  strings(form, 'acceptCharset:accept-charset');
  flags(form, 'noValidate');
  property(form, 'action', function () {
    var action = this.getAttribute('action');
    try { return action ? new URL(action, document.baseURI).href : document.URL; } catch (e) { return action; }
  }, function (url) { this.setAttribute('action', String(url)); });
  property(form, 'length', function () { return this.elements.length; });
  [input, area].forEach(function (proto) {
    numbers(proto, 'maxLength minLength', -1, 0);
    strings(proto, 'autocomplete dirName');
  });
  strings(select, 'autocomplete');
  numbers(input, 'size', 20, 1);
  numbers(select, 'size', 0, 0);
  numbers(area, 'rows', 2, 1);
  numbers(area, 'cols', 20, 1);
  strings(area, 'wrap');
  property(area, 'textLength', function () { return this.value.length; });
  strings(input, 'step min max pattern accept align useMap');
  [input, button].forEach(function (proto) {
    property(proto, 'formAction', function () {
      var action = this.getAttribute('formaction');
      try { return action ? new URL(action, document.baseURI).href : document.URL; } catch (e) { return action; }
    }, function (url) { this.setAttribute('formaction', String(url)); });
    choice(proto, 'formEnctype', 'formenctype', enctypes, '', enctypes[0]);
    choice(proto, 'formMethod', 'formmethod', ['get', 'post', 'dialog'], '', 'get');
    strings(proto, 'formTarget');
    flags(proto, 'formNoValidate');
  });
  flags(html, 'autofocus');
  flags(input, 'defaultChecked:checked');
  flags(window.HTMLImageElement && protoOf('HTMLOptGroupElement'), 'disabled');
  strings(protoOf('HTMLOptGroupElement'), 'label');
  property(input, 'list', function () {
    var id = this.getAttribute('list'), list = id ? document.getElementById(id) : null;
    return list && list.tagName === 'DATALIST' ? list : null;
  });
  var half = new WeakSet();
  property(input, 'indeterminate', function () { return half.has(this); }, function (on) { if (on) half.add(this); else half.delete(this); });

  function FileList() { throw new TypeError('Illegal constructor'); }
  method(FileList.prototype, 'item', function (index) { return this[index] || null; });
  property(FileList.prototype, 'length', function () { return Object.keys(this).length; });
  FileList.prototype[Symbol.iterator] = Array.prototype[Symbol.iterator];
  if (!window.FileList) Object.defineProperty(window, 'FileList', { value: FileList, writable: true, configurable: true });
  var chosen = new WeakMap();
  property(input, 'files', function () {
    if (this.type !== 'file') return null;
    if (!chosen.has(this)) chosen.set(this, Object.create(FileList.prototype));
    return chosen.get(this);
  }, function (files) { if (files !== null) chosen.set(this, files); });

  // The number a control's text stands for; dates count in milliseconds.
  function asNumber(type, text) {
    if (type === 'number' || type === 'range') return text === '' ? NaN : Number(text);
    var time = type === 'date' ? Date.parse(text + 'T00:00:00Z') : type === 'month' ? null : type === 'datetime-local' ? Date.parse(text + 'Z')
      : type === 'time' ? Date.parse('1970-01-01T' + text + 'Z') : NaN;
    if (type === 'month') {
      var parts = /^(\d{4,})-(\d\d)$/.exec(text);
      return parts ? (Number(parts[1]) - 1970) * 12 + Number(parts[2]) - 1 : NaN;
    }
    return time;
  }
  function asText(type, number) {
    if (type === 'number' || type === 'range') return String(number);
    if (type === 'month') return new Date(Date.UTC(1970, number, 1)).toISOString().slice(0, 7);
    var text = new Date(number).toISOString();
    if (type === 'date') return text.slice(0, 10);
    text = text.slice(0, -1).replace(/\.000$/, '').replace(/^(.*T\d\d:\d\d):00$/, '$1');
    return type === 'time' ? text.slice(11) : text;
  }
  var counted = /^(number|range|date|month|time|datetime-local)$/;
  property(input, 'valueAsNumber', function () { return asNumber(this.type, this.value); }, function (number) {
    if (!counted.test(this.type)) throw new DOMException("Failed to set the 'valueAsNumber' property on 'HTMLInputElement': This input element does not support Number values.", 'InvalidStateError');
    this.value = isNaN(number) ? '' : asText(this.type, number);
  });
  property(input, 'valueAsDate', function () {
    if (!/^(date|month|time)$/.test(this.type)) return null;
    var number = asNumber(this.type, this.value);
    return isNaN(number) ? null : new Date(this.type === 'month' ? Date.UTC(1970, number, 1) : number);
  }, function (date) {
    if (!date) { this.value = ''; return; }
    this.value = this.type === 'month' ? date.toISOString().slice(0, 7) : asText(this.type, date.getTime());
  });
  function stepBy(field, count) {
    var type = field.type;
    if (!counted.test(type)) throw new DOMException('This form element is not steppable.', 'InvalidStateError');
    var unit = type === 'date' ? 86400000 : type === 'time' || type === 'datetime-local' ? 1000 : 1;
    var step = (parseFloat(field.step) || (unit === 1000 ? 60 : 1)) * unit;
    var min = field.min === '' ? (type === 'range' ? 0 : NaN) : asNumber(type, field.min), max = field.max === '' ? (type === 'range' ? 100 : NaN) : asNumber(type, field.max);
    var now = asNumber(type, field.value);
    if (isNaN(now)) now = 0;
    var base = isNaN(min) ? 0 : min;
    // From between two steps to the next one in that direction.
    var steps = (now - base) / step, whole = Math.round(steps);
    if (Math.abs(steps - whole) > 1e-9) { whole = count > 0 ? Math.floor(steps) : Math.ceil(steps); }
    var next = Number((base + (whole + count) * step).toPrecision(15));
    if (!isNaN(max) && next > max) next = base + Math.floor((max - base) / step + 1e-9) * step;
    if (!isNaN(min) && next < min) next = min;
    field.value = asText(type, next);
  }
  // Opening a `<details>` closes the others of its name, and tells the page a little later.
  var toggled = new WeakMap();
  property(protoOf('HTMLDetailsElement'), 'open', function () { return this.hasAttribute('open'); }, function (on) {
    var was = this.hasAttribute('open'), details = this;
    if (was === !!on) return;
    if (!on) this.removeAttribute('open');
    else {
      this.setAttribute('open', '');
      var name = this.getAttribute('name');
      if (name) Array.prototype.forEach.call(this.getRootNode().querySelectorAll('details[name][open]'), function (other) {
        if (other !== details && other.getAttribute('name') === name) other.open = false;
      });
    }
    var before = toggled.get(this);
    toggled.set(this, before || (was ? 'open' : 'closed'));
    if (before) return;
    setTimeout(function () {
      var from = toggled.get(details);
      toggled.delete(details);
      details.dispatchEvent(new ToggleEvent('toggle', { oldState: from, newState: details.open ? 'open' : 'closed' }));
    }, 0);
  });
  strings(protoOf('HTMLDetailsElement'), 'name');
  method(input, 'stepUp', function (count) { stepBy(this, count === undefined ? 1 : Math.trunc(count)); });
  method(input, 'stepDown', function (count) { stepBy(this, -(count === undefined ? 1 : Math.trunc(count))); });

  // Labels and what they label.
  var labelable = 'button,input:not([type=hidden]),meter,output,progress,select,textarea';
  property(protoOf('HTMLLabelElement'), 'control', function () {
    var name = this.getAttribute('for');
    if (name === null) return this.querySelector(labelable);
    var control = document.getElementById(name);
    return control && control.matches(labelable) ? control : null;
  });
  property(protoOf('HTMLLabelElement'), 'form', function () { return this.control ? this.control.form : null; });
  property(protoOf('HTMLLegendElement'), 'form', function () { return this.parentNode && this.parentNode.tagName === 'FIELDSET' ? this.parentNode.form : null; });
  [input, area, select, button, protoOf('HTMLMeterElement'), protoOf('HTMLOutputElement'), protoOf('HTMLProgressElement')].forEach(function (proto) {
    property(proto, 'labels', function () {
      if (this.type === 'hidden') return null;
      var control = this;
      return Array.prototype.filter.call(document.querySelectorAll('label'), function (label) { return label.control === control; });
    });
  });
  ['HTMLFieldSetElement', 'HTMLOutputElement', 'HTMLObjectElement'].forEach(function (name) {
    property(protoOf(name), 'form', function () {
      var id = this.getAttribute('form');
      return id ? document.getElementById(id) : this.closest('form');
    });
  });

  method(select, 'item', function (index) { return this.options[index] || null; });
  method(select, 'namedItem', function (name) {
    return Array.prototype.find.call(this.options, function (option) { return option.id === name || option.getAttribute('name') === name; }) || null;
  });
  method(select, 'add', function (option, before) {
    if (typeof before === 'number') before = this.options[before];
    if (before && before.parentNode) before.parentNode.insertBefore(option, before);
    else this.appendChild(option);
  });
  method(select, 'remove', function (index) {
    if (arguments.length === 0) { element.remove.call(this); return; }
    var option = this.options[index];
    if (option) option.parentNode.removeChild(option);
  });
  property(protoOf('HTMLOptionElement'), 'index', function () {
    var owner = this.closest('select');
    return owner ? Math.max(0, Array.prototype.indexOf.call(owner.options, this)) : 0;
  });
  property(protoOf('HTMLOptionElement'), 'form', function () { var owner = this.closest('select'); return owner ? owner.form : null; });

  function amount(proto, name, missing) {
    property(proto, name, function () {
      var value = parseFloat(this.getAttribute(name));
      return isNaN(value) ? (typeof missing === 'function' ? missing(this) : missing) : value;
    }, function (value) { this.setAttribute(name, String(Number(value))); });
  }
  var progress = protoOf('HTMLProgressElement'), meter = protoOf('HTMLMeterElement');
  amount(progress, 'max', 1);
  amount(progress, 'value', 0);
  property(progress, 'position', function () { return this.hasAttribute('value') ? Math.min(1, this.value / this.max) : -1; });
  amount(meter, 'min', 0);
  amount(meter, 'max', 1);
  amount(meter, 'value', 0);
  amount(meter, 'low', function (m) { return m.min; });
  amount(meter, 'high', function (m) { return m.max; });
  amount(meter, 'optimum', function (m) { return (m.min + m.max) / 2; });
  var output = protoOf('HTMLOutputElement');
  property(output, 'value', function () { return this.textContent; }, function (text) { this.textContent = text; });
  property(output, 'defaultValue', function () { return this.textContent; }, function (text) { this.textContent = text; });

  // ---- Tables ---------------------------------------------------------------------

  var table = protoOf('HTMLTableElement'), section = protoOf('HTMLTableSectionElement'), row = protoOf('HTMLTableRowElement'), cell = protoOf('HTMLTableCellElement');
  strings(table, 'align bgColor border cellPadding cellSpacing frame rules summary');
  strings(row, 'align bgColor vAlign ch:char chOff:charoff');
  strings(section, 'align vAlign ch:char chOff:charoff');
  strings(cell, 'abbr align axis bgColor ch:char chOff:charoff headers scope vAlign');
  flags(cell, 'noWrap');
  numbers(cell, 'colSpan', 1, 1);
  numbers(cell, 'rowSpan', 1, 0);
  strings(protoOf('HTMLTableCaptionElement'), 'align');

  function childrenOf(node, tags) {
    var found = Array.prototype.filter.call(node.children, function (child) { return tags.indexOf(child.tagName) >= 0; });
    found.item = function (index) { return this[index] || null; };
    found.namedItem = function (name) { return this.find(function (one) { return one.id === name || one.getAttribute('name') === name; }) || null; };
    return found;
  }
  function firstOf(node, tag) { return childrenOf(node, [tag])[0] || null; }
  function indexError(name, index) { return new DOMException("Failed to execute '" + name + "': The index provided (" + index + ") is out of range.", 'IndexSizeError'); }
  // In the document's order, but the head's rows come first and the foot's last.
  function rowsOf(node) {
    var head = [], body = [], foot = [];
    Array.prototype.forEach.call(node.children, function (child) {
      if (child.tagName === 'TR') body.push(child);
      else if (/^T(HEAD|BODY|FOOT)$/.test(child.tagName)) {
        var into = child.tagName === 'THEAD' ? head : child.tagName === 'TFOOT' ? foot : body;
        into.push.apply(into, childrenOf(child, ['TR']));
      }
    });
    var all = head.concat(body, foot);
    all.item = function (index) { return this[index] || null; };
    return all;
  }
  property(table, 'rows', function () { return rowsOf(this); });
  property(table, 'tBodies', function () { return childrenOf(this, ['TBODY']); });
  function part(name, tag, insert) {
    property(table, name, function () { return firstOf(this, tag); }, function (node) {
      if (node && node.tagName !== tag) throw new (node.nodeType ? DOMException : TypeError)('Not a <' + tag.toLowerCase() + '> element.', 'HierarchyRequestError');
      var old = firstOf(this, tag);
      if (old) this.removeChild(old);
      if (node) insert(this, node);
    });
    var title = tag === 'CAPTION' ? 'Caption' : tag === 'THEAD' ? 'THead' : 'TFoot';
    method(table, 'create' + title, function () {
      var node = firstOf(this, tag);
      if (!node) { node = document.createElement(tag); insert(this, node); }
      return node;
    });
    method(table, 'delete' + title, function () {
      var node = firstOf(this, tag);
      if (node) this.removeChild(node);
    });
  }
  part('caption', 'CAPTION', function (owner, node) { owner.insertBefore(node, owner.firstChild); });
  part('tHead', 'THEAD', function (owner, node) {
    var before = Array.prototype.find.call(owner.children, function (child) { return child.tagName !== 'CAPTION' && child.tagName !== 'COLGROUP'; });
    owner.insertBefore(node, before || null);
  });
  part('tFoot', 'TFOOT', function (owner, node) { owner.appendChild(node); });
  method(table, 'createTBody', function () {
    var made = document.createElement('tbody'), bodies = this.tBodies, last = bodies[bodies.length - 1];
    this.insertBefore(made, last ? last.nextSibling : null);
    return made;
  });
  method(table, 'insertRow', function (index) {
    if (index === undefined) index = -1;
    var rows = rowsOf(this);
    if (index < -1 || index > rows.length) throw indexError('insertRow', index);
    var made = document.createElement('tr');
    if (!rows.length) {
      var bodies = this.tBodies;
      (bodies[bodies.length - 1] || this.appendChild(document.createElement('tbody'))).appendChild(made);
    } else if (index === -1 || index === rows.length) {
      rows[rows.length - 1].parentNode.appendChild(made);
    } else {
      rows[index].parentNode.insertBefore(made, rows[index]);
    }
    return made;
  });
  method(table, 'deleteRow', function (index) {
    var rows = rowsOf(this);
    if (index === -1) { if (!rows.length) return; index = rows.length - 1; }
    if (!(index >= 0 && index < rows.length)) throw indexError('deleteRow', index);
    rows[index].parentNode.removeChild(rows[index]);
  });
  function listOf(proto, name, child, tags, add, remove) {
    property(proto, name, function () { return childrenOf(this, tags); });
    method(proto, add, function (index) {
      var all = this[name];
      if (index === undefined) index = -1;
      if (index < -1 || index > all.length) throw indexError(add, index);
      return this.insertBefore(document.createElement(child), index === -1 ? null : all[index] || null);
    });
    method(proto, remove, function (index) {
      var all = this[name];
      if (index === -1) { if (!all.length) return; index = all.length - 1; }
      if (!(index >= 0 && index < all.length)) throw indexError(remove, index);
      this.removeChild(all[index]);
    });
  }
  listOf(section, 'rows', 'tr', ['TR'], 'insertRow', 'deleteRow');
  listOf(row, 'cells', 'td', ['TD', 'TH'], 'insertCell', 'deleteCell');
  property(row, 'rowIndex', function () { var owner = this.closest('table'); return owner ? rowsOf(owner).indexOf(this) : -1; });
  property(row, 'sectionRowIndex', function () { return this.parentNode ? childrenOf(this.parentNode, ['TR']).indexOf(this) : -1; });
  property(cell, 'cellIndex', function () { return this.parentNode && this.parentNode.tagName === 'TR' ? this.parentNode.cells.indexOf(this) : -1; });

  // ---- Dialogs ----------------------------------------------------------------------

  var dialog = protoOf('HTMLDialogElement');
  var modals = [], answers = new WeakMap(), before = new WeakMap();
  function focusIn(node) {
    before.set(node, document.activeElement);
    var first = node.querySelector('[autofocus]') || node.querySelector('input:not([type=hidden]):not([disabled]),button:not([disabled]),select:not([disabled]),textarea:not([disabled]),a[href],[tabindex]');
    if (first) first.focus();
  }
  property(dialog, 'returnValue', function () { return answers.get(this) || ''; }, function (value) { answers.set(this, String(value)); });
  method(dialog, 'show', function () {
    if (this.open) return;
    this.setAttribute('open', '');
    focusIn(this);
  });
  method(dialog, 'showModal', function () {
    if (this.open) {
      if (modals.indexOf(this) >= 0) return;
      throw new DOMException("Failed to execute 'showModal' on 'HTMLDialogElement': The element already has an 'open' attribute, and therefore cannot be opened modally.", 'InvalidStateError');
    }
    if (!this.isConnected) throw new DOMException("Failed to execute 'showModal' on 'HTMLDialogElement': The element is not in a Document.", 'InvalidStateError');
    modals.push(this);
    this.setAttribute('data-celeris-modal', '');
    this.setAttribute('open', '');
    focusIn(this);
  });
  method(dialog, 'close', function (answer) {
    if (!this.open) return;
    this.removeAttribute('open');
    this.removeAttribute('data-celeris-modal');
    modals = modals.filter(function (one) { return one !== this; }, this);
    if (answer !== undefined) answers.set(this, String(answer));
    var back = before.get(this), closed = this;
    if (back && back !== document.body && back.focus) back.focus();
    setTimeout(function () { closed.dispatchEvent(new Event('close')); }, 0);
  });
  method(dialog, 'requestClose', function (answer) {
    if (this.open && this.dispatchEvent(new Event('cancel', { cancelable: true }))) this.close(answer);
  });
  window.addEventListener('keydown', function (event) {
    var top = modals[modals.length - 1];
    if (event.key === 'Escape' && !event.defaultPrevented && top && top.isConnected) top.requestClose();
  });
  // What a form with method=dialog does when it is submitted.
  window.__celeris_close_dialog = function (formNode, submitterNode) {
    var owner = document.__celeris_wrap(formNode), by = document.__celeris_wrap(submitterNode);
    var around = owner && owner.closest('dialog');
    if (around) around.close(by && by !== owner && by.hasAttribute('value') ? by.getAttribute('value') : undefined);
  };

  // ---- Interfaces and older event methods --------------------------------------------

  ['History', 'Screen', 'StyleSheetList', 'DOMImplementation', 'HTMLFormControlsCollection',
    'HTMLOptionsCollection', 'XMLHttpRequestUpload', 'IdleDeadline', 'XMLDocument', 'VisualViewport'].forEach(function (name) {
    if (name in window) return;
    var made = { [name]: function () { throw new TypeError('Illegal constructor'); } }[name];
    Object.defineProperty(window, name, { value: made, writable: true, configurable: true });
  });
  [['ToggleEvent', { oldState: '', newState: '' }], ['CloseEvent', { code: 0, reason: '', wasClean: false }], ['BeforeUnloadEvent', { returnValue: '' }], ['MediaQueryListEvent', { media: '', matches: false }]].forEach(function (entry) {
    if (entry[0] in window) return;
    var made = { [entry[0]]: function (type, init) {
      var event = Reflect.construct(Event, [type, init], new.target || made);
      Object.keys(entry[1]).forEach(function (key) { event[key] = init && init[key] !== undefined ? init[key] : entry[1][key]; });
      return event;
    } }[entry[0]];
    made.prototype = Object.create(Event.prototype, { constructor: { value: made, writable: true, configurable: true } });
    Object.defineProperty(window, entry[0], { value: made, writable: true, configurable: true });
  });
  function initializer(name, called, fields) {
    method(protoOf(name), called, function (type, bubbles, cancelable) {
      this.initEvent(type, bubbles, cancelable);
      for (var i = 0; i < fields.length; i++) if (arguments[i + 3] !== undefined) this[fields[i]] = arguments[i + 3];
    });
  }
  initializer('UIEvent', 'initUIEvent', ['view', 'detail']);
  initializer('MouseEvent', 'initMouseEvent', ['view', 'detail', 'screenX', 'screenY', 'clientX', 'clientY', 'ctrlKey', 'altKey', 'shiftKey', 'metaKey', 'button', 'relatedTarget']);
  initializer('KeyboardEvent', 'initKeyboardEvent', ['view', 'key', 'location', 'ctrlKey', 'altKey', 'shiftKey', 'metaKey']);
  // The old names of the errors, on the errors too.
  if (window.DOMException) ['INDEX_SIZE', 'DOMSTRING_SIZE', 'HIERARCHY_REQUEST', 'WRONG_DOCUMENT', 'INVALID_CHARACTER', 'NO_DATA_ALLOWED', 'NO_MODIFICATION_ALLOWED',
    'NOT_FOUND', 'NOT_SUPPORTED', 'INUSE_ATTRIBUTE', 'INVALID_STATE', 'SYNTAX', 'INVALID_MODIFICATION', 'NAMESPACE', 'INVALID_ACCESS', 'VALIDATION',
    'TYPE_MISMATCH', 'SECURITY', 'NETWORK', 'ABORT', 'URL_MISMATCH', 'QUOTA_EXCEEDED', 'TIMEOUT', 'INVALID_NODE_TYPE', 'DATA_CLONE'].forEach(function (name, i) {
    [DOMException, DOMException.prototype].forEach(function (holder) {
      if (!(name + '_ERR' in holder)) Object.defineProperty(holder, name + '_ERR', { value: i + 1, enumerable: true });
    });
  });
  method(document, 'queryCommandSupported', function () { return false; });
  method(document, 'queryCommandState', function () { return false; });
  method(document, 'queryCommandEnabled', function () { return false; });
  method(document, 'hasStorageAccess', function () { return Promise.resolve(true); });
  document.fullscreenEnabled = false;
})();
