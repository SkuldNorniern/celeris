// Messages between a page and its frames. A frame's `window.parent` and
// `top` post to the page that embeds it; a page's iframe `contentWindow`
// posts to that frame. The host carries the messages between the browsers
// (lib.rs `Browser::pump`); delivery here is a `message` event on window,
// with `source` naming the other side.
(function () {
  var clone = window.__celeris_clone;

  // The window of the frame at `node`, as this page sees it.
  var frameWindows = {};
  function frameWindow(node) {
    if (!frameWindows[node]) {
      frameWindows[node] = {
        postMessage: function (data) {
          __celeris_frame_send(node, clone.encode(data));
        },
        closed: false
      };
    }
    return frameWindows[node];
  }

  // Set up from the host's flag: a frame's parent is the page that embeds it.
  var parentWindow = window;
  if (typeof __celeris_in_frame === 'boolean' && __celeris_in_frame) {
    parentWindow = {
      postMessage: function (data) {
        __celeris_frame_send(0, clone.encode(data));
      },
      closed: false
    };
  }
  window.parent = parentWindow;
  window.top = parentWindow;

  // iframe.contentWindow reads the frame's node from its element.
  var iframeProto = Object.getPrototypeOf(document.createElement('iframe'));
  Object.defineProperty(iframeProto, 'contentWindow', {
    configurable: true,
    get: function () {
      var node = this.__celeris_node();
      return node === undefined || node < 0 ? null : frameWindow(node);
    }
  });

  // Called by the host with a message from the parent (node 0) or a frame.
  window.__celeris_frame_receive = function (node, text) {
    var event = new Event('message');
    event.data = clone.decode(text);
    event.origin = '';
    event.lastEventId = '';
    event.source = node === 0 ? parentWindow : frameWindow(node);
    event.ports = [];
    window.dispatchEvent(event);
  };
})();
