//! Video and sound. Celeris has no decoder and no speaker: the embedder gives the pages a
//! [`MediaBackend`], and paints the players its display lists name ([`DisplayItem::Video`]).
//!
//! [`DisplayItem::Video`]: crate::rendering::DisplayItem::Video

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// Makes the players of the pages' media elements.
pub trait MediaBackend: Send + Sync {
    /// Whether it plays `mime`, a type with its codecs such as `video/mp4; codecs="avc1.64001f"`.
    fn supports(&self, mime: &str) -> bool;

    /// A paused player without anything to play: the page adds buffers and fills them.
    fn stream(&self) -> Arc<dyn MediaPlayer>;

    /// A paused player of a whole file, which has a picture when `video`.
    fn file(&self, bytes: Vec<u8>, video: bool) -> Arc<dyn MediaPlayer>;
}

/// What a player is at. Times are in seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MediaStatus {
    pub position: f64,
    pub duration: Option<f64>,
    /// The picture's size in pixels, once known. Sound has none.
    pub size: Option<(u32, u32)>,
    pub has_sound: bool,
    pub ended: bool,
    pub failed: bool,
}

/// One playing element. The page's thread calls it while the embedder draws it on another.
pub trait MediaPlayer: Send + Sync {
    /// What the display list calls it. No other player of the process has the same.
    fn id(&self) -> u64;
    fn status(&self) -> MediaStatus;
    fn play(&self);
    fn pause(&self);
    fn seek(&self, seconds: f64);
    /// From 0 to 1.
    fn set_volume(&self, volume: f32);

    /// Adds a buffer to a stream, with a picture in it when `video`. Returns its number, counted
    /// from 0.
    fn add_buffer(&self, video: bool) -> usize;
    fn append(&self, buffer: usize, bytes: &[u8]) -> Result<(), String>;
    /// Forgets the part that has come incompletely.
    fn abort(&self, buffer: usize);
    /// Adds `seconds` to the times of what is appended from now on.
    fn set_offset(&self, buffer: usize, seconds: f64);
    fn remove(&self, buffer: usize, from: f64, to: f64);
    /// The bytes a buffer holds.
    fn buffer_size(&self, buffer: usize) -> usize;
    /// The times there are, of one buffer or of all of them together.
    fn buffered(&self, buffer: Option<usize>) -> Vec<(f64, f64)>;
    /// Nothing more follows.
    fn finish(&self);
    fn set_duration(&self, seconds: Option<f64>);
}

thread_local! {
    /// The player each media element of this thread's pages shows, with the picture's size.
    static SHOWN: RefCell<HashMap<usize, (u64, f32, f32)>> = RefCell::new(HashMap::new());
}

/// Has the element `node` show `player`, or nothing when it is 0.
pub(crate) fn show(node: usize, player: u64, width: f32, height: f32) {
    SHOWN.with_borrow_mut(|shown| {
        if player == 0 {
            shown.remove(&node);
        } else {
            shown.insert(node, (player, width, height));
        }
    });
}

pub(crate) fn shown(node: usize) -> Option<(u64, f32, f32)> {
    SHOWN.with_borrow(|shown| shown.get(&node).copied())
}

