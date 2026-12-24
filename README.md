# Celeris

Browser engine written from scratch in Rust. No WebView, no Servo or Chromium parts.

It loads a page, runs its scripts, and gives back a display list. It has no window of its own: the browser that embeds it draws the page. [Rune](https://github.com/SkuldNorniern/rune) is that browser.

Status: in development. Many real sites load and work, others still have broken layout or script errors.

## What works

- HTML parsing, and CSS with flex, grid, tables, floats, custom properties, media and container queries
- Page scripts on [Liora](https://github.com/SkuldNorniern/liora), with the DOM, events, `fetch`, workers, modules, IndexedDB and WebSocket
- Forms, text selection, scrolling, frames
- HTTP/1.1 over TLS (rustls), cookies, connection reuse, gzip and deflate
- Layout and styling spread over several threads

Not there yet: video playback, web fonts, CSS animations.

## Use

Rust 1.90 or newer.

```bash
cargo build --release
cargo run -p celeris-shell -- https://example.com
```

`celeris-shell` is a small [Aurea](https://github.com/SkuldNorniern/aurea) window for looking at pages, only for testing. `Ctrl+L` address, `Enter` go, `Alt+Left/Right` back and forward, `F5` reload, `F12` log panel.

`CELERIS_PROFILE=1` prints where the load time went.

## Source

- `src/html`, `src/css`, `src/dom` parsing, styles, the tree
- `src/rendering` layout and display lists
- `src/script` page scripts and the web APIs
- `src/networking` HTTP, cookies, WebSocket
- `src/forms`, `src/storage.rs`, `src/indexed_db.rs` controls and stored data
- `shell` the test window
