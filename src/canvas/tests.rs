use std::sync::Arc;

use super::*;
use crate::{Browser, BrowserConfig};

/// Letters are boxes of half the size; every file is two red pixels over two blue ones.
struct Backend;

impl CanvasBackend for Backend {
    fn outline(&self, text: &str, style: &TextStyle) -> Outline {
        let mut out = Outline::default();
        for i in 0..text.chars().count() {
            let x = i as f32 * style.size / 2.0;
            out.move_to(x, -style.size);
            out.line_to(x + style.size / 2.0, -style.size);
            out.line_to(x + style.size / 2.0, 0.0);
            out.line_to(x, 0.0);
            out.close();
        }
        out
    }

    fn decode(&self, file: &[u8]) -> Option<Pixels> {
        (file != b"bad").then(|| Pixels { width: 2, height: 2, rgba: [[255, 0, 0, 255], [255, 0, 0, 255], [0, 0, 255, 255], [0, 0, 255, 255]].concat() })
    }
}

/// Runs `script` with `c`, a canvas of 20 by 20 on the page, its context `x`, and `at(x, y)`, which
/// gives a pixel. Returns what it logged and what the page shows.
async fn run(script: &str) -> (Vec<String>, Vec<DisplayItem>) {
    let mut browser = Browser::new(BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
    browser.set_viewport_size(800, 600);
    browser.set_canvas_backend(Arc::new(Backend));
    let (tx, rx) = std::sync::mpsc::channel();
    browser.set_console_log_sender(tx);
    let html = format!(
        "<body style='margin:0'><canvas id=c width=20 height=20></canvas><script>
        var c = document.getElementById('c'), x = c.getContext('2d');
        function at(px, py, from) {{ return Array.from((from || x).getImageData(px, py, 1, 1).data).join(); }}
        try {{ {script} }} catch (e) {{ console.log('threw ' + e.name + ' ' + e.message); }}</script>"
    );
    browser.load_html(&html, "https://example.test/canvas").await.unwrap();
    for _ in 0..10 {
        browser.pump();
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let items = browser.reflow().unwrap().items().to_vec();
    (rx.try_iter().map(|(_, text)| text).collect(), items)
}

async fn logs(script: &str) -> Vec<String> {
    run(script).await.0
}

#[tokio::test]
async fn shapes_cover_their_pixels_and_the_page_shows_them() {
    let (logs, items) = run("x.fillStyle = '#ff0000'; x.fillRect(2, 2, 4, 4);
        x.fillStyle = 'rgba(0, 0, 255, 0.5)'; x.fillRect(4, 4, 4, 4);
        x.fillStyle = '#000'; x.fillRect(10.5, 10, 1, 1);
        console.log(at(2, 2), at(1, 2), at(5, 5), at(7, 7), at(10, 10), at(11, 10));
        x.clearRect(2, 2, 1, 1); console.log(at(2, 2), at(3, 2));
        x.beginPath(); x.arc(15, 5, 4, 0, 7); x.fill(); console.log(at(15, 5), at(11, 1), x.isPointInPath(15, 5), x.isPointInPath(11, 1));
        x.beginPath(); x.rect(0, 12, 8, 8); x.rect(2, 14, 4, 4); x.fill('evenodd'); console.log(at(0, 12), at(3, 15));
        x.lineWidth = 2; x.strokeStyle = '#00ff00'; x.strokeRect(12, 12, 6, 6); console.log(at(11, 11), at(14, 14), at(12, 15));")
    .await;
    assert_eq!(logs, [
        "255,0,0,255 0,0,0,0 127,0,128,255 0,0,255,128 0,0,0,128 0,0,0,128",
        "0,0,0,0 255,0,0,255",
        "0,0,0,255 0,0,0,0 true false",
        "0,0,0,255 0,0,0,0",
        "0,255,0,255 0,0,0,0 0,255,0,255",
    ]);
    let [DisplayItem::Canvas { pixels: Some(pixels), x, y, width, height, .. }] = items.iter().filter(|i| matches!(i, DisplayItem::Canvas { .. })).collect::<Vec<_>>()[..] else { panic!("{items:?}") };
    assert_eq!((*x, *y, *width, *height, pixels.width), (0.0, 0.0, 20.0, 20.0, 20));
    assert_eq!(pixels.rgba[(2 * 20 + 3) * 4..][..4], [255, 0, 0, 255]);
}

#[tokio::test]
async fn state_matrices_clips_and_paths_hold() {
    let logs = logs("x.save(); x.beginPath(); x.rect(0, 0, 5, 20); x.clip(); x.translate(3, 3); x.scale(2, 2); x.fillRect(0, 0, 4, 1); x.restore();
        console.log(at(4, 4), at(5, 4), at(3, 5)); x.fillRect(18, 0, 1, 1); console.log(at(18, 0));
        x.save(); x.beginPath(); x.moveTo(0, 10); x.lineTo(10, 10); x.lineTo(0, 20); x.clip(); x.fillRect(0, 10, 10, 10); x.restore(); console.log(at(1, 12), at(9, 18));
        var p = new Path2D('M10 10h4v4h-4z'); x.setTransform(1, 0, 0, 1, 4, 0); x.fill(p); console.log(at(15, 12), at(12, 12), x.isPointInPath(p, 15, 12)); x.resetTransform();
        x.lineWidth = 0; x.lineCap = 'nope'; x.font = 'nonsense'; x.globalCompositeOperation = 'x'; console.log(x.lineWidth, x.lineCap, x.font, x.globalCompositeOperation);
        x.font = 'italic 700 12pt/2 Arial, serif'; console.log(x.font); x.setLineDash([1, 2, 3]); console.log(x.getLineDash().join());
        x.beginPath(); x.setLineDash([4, 4]); x.lineWidth = 2; x.moveTo(0, 7); x.lineTo(20, 7); x.stroke(); console.log(at(1, 7), at(5, 7), at(9, 7));
        c.width = 20; console.log(at(9, 7), x.lineWidth, c.getContext('2d') === x, c.getContext('webgl'));")
    .await;
    assert_eq!(logs, [
        "0,0,0,255 0,0,0,0 0,0,0,0", "0,0,0,255", "0,0,0,255 0,0,0,0", "0,0,0,255 0,0,0,0 true",
        "1 butt 10px sans-serif source-over", "italic bold 16px Arial, serif", "1,2,3,1,2,3", "0,0,0,255 0,0,0,0 0,0,0,255", "0,0,0,0 1 true null",
    ]);
}

#[tokio::test]
async fn gradients_patterns_and_compositing_follow_the_standard() {
    let logs = logs("var g = x.createLinearGradient(0, 0, 20, 0); g.addColorStop(0, '#000'); g.addColorStop(1, '#fff'); x.fillStyle = g; x.fillRect(0, 0, 20, 5); console.log(at(0, 0), at(10, 0), at(19, 0));
        g = x.createRadialGradient(10, 10, 0, 10, 10, 5); g.addColorStop(0, 'red'); g.addColorStop(1, 'blue'); x.fillStyle = g; x.fillRect(0, 5, 20, 10); console.log(at(0, 10), at(10, 10));
        var o = new OffscreenCanvas(2, 1), q = o.getContext('2d'); q.fillStyle = 'lime'; q.fillRect(0, 0, 1, 1); x.fillStyle = x.createPattern(o, 'repeat'); x.clearRect(0, 0, 20, 20); x.fillRect(0, 0, 20, 20); console.log(at(0, 0), at(1, 0), at(6, 9));
        function mix(how) { x.globalCompositeOperation = 'source-over'; x.clearRect(0, 0, 20, 20); x.fillStyle = '#f00'; x.fillRect(0, 0, 10, 10); x.globalCompositeOperation = how; x.fillStyle = '#00f'; x.fillRect(5, 0, 10, 10); return how + ' ' + [at(1, 1), at(6, 1), at(12, 1)].join(' '); }
        ['source-in', 'destination-out', 'destination-over', 'copy', 'xor', 'lighter', 'multiply'].forEach(function (how) { console.log(mix(how)); });
        x.globalCompositeOperation = 'source-over'; x.clearRect(0, 0, 20, 20); x.shadowColor = '#0f0'; x.shadowOffsetX = 8; x.fillStyle = '#f00'; x.fillRect(0, 0, 4, 4); console.log(at(1, 1), at(9, 1), at(5, 1));
        x.shadowBlur = 4; x.fillRect(0, 10, 4, 4); console.log(+at(9, 12).split(',')[3] > 100, +at(13, 12).split(',')[3] > 0);")
    .await;
    assert_eq!(logs, [
        "6,6,6,255 134,134,134,255 249,249,249,255", "0,0,255,255 219,0,36,255", "0,255,0,255 0,0,0,0 0,255,0,255",
        "source-in 0,0,0,0 0,0,255,255 0,0,0,0", "destination-out 255,0,0,255 0,0,0,0 0,0,0,0", "destination-over 255,0,0,255 255,0,0,255 0,0,255,255",
        "copy 0,0,0,0 0,0,255,255 0,0,255,255", "xor 255,0,0,255 0,0,0,0 0,0,255,255", "lighter 255,0,0,255 255,0,255,255 0,0,255,255", "multiply 255,0,0,255 0,0,0,255 0,0,255,255",
        "255,0,0,255 0,255,0,255 0,0,0,0", "true true",
    ]);
}

#[tokio::test]
async fn pixels_text_and_files_go_in_and_out() {
    let logs = logs("var d = new ImageData(new Uint8ClampedArray([1, 2, 3, 4, 5, 6, 7, 8]), 2); x.putImageData(d, 19, 0); x.putImageData(d, 3, 3, 1, 0, 1, 1); console.log(at(19, 0), at(3, 3), at(4, 3), at(-5, 50));
        x.font = '10px serif'; x.fillText('ab', 2, 18); console.log(at(3, 10), at(11, 10), at(13, 10), x.measureText('ab').actualBoundingBoxAscent);
        x.textAlign = 'right'; x.textBaseline = 'top'; x.clearRect(0, 0, 20, 20); x.fillText('a', 20, 0); console.log(at(16, 5), at(12, 5), x.measureText('a') instanceof TextMetrics);
        var i = new Image(); i.src = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFElEQVR42mP8z8BQz0AEYBxVSF+FAAhKDveksOjmAAAAAElFTkSuQmCC';
        i.onload = function () { x.imageSmoothingEnabled = false; x.drawImage(i, 0, 0, 10, 10); console.log(i.naturalWidth, at(1, 1), at(1, 8)); };
        console.log(c.toDataURL().slice(0, 32), document.createElement('canvas').toDataURL('image/webp').slice(0, 14)); c.toBlob(function (b) { console.log(b.type, b.size > 60);
            createImageBitmap(b).then(function (m) { console.log(m.width, m.height); m.close(); console.log(m.width); return createImageBitmap(new Blob(['bad'])); }).catch(function (e) { console.log(e.name); }); });
        var z = document.createElement('canvas'); z.width = 0; console.log(z.toDataURL()); z.width = 100000; console.log(z.getContext('2d') !== null, z.toDataURL());")
    .await;
    assert_eq!(logs, [
        "1,2,3,4 0,0,0,0 5,6,7,8 0,0,0,0", "0,0,0,255 0,0,0,255 0,0,0,0 10", "0,0,0,255 0,0,0,0 true", "data:image/png;base64,iVBORw0KGg data:image/png",
        "data:,", "true data:,", "image/png true", "2 2", "0", "InvalidStateError", "2 255,0,0,255 0,0,255,255",
    ]);
}

#[tokio::test]
async fn a_stranger_picture_locks_the_canvas() {
    let mut canvases = Canvases::default();
    let picture = canvases.keep(Pixels { width: 1, height: 1, rgba: vec![9; 4] }, true);
    let Answer::Number(canvas) = canvases.call("new", 0, [&[]; 3], [4.0, 4.0, 0.0, 0.0]) else { panic!() };
    let bytes = |list: &[f32]| list.iter().flat_map(|n| n.to_ne_bytes()).collect::<Vec<u8>>();
    let look = bytes(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    assert!(matches!(canvases.call("get", canvas, [&[]; 3], [0.0, 0.0, 1.0, 1.0]), Answer::Bytes(_)));
    canvases.call("draw", canvas, [&bytes(&[0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0]), &[], &look], [f64::from(picture), 0.0, 0.0, 0.0]);
    let Answer::Number(copy) = canvases.call("copy", canvas, [&[]; 3], [0.0; 4]) else { panic!() };
    for id in [picture, canvas, copy] {
        assert!(matches!(canvases.call("get", id, [&[]; 3], [0.0, 0.0, 1.0, 1.0]), Answer::None));
        assert!(matches!(canvases.call("png", id, [&[]; 3], [0.0; 4]), Answer::None));
    }
    // Another page cannot name them.
    assert!(matches!(Canvases::default().call("readable", canvas, [&[]; 3], [0.0; 4]), Answer::None));
    drop(canvases);
    STORE.with_borrow(|store| assert!(store.surfaces.is_empty() && store.bytes == 0));
}

#[tokio::test]
async fn hostile_drawing_ends_soon() {
    let started = std::time::Instant::now();
    let logs = logs("c.width = c.height = 4000; x.beginPath(); for (var i = 0; i < 20000; i++) x.lineTo(i % 2 ? 1e30 : -1e30, i % 3 ? 1e9 : -1e9); x.fill(); x.setLineDash([1e-6]); x.lineWidth = 1e9; x.stroke();
        x.scale(1e-20, 0); x.fillRect(0, 0, 1e30, 1); x.arc(0, 0, 1e30, 0, 1e30); x.fill(); x.ellipse(NaN, 1, 1, 1, 1, 1, 1);
        var many = 0; try { for (i = 0; i < 40; i++) { var o = new OffscreenCanvas(8000, 8000); if (o.getContext('2d').getImageData(0, 0, 1, 1)) many++; } } catch (e) {} console.log('done');")
    .await;
    assert_eq!(logs, ["done"]);
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
}