#[cfg(all(test, feature = "liora"))]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::rendering::DisplayItem;
    use crate::{Browser, BrowserConfig};

    /// Knows ten seconds of a 40 by 20 picture once it has bytes.
    #[derive(Default)]
    struct Player {
        id: u64,
        state: Mutex<State>,
    }

    #[derive(Default)]
    struct State {
        calls: Vec<String>,
        position: f64,
        bytes: usize,
        duration: Option<f64>,
        buffers: usize,
    }

    impl Player {
        fn note(&self, call: String) {
            self.state.lock().unwrap().calls.push(call);
        }
    }

    impl MediaPlayer for Player {
        fn id(&self) -> u64 {
            self.id
        }
        fn status(&self) -> MediaStatus {
            let state = self.state.lock().unwrap();
            let known = state.bytes > 0;
            MediaStatus {
                position: state.position,
                duration: state.duration.or(known.then_some(10.0)),
                size: known.then_some((40, 20)),
                has_sound: known,
                ended: known && state.position >= 10.0,
                failed: false,
            }
        }
        fn play(&self) {
            self.note("play".into());
        }
        fn pause(&self) {
            self.note("pause".into());
        }
        fn seek(&self, seconds: f64) {
            self.state.lock().unwrap().position = seconds;
        }
        fn set_volume(&self, volume: f32) {
            self.note(format!("volume {volume}"));
        }
        fn add_buffer(&self, _video: bool) -> usize {
            let mut state = self.state.lock().unwrap();
            state.buffers += 1;
            state.buffers - 1
        }
        fn append(&self, _buffer: usize, bytes: &[u8]) -> Result<(), String> {
            if bytes == b"bad" {
                return Err("damaged".into());
            }
            self.state.lock().unwrap().bytes += bytes.len();
            Ok(())
        }
        fn abort(&self, _buffer: usize) {}
        fn set_offset(&self, _buffer: usize, _seconds: f64) {}
        fn remove(&self, _buffer: usize, _from: f64, _to: f64) {}
        fn buffer_size(&self, _buffer: usize) -> usize {
            self.state.lock().unwrap().bytes
        }
        fn buffered(&self, _buffer: Option<usize>) -> Vec<(f64, f64)> {
            if self.state.lock().unwrap().bytes > 0 { vec![(0.0, 10.0)] } else { Vec::new() }
        }
        fn finish(&self) {
            self.note("finish".into());
        }
        fn set_duration(&self, seconds: Option<f64>) {
            self.state.lock().unwrap().duration = seconds;
        }
    }

    #[derive(Default)]
    struct Backend(Mutex<Vec<Arc<Player>>>);

    impl MediaBackend for Backend {
        fn supports(&self, mime: &str) -> bool {
            mime.starts_with("video/webm") || mime.starts_with("audio/webm")
        }
        fn stream(&self) -> Arc<dyn MediaPlayer> {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let player = Arc::new(Player { id: NEXT.fetch_add(1, Ordering::Relaxed), ..Player::default() });
            self.0.lock().unwrap().push(Arc::clone(&player));
            player
        }
        fn file(&self, bytes: Vec<u8>, _video: bool) -> Arc<dyn MediaPlayer> {
            let player = self.stream();
            player.append(0, &bytes).unwrap();
            player
        }
    }

    /// Runs `html` for a while. Returns what it logged, the players it made and its pictures.
    async fn run(html: &str, steps: usize) -> (Vec<String>, Vec<Arc<Player>>, Vec<DisplayItem>) {
        let backend = Arc::new(Backend::default());
        let mut browser = Browser::new(BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.set_viewport_size(800, 600);
        browser.set_media_backend(backend.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        browser.set_console_log_sender(tx);
        browser.load_html(html, "https://example.test/media").await.unwrap();
        let mut list = browser.reflow();
        for _ in 0..steps {
            browser.pump();
            list = browser.reflow().or(list);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let videos = list.iter().flat_map(|list| list.items()).filter(|item| matches!(item, DisplayItem::Video { .. })).cloned().collect();
        let players = backend.0.lock().unwrap().clone();
        (rx.try_iter().map(|(_, text)| text).collect(), players, videos)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_media_source_plays_into_its_element() {
        let html = "<body style='margin:0'><video id=v style='width:100px;height:100px' muted></video><script>
            var v = document.getElementById('v'), seen = [], ms = new MediaSource();
            ['loadstart','durationchange','loadedmetadata','loadeddata','canplay','canplaythrough','play','playing','seeking','seeked','pause','ended','error'].forEach(function (type) {
                v.addEventListener(type, function () { seen.push(type); if (type === 'playing') v.currentTime = 10; if (type === 'ended') console.log(seen.join(' ')); });
            });
            ms.addEventListener('sourceopen', function () {
                var b = ms.addSourceBuffer('video/webm; codecs=\"vp9\"');
                ms.duration = 10;
                b.addEventListener('updateend', function () { console.log('updated ' + b.updating + ' ' + b.buffered.length + ' ' + b.buffered.end(0) + ' ' + ms.sourceBuffers.length); ms.endOfStream(); });
                b.appendBuffer(new Uint8Array([1, 2, 3]));
                try { b.appendBuffer(new Uint8Array(1)); } catch (e) { console.log(e.name + ' ' + b.updating); }
                try { ms.addSourceBuffer('video/mp4'); } catch (e) { console.log(e.name); }
            });
            v.src = URL.createObjectURL(ms);
            v.play().then(function () { console.log('started ' + v.videoWidth + 'x' + v.videoHeight + ' ' + v.duration + ' ' + v.paused); });
        </script>";
        let (logs, players, videos) = run(html, 80).await;
        for line in [
            "InvalidStateError true",
            "NotSupportedError",
            "updated false 1 10 1",
            "started 40x20 10 false",
            "loadstart play durationchange loadedmetadata loadeddata canplay canplaythrough playing seeking seeked pause ended",
        ] {
            assert!(logs.iter().any(|log| log == line), "no {line:?} in {logs:#?}");
        }
        let [player] = players.as_slice() else { panic!("{} players", players.len()) };
        assert_eq!(player.state.lock().unwrap().calls[..2], ["volume 0", "play"]);
        // Whole within its box, as wide as it.
        let [DisplayItem::Video { player: shown, x, y, width, height }] = videos.as_slice() else { panic!("{videos:?}") };
        assert_eq!((*shown, *x, *y, *width, *height), (player.id, 0.0, 25.0, 100.0, 50.0));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sound_waits_for_the_user_and_damage_is_told() {
        let html = "<video id=v></video><video id=w muted></video><script>
            var v = document.getElementById('v'), w = document.getElementById('w');
            v.srcObject = new MediaSource();
            v.play().catch(function (e) { console.log(e.name + ' ' + v.paused); });
            var ms = new MediaSource();
            w.onerror = function () { console.log('error ' + w.error.code + ' ' + ms.readyState); };
            ms.onsourceopen = function () { ms.addSourceBuffer('video/webm').appendBuffer(new TextEncoder().encode('bad')); };
            ms.addEventListener('sourceopen', ms.onsourceopen);
            w.setAttribute('src', URL.createObjectURL(ms));
            console.log(MediaSource.isTypeSupported('video/webm') + ' ' + MediaSource.isTypeSupported('video/mp4') + ' ' + w.canPlayType('video/webm; codecs=\"vp9\"'));
        </script>";
        let (logs, _, videos) = run(html, 40).await;
        for line in ["NotAllowedError true", "error 3 ended", "true false probably"] {
            assert!(logs.iter().any(|log| log == line), "no {line:?} in {logs:#?}");
        }
        assert!(videos.is_empty(), "{videos:?}");
    }

    #[tokio::test]
    async fn a_page_the_user_acted_on_lets_the_next_of_its_site_play() {
        let page = "<video id=v></video><script>v = document.getElementById('v'); v.srcObject = new MediaSource(); v.play().catch(function (e) { console.log(e.name); }); console.log('active ' + navigator.userActivation.hasBeenActive);</script>";
        let mut browser = Browser::new(BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        browser.set_media_backend(Arc::new(Backend::default()));
        browser.load_html(page, "https://www.example.test/a").await.unwrap();
        assert!(!browser.user_acted_near("https://example.test/b"));
        browser.pointer_down(5.0, 5.0);
        assert!(browser.user_acted_near("https://example.test/b") && browser.user_acted_near("https://m.example.test/"));
        assert!(!browser.user_acted_near("https://other.test/"));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut next = Browser::new(BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
        next.set_media_backend(Arc::new(Backend::default()));
        next.set_console_log_sender(tx);
        next.set_user_active();
        next.load_html(page, "https://example.test/b").await.unwrap();
        next.pump();
        let logs: Vec<String> = rx.try_iter().map(|(_, text)| text).collect();
        assert_eq!(logs, ["active true"]);
    }
}
