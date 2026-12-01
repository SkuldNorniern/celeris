// The Streams API: ReadableStream, WritableStream and TransformStream with
// readers, writers, pipeTo, pipeThrough and tee, plus the text stream classes.
// Chunks are queued in order; callbacks run as promise jobs, which the engine
// drains after each script and task.
(function () {
  function define(target, name, value) {
    if (target[name] === undefined) target[name] = value;
  }

  function typeError(message) {
    return new TypeError(message);
  }

  // A promise with its resolve and reject exposed.
  function deferred() {
    var d = {};
    d.promise = new Promise(function (resolve, reject) {
      d.resolve = resolve;
      d.reject = reject;
    });
    return d;
  }

  function sizeOf(strategy, chunk) {
    if (strategy && typeof strategy.size === 'function') return strategy.size(chunk);
    return 1;
  }

  function highWaterMarkOf(strategy, fallback) {
    if (strategy && strategy.highWaterMark !== undefined) return Number(strategy.highWaterMark);
    return fallback;
  }

  // ---- ReadableStream ------------------------------------------------------

  function ReadableStreamDefaultController(stream) {
    this.__stream = stream;
  }
  Object.defineProperty(ReadableStreamDefaultController.prototype, 'desiredSize', {
    get: function () {
      var s = this.__stream;
      if (s.__state === 'errored') return null;
      if (s.__state === 'closed') return 0;
      return s.__highWaterMark - s.__queueSize;
    }
  });
  ReadableStreamDefaultController.prototype.enqueue = function (chunk) {
    var s = this.__stream;
    if (s.__state !== 'readable' || s.__closeRequested) throw typeError('The stream is closed or errored.');
    s.__queue.push({ value: chunk, size: sizeOf(s.__strategy, chunk) });
    s.__queueSize += s.__queue[s.__queue.length - 1].size;
    deliver(s);
  };
  ReadableStreamDefaultController.prototype.close = function () {
    var s = this.__stream;
    if (s.__state !== 'readable' || s.__closeRequested) throw typeError('The stream is already closed.');
    s.__closeRequested = true;
    deliver(s);
  };
  ReadableStreamDefaultController.prototype.error = function (reason) {
    errorStream(this.__stream, reason);
  };

  function ReadableStream(source, strategy) {
    this.__source = source === undefined ? {} : source;
    this.__strategy = strategy;
    this.__highWaterMark = highWaterMarkOf(strategy, 1);
    this.__queue = [];
    this.__queueSize = 0;
    this.__state = 'readable';
    this.__closeRequested = false;
    this.__started = false;
    this.__pulling = false;
    this.__reads = [];
    this.__reader = null;
    this.__closed = deferred();
    this.__closed.promise.catch(function () {});
    var controller = new ReadableStreamDefaultController(this);
    this.__controller = controller;
    var self = this;
    var started = typeof this.__source.start === 'function' ? this.__source.start(controller) : undefined;
    Promise.resolve(started).then(function () {
      self.__started = true;
      pullIfNeeded(self);
    }, function (reason) {
      errorStream(self, reason);
    });
  }
  Object.defineProperty(ReadableStream.prototype, 'locked', {
    get: function () { return this.__reader !== null; }
  });

  // Hands queued chunks to pending reads, then closes when drained.
  function deliver(s) {
    while (s.__reads.length > 0 && s.__queue.length > 0) {
      var item = s.__queue.shift();
      s.__queueSize -= item.size;
      s.__reads.shift().resolve({ value: item.value, done: false });
    }
    if (s.__closeRequested && s.__queue.length === 0 && s.__state === 'readable') {
      s.__state = 'closed';
      var reads = s.__reads.splice(0);
      reads.forEach(function (r) { r.resolve({ value: undefined, done: true }); });
      s.__closed.resolve();
      return;
    }
    pullIfNeeded(s);
  }

  function pullIfNeeded(s) {
    if (!s.__started || s.__pulling || s.__state !== 'readable' || s.__closeRequested) return;
    if (s.__queueSize >= s.__highWaterMark && s.__reads.length === 0) return;
    if (typeof s.__source.pull !== 'function') return;
    s.__pulling = true;
    var result = Promise.resolve(s.__source.pull(s.__controller));
    result.then(function () {
      s.__pulling = false;
      deliver(s);
    }, function (reason) {
      s.__pulling = false;
      errorStream(s, reason);
    });
  }

  function errorStream(s, reason) {
    if (s.__state !== 'readable') return;
    s.__state = 'errored';
    s.__storedError = reason;
    s.__queue = [];
    s.__queueSize = 0;
    s.__reads.splice(0).forEach(function (r) { r.reject(reason); });
    s.__closed.reject(reason);
    if (s.__reader) s.__reader.__closed.reject(reason);
  }

  ReadableStream.prototype.getReader = function (options) {
    if (this.locked) throw typeError('ReadableStream is locked to a reader.');
    if (options && options.mode === 'byob') throw typeError('BYOB readers are not supported.');
    return new ReadableStreamDefaultReader(this);
  };

  ReadableStream.prototype.cancel = function (reason) {
    if (this.locked) return Promise.reject(typeError('ReadableStream is locked to a reader.'));
    return cancelStream(this, reason);
  };

  function cancelStream(s, reason) {
    if (s.__state === 'errored') return Promise.reject(s.__storedError);
    if (s.__state === 'closed') return Promise.resolve();
    s.__queue = [];
    s.__queueSize = 0;
    s.__closeRequested = true;
    s.__state = 'closed';
    s.__reads.splice(0).forEach(function (r) { r.resolve({ value: undefined, done: true }); });
    s.__closed.resolve();
    var source = typeof s.__source.cancel === 'function' ? s.__source.cancel(reason) : undefined;
    return Promise.resolve(source).then(function () {});
  }

  function ReadableStreamDefaultReader(stream) {
    this.__stream = stream;
    stream.__reader = this;
    this.__closed = deferred();
    this.__closed.promise.catch(function () {});
    if (stream.__state === 'closed') this.__closed.resolve();
    if (stream.__state === 'errored') this.__closed.reject(stream.__storedError);
    if (stream.__state === 'readable' && stream.__storedError === undefined) {
      // The reader's closed promise follows the stream's.
      stream.__closed.promise.then(this.__closed.resolve, this.__closed.reject);
    }
  }
  Object.defineProperty(ReadableStreamDefaultReader.prototype, 'closed', {
    get: function () { return this.__closed.promise; }
  });
  ReadableStreamDefaultReader.prototype.read = function () {
    var s = this.__stream;
    if (!s) return Promise.reject(typeError('The reader has been released.'));
    if (s.__state === 'errored') return Promise.reject(s.__storedError);
    if (s.__state === 'closed') return Promise.resolve({ value: undefined, done: true });
    var request = deferred();
    s.__reads.push(request);
    deliver(s);
    return request.promise;
  };
  ReadableStreamDefaultReader.prototype.releaseLock = function () {
    var s = this.__stream;
    if (!s) return;
    s.__reads.splice(0).forEach(function (r) { r.reject(typeError('The reader was released.')); });
    s.__reader = null;
    this.__stream = null;
  };
  ReadableStreamDefaultReader.prototype.cancel = function (reason) {
    if (!this.__stream) return Promise.reject(typeError('The reader has been released.'));
    return cancelStream(this.__stream, reason);
  };

  // pipeTo: reads every chunk into the writable, closing or aborting it at the end.
  ReadableStream.prototype.pipeTo = function (destination, options) {
    var source = this;
    if (this.locked) return Promise.reject(typeError('ReadableStream is locked to a reader.'));
    var reader = this.getReader();
    var writer = destination.getWriter();
    var preventClose = !!(options && options.preventClose);
    var preventAbort = !!(options && options.preventAbort);
    return new Promise(function (resolve, reject) {
      function finish(error) {
        reader.releaseLock();
        writer.releaseLock();
        if (error === undefined) resolve();
        else reject(error);
      }
      function step() {
        reader.read().then(function (result) {
          if (result.done) {
            if (preventClose) return finish();
            writer.close().then(function () { finish(); }, finish);
            return;
          }
          writer.write(result.value).then(step, function (reason) {
            if (!preventAbort) writer.abort(reason);
            finish(reason);
          });
        }, function (reason) {
          if (!preventAbort) writer.abort(reason);
          finish(reason);
        });
      }
      step();
    });
  };

  ReadableStream.prototype.pipeThrough = function (transform, options) {
    this.pipeTo(transform.writable, options).catch(function () {});
    return transform.readable;
  };

  ReadableStream.prototype.tee = function () {
    var reader = this.getReader();
    var left = null, right = null;
    var leftController, rightController;
    function branch(assign) {
      return new ReadableStream({
        start: function (controller) { assign(controller); }
      });
    }
    left = branch(function (c) { leftController = c; });
    right = branch(function (c) { rightController = c; });
    function pump() {
      reader.read().then(function (result) {
        if (result.done) {
          leftController.close();
          rightController.close();
          return;
        }
        leftController.enqueue(result.value);
        rightController.enqueue(result.value);
        pump();
      }, function (reason) {
        leftController.error(reason);
        rightController.error(reason);
      });
    }
    pump();
    return [left, right];
  };

  // Async iteration reads the stream until it is done.
  if (typeof Symbol.asyncIterator === 'symbol') {
    ReadableStream.prototype[Symbol.asyncIterator] = function () {
      var reader = this.getReader();
      return {
        next: function () {
          return reader.read();
        },
        return: function () {
          reader.releaseLock();
          return Promise.resolve({ value: undefined, done: true });
        }
      };
    };
  }

  // ---- WritableStream --------------------------------------------------------

  function WritableStreamDefaultController(stream) {
    this.__stream = stream;
  }
  WritableStreamDefaultController.prototype.error = function (reason) {
    errorWritable(this.__stream, reason);
  };

  function WritableStream(sink, strategy) {
    this.__sink = sink === undefined ? {} : sink;
    this.__controller = new WritableStreamDefaultController(this);
    this.__state = 'writable';
    this.__storedError = undefined;
    this.__writer = null;
    this.__chain = Promise.resolve();
    this.__highWaterMark = highWaterMarkOf(strategy, 1);
    var self = this;
    var started = typeof this.__sink.start === 'function' ? this.__sink.start(this.__controller) : undefined;
    this.__ready = Promise.resolve(started).then(function () {}, function (reason) {
      errorWritable(self, reason);
    });
  }
  Object.defineProperty(WritableStream.prototype, 'locked', {
    get: function () { return this.__writer !== null; }
  });

  function errorWritable(s, reason) {
    if (s.__state === 'errored' || s.__state === 'closed') return;
    s.__state = 'errored';
    s.__storedError = reason;
  }

  // Each operation waits for the previous one.
  function queueWrite(s, operation) {
    var result = s.__chain.then(function () {
      if (s.__state === 'errored') throw s.__storedError;
      return operation();
    });
    s.__chain = result.catch(function () {});
    return result;
  }

  WritableStream.prototype.getWriter = function () {
    if (this.locked) throw typeError('WritableStream is locked to a writer.');
    return new WritableStreamDefaultWriter(this);
  };

  WritableStream.prototype.abort = function (reason) {
    if (this.locked) return Promise.reject(typeError('WritableStream is locked to a writer.'));
    return abortWritable(this, reason);
  };

  WritableStream.prototype.close = function () {
    if (this.locked) return Promise.reject(typeError('WritableStream is locked to a writer.'));
    return closeWritable(this);
  };

  function closeWritable(s) {
    return queueWrite(s, function () {
      s.__state = 'closed';
      return Promise.resolve(typeof s.__sink.close === 'function' ? s.__sink.close() : undefined).then(function () {});
    });
  }

  function abortWritable(s, reason) {
    if (s.__state === 'closed') return Promise.reject(typeError('The stream is closed.'));
    errorWritable(s, reason === undefined ? new DOMException('The stream was aborted.', 'AbortError') : reason);
    var abort = typeof s.__sink.abort === 'function' ? s.__sink.abort(reason) : undefined;
    return Promise.resolve(abort).then(function () {});
  }

  function WritableStreamDefaultWriter(stream) {
    this.__stream = stream;
    stream.__writer = this;
    this.__closed = deferred();
    this.__closed.promise.catch(function () {});
    this.__ready = Promise.resolve();
  }
  Object.defineProperty(WritableStreamDefaultWriter.prototype, 'ready', {
    get: function () { return this.__ready; }
  });
  Object.defineProperty(WritableStreamDefaultWriter.prototype, 'closed', {
    get: function () { return this.__closed.promise; }
  });
  Object.defineProperty(WritableStreamDefaultWriter.prototype, 'desiredSize', {
    get: function () { return this.__stream ? this.__stream.__highWaterMark : null; }
  });
  WritableStreamDefaultWriter.prototype.write = function (chunk) {
    var s = this.__stream;
    if (!s) return Promise.reject(typeError('The writer has been released.'));
    return queueWrite(s, function () {
      if (s.__state === 'closed') throw typeError('The stream is closed.');
      return Promise.resolve(typeof s.__sink.write === 'function' ? s.__sink.write(chunk, s.__controller) : undefined).then(function () {});
    });
  };
  WritableStreamDefaultWriter.prototype.close = function () {
    if (!this.__stream) return Promise.reject(typeError('The writer has been released.'));
    var s = this.__stream;
    var closing = closeWritable(s);
    closing.then(this.__closed.resolve, this.__closed.reject);
    return closing;
  };
  WritableStreamDefaultWriter.prototype.abort = function (reason) {
    if (!this.__stream) return Promise.reject(typeError('The writer has been released.'));
    return abortWritable(this.__stream, reason);
  };
  WritableStreamDefaultWriter.prototype.releaseLock = function () {
    if (!this.__stream) return;
    this.__stream.__writer = null;
    this.__stream = null;
  };

  // ---- TransformStream ---------------------------------------------------

  function TransformStreamDefaultController(stream) {
    this.__stream = stream;
  }
  Object.defineProperty(TransformStreamDefaultController.prototype, 'desiredSize', {
    get: function () { return this.__stream.__readable.__controller.desiredSize; }
  });
  TransformStreamDefaultController.prototype.enqueue = function (chunk) {
    this.__stream.__readable.__controller.enqueue(chunk);
  };
  TransformStreamDefaultController.prototype.error = function (reason) {
    errorStream(this.__stream.__readable, reason);
    errorWritable(this.__stream.__writable, reason);
  };
  TransformStreamDefaultController.prototype.terminate = function () {
    this.__stream.__readable.__controller.close();
    errorWritable(this.__stream.__writable, new TypeError('The stream was terminated.'));
  };

  function TransformStream(transformer, writableStrategy, readableStrategy) {
    var t = transformer === undefined ? {} : transformer;
    this.__controller = null;
    var self = this;
    this.__readable = new ReadableStream({
      start: function () {}
    }, readableStrategy);
    this.__controller = new TransformStreamDefaultController(this);
    var started = typeof t.start === 'function' ? t.start(this.__controller) : undefined;
    this.__writable = new WritableStream({
      start: function () { return started; },
      write: function (chunk) {
        if (typeof t.transform === 'function') return t.transform(chunk, self.__controller);
        self.__controller.enqueue(chunk);
      },
      close: function () {
        return Promise.resolve(typeof t.flush === 'function' ? t.flush(self.__controller) : undefined).then(function () {
          self.__readable.__controller.close();
        });
      },
      abort: function (reason) {
        errorStream(self.__readable, reason);
      }
    }, writableStrategy);
  }
  Object.defineProperty(TransformStream.prototype, 'readable', {
    get: function () { return this.__readable; }
  });
  Object.defineProperty(TransformStream.prototype, 'writable', {
    get: function () { return this.__writable; }
  });

  // ---- text streams --------------------------------------------------------

  function TextDecoderStream(label, options) {
    var decoder = new TextDecoder(label, options);
    var transform = new TransformStream({
      transform: function (chunk, controller) {
        var text = decoder.decode(chunk, { stream: true });
        if (text.length) controller.enqueue(text);
      },
      flush: function (controller) {
        var text = decoder.decode();
        if (text.length) controller.enqueue(text);
      }
    });
    this.__transform = transform;
    this.encoding = decoder.encoding;
    this.fatal = decoder.fatal;
    this.ignoreBOM = decoder.ignoreBOM;
  }
  Object.defineProperty(TextDecoderStream.prototype, 'readable', {
    get: function () { return this.__transform.readable; }
  });
  Object.defineProperty(TextDecoderStream.prototype, 'writable', {
    get: function () { return this.__transform.writable; }
  });

  function TextEncoderStream() {
    var encoder = new TextEncoder();
    var transform = new TransformStream({
      transform: function (chunk, controller) {
        controller.enqueue(encoder.encode(String(chunk)));
      }
    });
    this.__transform = transform;
    this.encoding = 'utf-8';
  }
  Object.defineProperty(TextEncoderStream.prototype, 'readable', {
    get: function () { return this.__transform.readable; }
  });
  Object.defineProperty(TextEncoderStream.prototype, 'writable', {
    get: function () { return this.__transform.writable; }
  });

  // ---- compression -------------------------------------------------------
  // The stream's bytes go through zlib state kept by the host (zlib_host.rs), so
  // chunks come out as they go in.

  function compressionTransform(direction, format) {
    var formats = ['deflate', 'deflate-raw', 'gzip'];
    if (formats.indexOf(String(format)) < 0) throw typeError("Unsupported compression format: '" + format + "'");
    var id = __celeris_zlib_create(direction, String(format));
    return new TransformStream({
      transform: function (chunk, controller) {
        var out = __celeris_zlib_write(id, chunk, false);
        if (out.length) controller.enqueue(out);
      },
      flush: function (controller) {
        var out = __celeris_zlib_write(id, new Uint8Array(0), true);
        __celeris_zlib_close(id);
        if (out.length) controller.enqueue(out);
      }
    });
  }

  function CompressionStream(format) {
    this.__transform = compressionTransform('compress', format);
  }
  function DecompressionStream(format) {
    this.__transform = compressionTransform('decompress', format);
  }
  [CompressionStream, DecompressionStream].forEach(function (Stream) {
    Object.defineProperty(Stream.prototype, 'readable', { get: function () { return this.__transform.readable; } });
    Object.defineProperty(Stream.prototype, 'writable', { get: function () { return this.__transform.writable; } });
  });

  define(window, 'CompressionStream', CompressionStream);
  define(window, 'DecompressionStream', DecompressionStream);
  define(window, 'ReadableStream', ReadableStream);
  define(window, 'WritableStream', WritableStream);
  define(window, 'TransformStream', TransformStream);
  define(window, 'ReadableStreamDefaultReader', ReadableStreamDefaultReader);
  define(window, 'WritableStreamDefaultWriter', WritableStreamDefaultWriter);
  define(window, 'TextDecoderStream', TextDecoderStream);
  define(window, 'TextEncoderStream', TextEncoderStream);
})();
