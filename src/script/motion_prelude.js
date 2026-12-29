// The Web Animations API: element.animate() and its Animation objects. The host shows the frames
// (see `rendering::animation`); times, promises and events are kept here.
(function () {
  function define(name, value) { Object.defineProperty(window, name, { configurable: true, writable: true, value: value }); }
  function tag(made, name) { Object.defineProperty(made.prototype, Symbol.toStringTag, { configurable: true, value: name }); }

  class AnimationTimeline {
    get currentTime() { return performance.now(); }
  }
  class DocumentTimeline extends AnimationTimeline {
    constructor(options) { super(); this.__origin = Number(options && options.originTime) || 0; }
    get currentTime() { return performance.now() - this.__origin; }
  }
  var timeline = new DocumentTimeline();

  class AnimationPlaybackEvent extends Event {
    constructor(type, init) {
      super(type, init);
      this.currentTime = init && init.currentTime !== undefined ? init.currentTime : null;
      this.timelineTime = init && init.timelineTime !== undefined ? init.timelineTime : null;
    }
  }

  // ---- Timing and frames ----------------------------------------------------------

  var FILLS = ['none', 'forwards', 'backwards', 'both', 'auto'], DIRECTIONS = ['normal', 'reverse', 'alternate', 'alternate-reverse'];
  function amount(value, name) {
    var number = Number(value);
    if (!(number >= 0)) throw new TypeError("Failed to read '" + name + "': the value must be 0 or more.");
    return number;
  }
  function timingOf(options, base) {
    var out = Object.assign({ delay: 0, endDelay: 0, fill: 'auto', iterationStart: 0, iterations: 1, duration: 'auto', direction: 'normal', easing: 'linear' }, base);
    if (options === undefined || options === null) return out;
    if (typeof options !== 'object') options = { duration: options };
    if (options.duration !== undefined) out.duration = options.duration === 'auto' ? 'auto' : amount(options.duration, 'duration');
    if (options.iterations !== undefined) out.iterations = amount(options.iterations, 'iterations');
    if (options.iterationStart !== undefined) out.iterationStart = amount(options.iterationStart, 'iterationStart');
    ['delay', 'endDelay'].forEach(function (name) {
      if (options[name] === undefined) return;
      var value = Number(options[name]);
      if (!isFinite(value)) throw new TypeError("Failed to read '" + name + "': the value is not finite.");
      out[name] = value;
    });
    if (options.easing !== undefined) out.easing = String(options.easing);
    if (options.fill !== undefined) {
      if (FILLS.indexOf(String(options.fill)) < 0) throw new TypeError("The provided value '" + options.fill + "' is not a valid enum value of type FillMode.");
      out.fill = String(options.fill);
    }
    if (options.direction !== undefined) {
      if (DIRECTIONS.indexOf(String(options.direction)) < 0) throw new TypeError("The provided value '" + options.direction + "' is not a valid enum value of type PlaybackDirection.");
      out.direction = String(options.direction);
    }
    return out;
  }
  function cssName(name) {
    if (name === 'cssFloat') return 'float';
    if (name === 'cssOffset') return 'offset';
    return name.indexOf('--') === 0 ? name : name.replace(/[A-Z]/g, function (letter) { return '-' + letter.toLowerCase(); }).replace(/^(webkit|moz|ms)-/, '-$1-');
  }
  // Both ways to write frames, a list of frames or lists of values, as a list with every offset.
  function framesOf(source) {
    if (source === null || source === undefined) return [];
    if (typeof source !== 'object') throw new TypeError('Keyframes must be an object or an array of objects.');
    var frames = [];
    if (typeof source[Symbol.iterator] === 'function') {
      Array.from(source).forEach(function (frame) {
        if (frame !== null && frame !== undefined && typeof frame !== 'object') throw new TypeError('Keyframes must be objects.');
        frame = frame || {};
        var values = {};
        Object.keys(frame).forEach(function (name) { if (['offset', 'easing', 'composite'].indexOf(name) < 0) values[name] = String(frame[name]); });
        frames.push({ offset: frame.offset === undefined || frame.offset === null ? null : Number(frame.offset), easing: frame.easing === undefined ? 'linear' : String(frame.easing), composite: frame.composite || 'auto', values: values });
      });
    } else {
      var at = {};
      var listed = function (value) { return value === undefined ? [] : Array.isArray(value) ? value : [value]; };
      Object.keys(source).forEach(function (name) {
        if (name === 'offset' || name === 'easing' || name === 'composite') return;
        var values = listed(source[name]);
        values.forEach(function (value, i) {
          var offset = values.length === 1 ? 1 : i / (values.length - 1);
          var frame = at[offset] || (at[offset] = { offset: null, computed: offset, easing: 'linear', composite: 'auto', values: {} });
          frame.values[name] = String(value);
        });
      });
      frames = Object.keys(at).map(function (key) { return at[key]; }).sort(function (a, b) { return a.computed - b.computed; });
      var offsets = listed(source.offset), easings = listed(source.easing);
      frames.forEach(function (frame, i) {
        if (i < offsets.length && offsets[i] !== null) frame.offset = Number(offsets[i]);
        else if (!offsets.length) frame.offset = frame.computed;
        if (easings.length) frame.easing = String(easings[i % easings.length]);
      });
    }
    var last = -Infinity;
    frames.forEach(function (frame) {
      if (frame.offset === null) return;
      if (!(frame.offset >= 0 && frame.offset <= 1)) throw new TypeError('Offsets must be null or in the range [0,1].');
      if (frame.offset < last) throw new TypeError('Offsets must be monotonically non-decreasing.');
      last = frame.offset;
    });
    // Frames without an offset are spread between those that have one.
    var known = frames.map(function (frame) { return frame.offset; });
    if (frames.length && known[known.length - 1] === null) known[known.length - 1] = 1;
    if (frames.length > 1 && known[0] === null) known[0] = 0;
    for (var i = 0; i < known.length; i++) {
      if (known[i] !== null) continue;
      var end = i;
      while (known[end] === null) end++;
      for (var j = i; j < end; j++) known[j] = known[i - 1] + (known[end] - known[i - 1]) * (j - i + 1) / (end - i + 1);
    }
    frames.forEach(function (frame, i) { frame.computed = known[i]; });
    return frames;
  }
  function clean(text) { return text.replace(/[{};]/g, ' '); }
  function sheetOf(effect) {
    return '@keyframes a{' + effect.__frames.map(function (frame) {
      return frame.computed * 100 + '%{' + Object.keys(frame.values).map(function (name) { return clean(cssName(name)) + ':' + clean(frame.values[name]) + ';'; }).join('') +
        'animation-timing-function:' + clean(frame.easing) + '}';
    }).join('') + '}#a{animation-timing-function:' + clean(effect.__timing.easing) + '}';
  }

  class AnimationEffect {
    getTiming() { return Object.assign({}, this.__timing); }
    getComputedTiming() {
      var timing = this.getTiming(), at = this.__animation ? this.__animation.currentTime : null;
      timing.duration = this.__length();
      if (timing.fill === 'auto') timing.fill = 'none';
      timing.activeDuration = timing.duration && timing.iterations ? timing.duration * timing.iterations : 0;
      timing.endTime = Math.max(0, timing.delay + timing.activeDuration + timing.endDelay);
      timing.localTime = at;
      var inside = at === null ? null : at - timing.delay, fill = timing.fill, both = fill === 'both';
      var passed = null;
      if (inside !== null) {
        if (inside < 0) passed = both || fill === 'backwards' ? 0 : null;
        else if (inside >= timing.activeDuration) passed = both || fill === 'forwards' ? timing.iterations : null;
        else passed = inside / timing.duration;
      }
      if (passed === null) { timing.currentIteration = timing.progress = null; return timing; }
      passed += timing.iterationStart;
      var whole = Math.floor(passed), part = passed - whole;
      if (part === 0 && passed > 0 && inside >= timing.activeDuration) { whole--; part = 1; }
      var backwards = timing.direction === 'reverse' || timing.direction === 'alternate' && whole % 2 === 1 || timing.direction === 'alternate-reverse' && whole % 2 === 0;
      timing.currentIteration = whole;
      timing.progress = backwards ? 1 - part : part;
      return timing;
    }
    updateTiming(options) {
      this.__timing = timingOf(options, this.__timing);
      if (this.__animation) this.__animation.__changed();
    }
    __length() { return this.__timing.duration === 'auto' ? 0 : this.__timing.duration; }
    __end() { var timing = this.__timing, length = this.__length(); return Math.max(0, timing.delay + (length && timing.iterations ? length * timing.iterations : 0) + timing.endDelay); }
  }
  class KeyframeEffect extends AnimationEffect {
    constructor(target, frames, options) {
      super();
      if (target instanceof KeyframeEffect && frames === undefined) {
        this.target = target.target;
        this.__frames = target.__frames;
        this.__timing = target.getTiming();
        this.composite = target.composite;
      } else {
        this.target = target === undefined ? null : target;
        this.__frames = framesOf(frames);
        this.__timing = timingOf(options);
        this.composite = options && options.composite || 'replace';
      }
      this.pseudoElement = options && options.pseudoElement || null;
      this.iterationComposite = 'replace';
    }
    getKeyframes() {
      return this.__frames.map(function (frame) { return Object.assign({ offset: frame.offset, computedOffset: frame.computed, easing: frame.easing, composite: frame.composite }, frame.values); });
    }
    setKeyframes(frames) {
      this.__frames = framesOf(frames);
      if (this.__animation) this.__animation.__changed();
    }
  }

  // ---- Animations -----------------------------------------------------------------

  var next = 1, live = new Set();
  function quiet(promise) { promise.catch(function () {}); return promise; }
  function pledge() {
    var out = {};
    out.promise = new Promise(function (resolve, reject) { out.resolve = resolve; out.reject = reject; });
    return out;
  }
  class Animation extends EventTarget {
    constructor(effect, from) {
      super();
      this.id = '';
      this.onfinish = this.oncancel = this.onremove = null;
      this.replaceState = 'active';
      this.__key = next++;
      this.__line = from === undefined ? timeline : from;
      this.__effect = null;
      this.__start = null;
      this.__hold = null;
      this.__rate = 1;
      this.__ready = pledge();
      this.__ready.resolve(this);
      this.__finished = pledge();
      this.__ended = false;
      this.effect = effect || null;
    }
    get timeline() { return this.__line; }
    set timeline(line) { this.__line = line; }
    get ready() { return this.__ready.promise; }
    get finished() { return this.__finished.promise; }
    get pending() { return false; }
    get effect() { return this.__effect; }
    set effect(effect) {
      if (this.__effect) { this.__drop(); this.__effect.__animation = null; }
      if (effect && effect.__animation) effect.__animation.effect = null;
      this.__effect = effect;
      if (effect) effect.__animation = this;
      this.__changed();
    }
    __until() { return this.__effect ? this.__effect.__end() : 0; }
    // The time as it runs, past the end too.
    __now() {
      if (this.__hold !== null) return this.__hold;
      return this.__start === null ? null : (performance.now() - this.__start) * this.__rate;
    }
    get currentTime() {
      var now = this.__now();
      if (now === null || this.__hold !== null) return now;
      return this.__rate > 0 ? Math.min(now, this.__until()) : this.__rate < 0 ? Math.max(now, 0) : now;
    }
    set currentTime(time) {
      if (time === null) { if (this.__now() !== null) throw new TypeError('currentTime may not be changed from resolved to unresolved'); return; }
      time = Number(time);
      if (this.__hold !== null || this.__start === null) this.__hold = time;
      else this.__start = performance.now() - time / (this.__rate || 1);
      this.__changed();
    }
    get startTime() { return this.__hold === null ? this.__start : null; }
    set startTime(time) {
      if (time === null) { this.__hold = this.currentTime; this.__start = null; }
      else { this.__start = Number(time); this.__hold = null; }
      this.__changed();
    }
    get playbackRate() { return this.__rate; }
    set playbackRate(rate) {
      var now = this.currentTime;
      this.__rate = Number(rate);
      if (now !== null && this.__hold === null) this.__start = performance.now() - now / (this.__rate || 1);
      this.__changed();
    }
    updatePlaybackRate(rate) { this.playbackRate = rate; }
    get playState() {
      var now = this.__now();
      if (now === null) return 'idle';
      if (this.__hold !== null && !this.__ended) return 'paused';
      return this.__rate > 0 && now >= this.__until() || this.__rate < 0 && now <= 0 ? 'finished' : this.__hold !== null ? 'paused' : 'running';
    }
    play() {
      var now = this.currentTime, end = this.__until();
      if (this.__rate >= 0 && (now === null || now < 0 || now >= end)) now = 0;
      else if (this.__rate < 0 && (now === null || now <= 0 || now > end)) {
        if (end === Infinity) throw new DOMException("Failed to execute 'play' on 'Animation': Cannot play reversed Animation with infinite target effect end.", 'InvalidStateError');
        now = end;
      }
      this.__hold = null;
      this.__start = performance.now() - now / (this.__rate || 1);
      this.__changed();
    }
    pause() {
      if (this.playState === 'paused') return;
      var now = this.currentTime;
      this.__hold = now === null ? this.__rate >= 0 ? 0 : this.__until() : now;
      this.__start = null;
      this.__ended = false;
      this.__changed();
    }
    reverse() {
      var now = this.currentTime;
      this.__rate = -this.__rate;
      if (now !== null) { this.__hold = null; this.__start = performance.now() - now / (this.__rate || 1); }
      this.play();
    }
    finish() {
      if (this.__rate === 0 || this.__rate > 0 && this.__until() === Infinity) throw new DOMException("Failed to execute 'finish' on 'Animation': Cannot finish Animation with an infinite target effect end.", 'InvalidStateError');
      this.__hold = null;
      this.__start = performance.now() - (this.__rate > 0 ? this.__until() : 0) / this.__rate;
      this.__changed();
    }
    cancel() {
      if (this.__now() !== null) {
        var was = this.__finished, self = this;
        if (!this.__ended) quiet(was.promise);
        was.reject(new DOMException('The user aborted a request.', 'AbortError'));
        this.__finished = pledge();
        setTimeout(function () { self.__tell('cancel', null); }, 0);
      }
      this.__hold = this.__start = null;
      this.__ended = false;
      this.__drop();
    }
    persist() { this.replaceState = 'persisted'; }
    commitStyles() {
      var target = this.__effect && this.__effect.target;
      if (!target) return;
      var shown = getComputedStyle(target), names = {};
      this.__effect.__frames.forEach(function (frame) { Object.keys(frame.values).forEach(function (name) { names[cssName(name)] = true; }); });
      Object.keys(names).forEach(function (name) { var value = shown.getPropertyValue(name); if (value) target.style.setProperty(name, value); });
    }
    __tell(type, time) {
      var event = new AnimationPlaybackEvent(type, { currentTime: time, timelineTime: performance.now() });
      this.dispatchEvent(event);
    }
    __drop() {
      clearTimeout(this.__timer);
      live.delete(this);
      var target = this.__effect && this.__effect.target;
      if (target && target.__celerisAnimate) target.__celerisAnimate(this.__key);
    }
    // Hands the host what to show from now on, and waits for the end.
    __changed() {
      clearTimeout(this.__timer);
      var effect = this.__effect, now = this.__now();
      if (now === null) return;
      var end = this.__until(), over = this.__hold === null && (this.__rate > 0 && now >= end || this.__rate < 0 && now <= 0);
      var timing = effect && effect.__timing, target = effect && effect.target;
      if (over !== this.__ended) {
        this.__ended = over;
        if (!over) this.__finished = pledge();
      }
      if (target && !effect.pseudoElement) {
        var shown = over ? timing.fill === 'both' || timing.fill === (this.__rate > 0 ? 'forwards' : 'backwards') : true;
        if (shown) {
          live.add(this);
          target.__celerisAnimate(this.__key, sheetOf(effect), timing.delay, effect.__length(), timing.iterations, timing.iterationStart,
            DIRECTIONS.indexOf(timing.direction), FILLS.indexOf(timing.fill) % 4, over ? this.__rate > 0 ? end : 0 : now, this.__hold !== null || over ? 0 : this.__rate);
        } else {
          live.delete(this);
          target.__celerisAnimate(this.__key);
        }
      }
      var self = this;
      if (over) {
        var done = this.__finished;
        Promise.resolve().then(function () {
          if (!self.__ended || self.__finished !== done || done.told) return;
          done.told = true;
          done.resolve(self);
          setTimeout(function () { self.__tell('finish', self.currentTime); }, 0);
        });
      } else if (this.__hold === null && this.__rate !== 0 && end !== Infinity) {
        var left = this.__rate > 0 ? (end - now) / this.__rate : now / -this.__rate;
        this.__timer = setTimeout(function () { self.__changed(); }, Math.min(Math.ceil(left), 2147483647));
      }
    }
  }

  window.Element.prototype.animate = function (frames, options) {
    var effect = new KeyframeEffect(this, frames, options);
    // Ones that ended on elements the page has dropped have nothing left to show.
    if (live.size > 200) live.forEach(function (one) { if (one.__ended && !one.__effect.target.isConnected) one.__drop(); });
    var made = new Animation(effect, options && options.timeline !== undefined ? options.timeline : timeline);
    if (options && options.id !== undefined) made.id = String(options.id);
    made.play();
    return made;
  };
  function running(test) {
    return Array.from(live).filter(function (one) { return one.__effect && one.__effect.target && test(one.__effect.target); });
  }
  window.Element.prototype.getAnimations = function (options) {
    var self = this;
    return running(function (target) { return target === self || !!(options && options.subtree) && self.contains(target); });
  };
  Object.defineProperty(document, 'timeline', { configurable: true, enumerable: true, value: timeline });
  document.getAnimations = function () { return running(function (target) { return target.isConnected; }); };

  [['AnimationTimeline', AnimationTimeline], ['DocumentTimeline', DocumentTimeline], ['AnimationPlaybackEvent', AnimationPlaybackEvent],
    ['AnimationEffect', AnimationEffect], ['KeyframeEffect', KeyframeEffect], ['Animation', Animation]].forEach(function (entry) {
    define(entry[0], entry[1]);
    tag(entry[1], entry[0]);
  });
})();
