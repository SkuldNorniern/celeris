// Media elements that play, and MediaSource. The embedder's players do the work, by the host calls
// __celeris_media_supports(type), __celeris_media_open(bytes, video), __celeris_media_append(player,
// buffer, bytes) and __celeris_media(player, action, a, b, c). An element without a source it can
// play keeps the behaviour web_prelude.js gave it.
(function () {
  var proto = window.HTMLMediaElement && window.HTMLMediaElement.prototype;
  var loadFile = window.__celeris_loader;
  delete window.__celeris_loader;
  if (!proto || !window.__celeris_media) return;
  var supports = window.__celeris_media_supports;
  var open = window.__celeris_media_open;
  var append = window.__celeris_media_append;
  var call = window.__celeris_media;
  ['', '_supports', '_open', '_append'].forEach(function (name) { delete window['__celeris_media' + name]; });

  function fire(target, type) { target.dispatchEvent(new Event(type)); }
  function later(work) { setTimeout(work, 0); }
  function fail(name, message) { return new DOMException(message, name); }

  function TimeRanges(flat) {
    Object.defineProperty(this, '__flat', { value: flat });
    Object.defineProperty(this, 'length', { value: flat.length / 2, enumerable: true });
  }
  function rangeEnd(ranges, index, side) {
    if (!(index >= 0 && index < ranges.length)) throw fail('IndexSizeError', 'The index provided (' + index + ') is outside the range.');
    return ranges.__flat[(index | 0) * 2 + side];
  }
  TimeRanges.prototype.start = function (index) { return rangeEnd(this, index, 0); };
  TimeRanges.prototype.end = function (index) { return rangeEnd(this, index, 1); };
  window.TimeRanges = TimeRanges;
  function numbers(text) { return text ? text.split(',').map(Number) : []; }
  function bufferedOf(player, buffer) { return new TimeRanges(numbers(call(player, 'buffered', buffer))); }

  // ---- MediaSource -------------------------------------------------------------

  function target(ctor) {
    ctor.prototype = Object.create(EventTarget.prototype);
    Object.defineProperty(ctor.prototype, 'constructor', { value: ctor, writable: true, configurable: true });
    return ctor;
  }
  function read(proto, name, get, set) {
    Object.defineProperty(proto, name, { configurable: true, enumerable: true, get: get, set: set });
  }
  function hidden(object, value) { Object.defineProperty(object, '__media', { value: value }); }

  // A list of buffers: an array whose changes are told.
  var SourceBufferList = target(function SourceBufferList() { this.length = 0; });
  SourceBufferList.prototype[Symbol.iterator] = Array.prototype[Symbol.iterator];
  function listAdd(list, buffer) {
    list[list.length++] = buffer;
    later(function () { fire(list, 'addsourcebuffer'); });
  }
  function listRemove(list, buffer) {
    var at = Array.prototype.indexOf.call(list, buffer);
    if (at < 0) return;
    Array.prototype.splice.call(list, at, 1);
    later(function () { fire(list, 'removesourcebuffer'); });
  }

  // What a buffer may hold before the page has to remove what has played.
  var MOST = 150 * 1024 * 1024;
  var SourceBuffer = target(function SourceBuffer() { throw new TypeError('Illegal constructor'); });
  function makeBuffer(source, type) {
    var buffer = Object.create(SourceBuffer.prototype);
    hidden(buffer, { source: source, player: source.__media.player, index: call(source.__media.player, 'buffer', /^\s*video\//i.test(type) ? 1 : 0), updating: false, offset: 0, turn: 0, type: type });
    buffer.mode = 'segments';
    buffer.appendWindowStart = 0;
    buffer.appendWindowEnd = Infinity;
    return buffer;
  }
  function usable(buffer) {
    var m = buffer.__media;
    if (Array.prototype.indexOf.call(m.source.sourceBuffers, buffer) < 0) throw fail('InvalidStateError', 'This SourceBuffer has been removed from the parent media source.');
    if (m.updating) throw fail('InvalidStateError', "This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation.");
    if (m.source.__media.state === 'ended') {
      m.source.__media.state = 'open';
      fire(m.source, 'sourceopen');
    }
  }
  // Runs the rest of an operation in a later task, with its events.
  function update(buffer, wrong) {
    var m = buffer.__media;
    m.updating = true;
    var turn = ++m.turn;
    later(function () {
      if (turn !== m.turn) return;
      fire(buffer, 'updatestart');
      if (turn !== m.turn) return;
      m.updating = false;
      fire(buffer, wrong ? 'error' : 'update');
      fire(buffer, 'updateend');
      if (wrong) {
        console.warn('media: ' + wrong);
        if (m.source.__media.state === 'open') m.source.endOfStream('decode');
      }
      var element = m.source.__media.element;
      if (element) step(element);
    });
  }
  SourceBuffer.prototype.appendBuffer = function (data) {
    usable(this);
    var m = this.__media;
    if (call(m.player, 'size', m.index) > MOST) throw fail('QuotaExceededError', 'The SourceBuffer is full, and cannot free space to append additional buffers.');
    update(this, append(m.player, m.index, data));
  };
  SourceBuffer.prototype.abort = function () {
    var m = this.__media;
    if (m.source.__media.state !== 'open') throw fail('InvalidStateError', "The parent media source's readyState is not 'open'.");
    call(m.player, 'abort', m.index);
    if (m.updating) {
      m.updating = false;
      m.turn++;
      fire(this, 'abort');
      fire(this, 'updateend');
    }
    this.appendWindowStart = 0;
    this.appendWindowEnd = Infinity;
  };
  SourceBuffer.prototype.remove = function (from, to) {
    usable(this);
    if (!(from >= 0) || !(to > from)) throw new TypeError('The range to remove is not valid.');
    var m = this.__media;
    call(m.player, 'remove', m.index, from, Math.min(to, 1e9));
    update(this, '');
  };
  SourceBuffer.prototype.changeType = function (type) {
    if (!supports(String(type))) throw fail('NotSupportedError', "The type provided ('" + type + "') is not supported.");
    usable(this);
    this.__media.type = String(type);
  };
  read(SourceBuffer.prototype, 'updating', function () { return this.__media.updating; });
  read(SourceBuffer.prototype, 'buffered', function () { return bufferedOf(this.__media.player, this.__media.index); });
  read(SourceBuffer.prototype, 'timestampOffset', function () { return this.__media.offset; }, function (value) {
    usable(this);
    this.__media.offset = Number(value) || 0;
    call(this.__media.player, 'offset', this.__media.index, this.__media.offset);
  });

  var MediaSource = target(function MediaSource() {
    hidden(this, { player: open(), state: 'closed', duration: NaN, element: null });
    this.sourceBuffers = new SourceBufferList();
    this.activeSourceBuffers = new SourceBufferList();
  });
  MediaSource.isTypeSupported = function isTypeSupported(type) {
    type = String(type);
    return type !== '' && supports(type);
  };
  MediaSource.canConstructInDedicatedWorker = false;
  MediaSource.prototype.addSourceBuffer = function (type) {
    if (String(type) === '') throw new TypeError('The type provided is empty.');
    if (!supports(String(type))) throw fail('NotSupportedError', "The type provided ('" + type + "') is unsupported.");
    if (this.__media.state !== 'open') throw fail('InvalidStateError', "The MediaSource's readyState is not 'open'.");
    var buffer = makeBuffer(this, String(type));
    listAdd(this.sourceBuffers, buffer);
    listAdd(this.activeSourceBuffers, buffer);
    return buffer;
  };
  MediaSource.prototype.removeSourceBuffer = function (buffer) {
    if (Array.prototype.indexOf.call(this.sourceBuffers, buffer) < 0) throw fail('NotFoundError', 'The SourceBuffer provided is not contained in this MediaSource.');
    call(this.__media.player, 'abort', buffer.__media.index);
    call(this.__media.player, 'remove', buffer.__media.index, 0, 1e9);
    buffer.__media.updating = false;
    buffer.__media.turn++;
    listRemove(this.activeSourceBuffers, buffer);
    listRemove(this.sourceBuffers, buffer);
  };
  MediaSource.prototype.endOfStream = function (reason) {
    var m = this.__media;
    if (m.state !== 'open') throw fail('InvalidStateError', "The MediaSource's readyState is not 'open'.");
    m.state = 'ended';
    var source = this;
    later(function () { fire(source, 'sourceended'); });
    if (reason) {
      if (m.element) broken(m.element, reason === 'network' ? 2 : 3);
      return;
    }
    call(m.player, 'finish');
    var ranges = bufferedOf(m.player, -1);
    if (ranges.length && !(m.duration <= ranges.end(ranges.length - 1))) setDuration(this, ranges.end(ranges.length - 1));
  };
  MediaSource.prototype.setLiveSeekableRange = function (from, to) { this.__media.live = [from, to]; };
  MediaSource.prototype.clearLiveSeekableRange = function () { this.__media.live = null; };
  function setDuration(source, value) {
    var m = source.__media;
    if (m.duration === value) return;
    m.duration = value;
    call(m.player, 'duration', value);
    if (m.element) {
      var element = m.element;
      if (playing.get(element).ready > 0) later(function () { fire(element, 'durationchange'); });
      later(function () { step(element); });
    }
  }
  read(MediaSource.prototype, 'readyState', function () { return this.__media.state; });
  read(MediaSource.prototype, 'duration', function () { return this.__media.state === 'closed' ? NaN : this.__media.duration; }, function (value) {
    value = Number(value);
    if (isNaN(value) || value < 0) throw new TypeError('The duration provided is not valid.');
    if (this.__media.state !== 'open') throw fail('InvalidStateError', "The MediaSource's readyState is not 'open'.");
    setDuration(this, value);
  });
  window.MediaSource = MediaSource;
  window.SourceBuffer = SourceBuffer;
  window.SourceBufferList = SourceBufferList;

  // blob: addresses of media sources.
  var sources = {};
  var createUrl = URL.createObjectURL;
  URL.createObjectURL = function (object) {
    if (!(object instanceof MediaSource)) return createUrl.call(URL, object);
    var url = createUrl.call(URL, new Blob([]));
    sources[url] = object;
    return url;
  };
  var revokeUrl = URL.revokeObjectURL;
  URL.revokeObjectURL = function (url) {
    delete sources[String(url)];
    revokeUrl.call(URL, url);
  };

  // ---- The elements ------------------------------------------------------------

  // What each element with a source plays.
  var playing = new WeakMap();
  var settings = new WeakMap();
  function settingsOf(element) {
    var own = settings.get(element);
    if (!own) {
      own = { volume: 1, muted: element.hasAttribute('muted'), rate: 1, usualRate: 1 };
      settings.set(element, own);
    }
    return own;
  }
  function loudness(element) {
    var m = playing.get(element);
    var own = settingsOf(element);
    if (m && m.player) call(m.player, 'volume', own.muted ? 0 : own.volume);
  }

  function MediaError(code, message) { this.code = code; this.message = message; }
  MediaError.MEDIA_ERR_ABORTED = MediaError.prototype.MEDIA_ERR_ABORTED = 1;
  MediaError.MEDIA_ERR_NETWORK = MediaError.prototype.MEDIA_ERR_NETWORK = 2;
  MediaError.MEDIA_ERR_DECODE = MediaError.prototype.MEDIA_ERR_DECODE = 3;
  MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED = MediaError.prototype.MEDIA_ERR_SRC_NOT_SUPPORTED = 4;
  window.MediaError = MediaError;

  function broken(element, code) {
    var m = playing.get(element);
    if (!m || m.error) return;
    m.error = new MediaError(code, code === 4 ? 'The source cannot be played.' : 'The media could not be played on.');
    settle(m, fail(code === 4 ? 'NotSupportedError' : 'AbortError', m.error.message));
    later(function () { fire(element, 'error'); });
  }
  function settle(m, error) {
    var waiting = m.waiting;
    m.waiting = [];
    waiting.forEach(function (promise) { if (error) promise[1](error); else promise[0](); });
  }

  // Lets go of what the element plays.
  function detach(element) {
    var m = playing.get(element);
    if (!m) return;
    playing.delete(element);
    clearTimeout(m.timer);
    m.gone = true;
    settle(m, fail('AbortError', 'The play() request was interrupted by a new load request.'));
    document.__celerisShowMedia(element.__celeris_node(), 0, 0, 0);
    if (m.source) {
      m.source.__media.state = 'closed';
      m.source.__media.element = null;
      var source = m.source;
      later(function () { fire(source, 'sourceclose'); });
      call(m.player, 'pause');
    } else if (m.player) call(m.player, 'close');
  }

  function addressOf(element) {
    var written = element.getAttribute('src');
    if (written) return new URL(written, document.baseURI).href;
    var choices = element.querySelectorAll('source');
    for (var i = 0; i < choices.length; i++) {
      var type = choices[i].getAttribute('type');
      var src = choices[i].getAttribute('src');
      if (src && (!type || supports(type))) return new URL(src, document.baseURI).href;
    }
    return '';
  }

  // Has the element play its source, from the start. False when it has none it can play.
  function attach(element) {
    var given = settingsOf(element).object;
    var address = given ? '' : addressOf(element);
    var source = given || sources[address];
    var old = playing.get(element);
    if (old && old.address === address && old.source === (source || null) && !old.error) return true;
    detach(element);
    if (!source && !address) return false;
    // A file's kind is known by its name before it is loaded.
    var kind = /\.(mp4|m4v|webm|mov|m4a|mp3|ogg|oga|opus|wav|flac|aac)(?:[?#]|$)/i.exec(address);
    if (!source && !supports(kind && /^(m4a|mp3|ogg|oga|opus|wav|flac|aac)$/i.test(kind[1]) ? 'audio/' + kind[1].toLowerCase() : 'video/' + (kind && kind[1].toLowerCase() === 'webm' ? 'webm' : 'mp4'))) return false;
    var m = { element: element, address: address, source: source || null, player: 0, wants: false, playing: false, ready: 0, meta: false,
      width: 0, height: 0, duration: NaN, seeking: false, seekTo: 0, told: 0, over: false, error: null, waiting: [], timer: 0, gone: false, loading: false };
    playing.set(element, m);
    if (source) {
      if (source.__media.state !== 'closed') { broken(element, 4); return true; }
      m.player = source.__media.player;
      source.__media.element = element;
      source.__media.state = 'open';
      later(function () {
        if (m.gone) return;
        fire(element, 'loadstart');
        fire(source, 'sourceopen');
      });
      loudness(element);
    }
    return true;
  }

  // Loads the file of an element that plays one.
  function load(m) {
    if (m.source || m.loading || m.player) return;
    m.loading = true;
    fire(m.element, 'loadstart');
    loadFile(m.address, m.element.getAttribute('crossorigin')).then(function (response) {
      if (!response.ok) throw new Error('status ' + response.status);
      return response.arrayBuffer();
    }).then(function (bytes) {
      if (m.gone) return;
      m.player = open(bytes, m.element.localName === 'video');
      loudness(m.element);
      if (m.seeking) call(m.player, 'seek', m.seekTo);
      if (m.wants) call(m.player, 'play');
      step(m.element);
    }).catch(function () { if (!m.gone) broken(m.element, 4); });
  }

  // Looks at the player and tells the page what changed. Goes on while something may.
  function step(element) {
    var m = playing.get(element);
    if (!m || !m.player || m.error) return;
    var now = numbers(call(m.player, 'status'));
    var at = now[0], long = m.source ? m.source.__media.duration : now[1] < 0 ? NaN : now[1];
    if (now[6]) return broken(element, 3);
    var ranges = bufferedOf(m.player, -1);
    if (m.source && isNaN(long) && (now[2] > 0 || now[4])) {
      // The page gave no duration: the one in the file's head, or an endless stream.
      long = m.source.__media.duration = now[1] < 0 ? Infinity : now[1];
    }
    if (!m.meta && (now[2] > 0 || now[4]) && !isNaN(long)) {
      m.meta = true;
      m.ready = 1;
      m.duration = long;
      fire(element, 'durationchange');
    }
    if (m.meta && (now[2] !== m.width || now[3] !== m.height)) {
      m.width = now[2];
      m.height = now[3];
      document.__celerisShowMedia(element.__celeris_node(), m.player, m.width, m.height);
      fire(element, 'resize');
    }
    if (m.meta && !m.toldMeta) {
      m.toldMeta = true;
      fire(element, 'loadedmetadata');
    }
    if (m.gone || !m.meta) return again(m);
    if (m.seeking) at = m.seekTo;
    // How far it can play on from here.
    var ahead = -1;
    for (var i = 0; i < ranges.length; i++) if (at >= ranges.start(i) - 0.15 && at <= ranges.end(i)) ahead = ranges.end(i) - at;
    var toEnd = ahead >= 0 && !isNaN(long) && at + ahead >= long - 0.2;
    var ready = m.source ? (ahead < 0 ? 1 : toEnd || ahead > 3 ? 4 : ahead > 0.2 ? 3 : 2) : 4;
    var before = m.ready;
    m.ready = ready;
    if (m.seeking && ready >= 2) {
      m.seeking = false;
      m.seekEnd = Date.now();
      fire(element, 'timeupdate');
      fire(element, 'seeked');
    }
    if (ready >= 2 && !m.toldData) { m.toldData = true; fire(element, 'loadeddata'); }
    if (ready >= 3 && before < 3) fire(element, 'canplay');
    if (ready >= 4 && before < 4) fire(element, 'canplaythrough');
    if (m.gone) return;
    if (ready >= 3 && m.wants && !m.playing) {
      m.playing = true;
      settle(m);
      fire(element, 'playing');
    } else if (ready < 3 && m.playing && !toEnd) {
      m.playing = false;
      fire(element, 'waiting');
    }
    if (now[5] && !m.over && !m.seeking) {
      if (element.loop) {
        element.currentTime = 0;
        call(m.player, 'play');
      } else {
        m.over = true;
        m.wants = m.playing = false;
        fire(element, 'timeupdate');
        fire(element, 'pause');
        fire(element, 'ended');
      }
    }
    if (m.playing && Date.now() - m.told >= 240) {
      m.told = Date.now();
      fire(element, 'timeupdate');
      fire(element, 'progress');
    }
    again(m);
  }
  function again(m) {
    clearTimeout(m.timer);
    if (m.gone || m.error || (!m.wants && m.ready > 1 && !m.seeking)) return;
    m.timer = setTimeout(function () { step(m.element); }, m.playing ? 125 : 40);
  }

  // Plays an element with `autoplay` in a later task: its `muted` may still follow.
  function startSoon(element) {
    later(function () {
      if (element.autoplay && element.paused && attach(element)) element.play().catch(function () {});
    });
  }

  // Sound needs the user to have done something on the page first.
  function mayPlay(element) {
    var own = settingsOf(element);
    return own.muted || own.volume === 0 || window.__celeris_user_active === true;
  }

  // Replaces a member, keeping the old one for elements that play nothing.
  function member(name, get, set) {
    var old = Object.getOwnPropertyDescriptor(proto, name) || {};
    read(proto, name, function () {
      var m = playing.get(this);
      return m ? get.call(this, m) : old.get ? old.get.call(this) : get.call(this, null);
    }, set === undefined ? undefined : function (value) {
      var m = playing.get(this);
      if (m || !old.set) set.call(this, value, m); else old.set.call(this, value);
    });
  }
  function method(name, own) {
    var old = proto[name];
    proto[name] = function () { return own.call(this, old, arguments); };
  }

  // `src` and `autoplay` act when they are set, whichever way.
  var setAttribute = proto.setAttribute;
  proto.setAttribute = function (name, value) {
    setAttribute.call(this, name, value);
    name = String(name).toLowerCase();
    if (name === 'src') this.load();
    else if (name === 'autoplay') startSoon(this);
  };

  method('canPlayType', function (old, args) {
    var type = String(args[0] || '');
    if (supports(type)) return /codecs/i.test(type) ? 'probably' : 'maybe';
    return supports('video/mp4') ? '' : old.call(this, type);
  });
  method('load', function (old) {
    var had = playing.get(this);
    if (had) detach(this);
    if (!attach(this)) {
      if (had) fire(this, 'emptied');
      return old.call(this);
    }
    if (had) fire(this, 'emptied');
    if (this.autoplay) startSoon(this);
    else if (this.getAttribute('preload') !== 'none') load(playing.get(this));
  });
  method('play', function (old) {
    var element = this;
    if (!playing.get(this) && !attach(this)) return old.call(this);
    var m = playing.get(this);
    if (m.error) return Promise.reject(fail('NotSupportedError', 'The element has no supported sources.'));
    if (!mayPlay(this)) return Promise.reject(fail('NotAllowedError', "play() failed because the user didn't interact with the document first."));
    if (m.over) { m.over = false; this.currentTime = 0; }
    if (!m.wants) {
      m.wants = true;
      later(function () { fire(element, 'play'); if (!m.playing && m.wants) fire(element, 'waiting'); });
    }
    if (m.player) call(m.player, 'play');
    load(m);
    return new Promise(function (done, refuse) {
      if (m.playing) return done();
      m.waiting.push([done, refuse]);
      later(function () { step(element); });
    });
  });
  method('pause', function (old) {
    var m = playing.get(this);
    if (!m) return old.call(this);
    if (!m.wants) return;
    var element = this;
    m.wants = m.playing = false;
    if (m.player) call(m.player, 'pause');
    settle(m, fail('AbortError', 'The play() request was interrupted by a call to pause().'));
    later(function () { fire(element, 'timeupdate'); fire(element, 'pause'); });
  });

  member('paused', function (m) { return !m.wants; });
  member('ended', function (m) { return m.over; });
  member('seeking', function (m) { return m.seeking; });
  member('readyState', function (m) { return m.ready; });
  member('networkState', function (m) { return m.error ? 3 : m.loading && !m.player || m.source && m.source.__media.state === 'open' ? 2 : 1; });
  member('duration', function (m) { return !m.meta ? NaN : m.source ? m.source.__media.duration : m.duration; });
  member('currentTime', function (m) {
    if (m.seeking || !m.player) return m.seekTo;
    return numbers(call(m.player, 'status'))[0];
  }, function (value, m) {
    value = Number(value);
    if (!isFinite(value)) throw new TypeError("Failed to set the 'currentTime' property on 'HTMLMediaElement': The provided double value is non-finite.");
    if (!m) return;
    var element = this;
    var end = m.meta ? this.duration : Infinity;
    m.seekTo = Math.max(0, Math.min(value, end));
    m.seeking = true;
    m.over = false;
    if (m.player) call(m.player, 'seek', m.seekTo);
    fire(this, 'seeking');
    later(function () { step(element); });
  });
  member('error', function (m) { return m ? m.error : null; });
  member('buffered', function (m) { return m && m.player ? (m.source || !m.meta ? bufferedOf(m.player, -1) : new TimeRanges([0, m.duration])) : new TimeRanges([]); });
  member('seekable', function (m) {
    if (!m || !m.meta) return new TimeRanges([]);
    var live = m.source && m.source.__media.live;
    var ranges = this.buffered;
    if (live) return new TimeRanges(live.slice());
    if (this.duration === Infinity) return new TimeRanges(ranges.length ? [0, ranges.end(ranges.length - 1)] : []);
    return new TimeRanges([0, this.duration]);
  });
  member('played', function (m) { return new TimeRanges(m && m.toldData ? [0, this.currentTime] : []); });
  member('currentSrc', function (m) { return m ? m.address : ''; });

  function setting(name, key, clean, type) {
    read(proto, name, function () { return settingsOf(this)[key]; }, function (value) {
      var own = settingsOf(this);
      value = clean(value);
      if (own[key] === value) return;
      own[key] = value;
      loudness(this);
      var element = this;
      later(function () { fire(element, type); });
    });
  }
  setting('volume', 'volume', function (value) {
    if (!(value >= 0 && value <= 1)) throw fail('IndexSizeError', 'The volume provided (' + value + ') is outside the range [0, 1].');
    return Number(value);
  }, 'volumechange');
  setting('muted', 'muted', Boolean, 'volumechange');
  setting('playbackRate', 'rate', Number, 'ratechange');
  setting('defaultPlaybackRate', 'usualRate', Number, 'ratechange');
  [['autoplay'], ['loop'], ['controls'], ['muted', 'defaultMuted'], ['playsinline', 'playsInline'], ['disableremoteplayback', 'disableRemotePlayback'], ['disablepictureinpicture', 'disablePictureInPicture']].forEach(function (pair) {
    read(proto, pair[1] || pair[0], function () { return this.hasAttribute(pair[0]); }, function (on) {
      if (on) this.setAttribute(pair[0], ''); else this.removeAttribute(pair[0]);
    });
  });
  read(proto, 'preload', function () { return this.getAttribute('preload') || 'metadata'; }, function (value) { this.setAttribute('preload', String(value)); });
  read(proto, 'src', function () { return this.getAttribute('src') ? addressOf(this) : ''; }, function (value) {
    this.setAttribute('src', String(value));
  });
  read(proto, 'srcObject', function () { return settingsOf(this).object || null; }, function (value) {
    if (value !== null && !(value instanceof MediaSource)) throw new TypeError("Failed to set the 'srcObject' property on 'HTMLMediaElement'.");
    settingsOf(this).object = value;
    this.load();
  });
  ['HAVE_NOTHING', 'HAVE_METADATA', 'HAVE_CURRENT_DATA', 'HAVE_FUTURE_DATA', 'HAVE_ENOUGH_DATA'].forEach(function (name, value) { proto[name] = value; });
  ['NETWORK_EMPTY', 'NETWORK_IDLE', 'NETWORK_LOADING', 'NETWORK_NO_SOURCE'].forEach(function (name, value) { proto[name] = window.HTMLMediaElement[name] = value; });

  var video = window.HTMLVideoElement && window.HTMLVideoElement.prototype;
  if (video) {
    read(video, 'videoWidth', function () { var m = playing.get(this); return m ? m.width : 0; });
    read(video, 'videoHeight', function () { var m = playing.get(this); return m ? m.height : 0; });
    video.getVideoPlaybackQuality = function () {
      return { creationTime: performance.now(), totalVideoFrames: 0, droppedVideoFrames: 0, corruptedVideoFrames: 0 };
    };
  }

  if (!navigator.userActivation) {
    Object.defineProperty(navigator, 'userActivation', { configurable: true, enumerable: true, value: {
      get hasBeenActive() { return window.__celeris_user_active === true; },
      get isActive() { return performance.now() - window.__celeris_active_at < 5000; }
    } });
  }

  // Elements written with `autoplay` start once the page is there.
  function startWritten() {
    Array.prototype.forEach.call(Array.prototype.concat.call([], Array.from(document.__celerisEvery('video')), Array.from(document.__celerisEvery('audio'))).filter(function (element) { return element.autoplay; }), function (element) {
      if (!playing.get(element)) startSoon(element);
    });
  }
  document.addEventListener('DOMContentLoaded', startWritten);
  window.addEventListener('load', startWritten);
})();
