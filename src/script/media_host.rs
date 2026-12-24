//! The host calls behind `media_prelude.js`: they pass a page's media elements and `MediaSource`s
//! on to the players of the embedder's [`MediaBackend`].

use std::collections::HashMap;
use std::sync::Arc;

use liora::runtime::Value;

use crate::media::{MediaBackend, MediaPlayer};

#[derive(Default)]
pub(super) struct Media {
    pub(super) backend: Option<Arc<dyn MediaBackend>>,
    /// The page's players, by the id the page has.
    players: HashMap<u64, Arc<dyn MediaPlayer>>,
}

impl Media {
    pub(super) fn supports(&self, mime: &str) -> bool {
        self.backend.as_ref().is_some_and(|backend| backend.supports(mime))
    }

    /// A player of `file`, or one to stream into. 0 without a backend.
    pub(super) fn open(&mut self, file: Option<Vec<u8>>, video: bool) -> u64 {
        let Some(backend) = &self.backend else { return 0 };
        let player = match file {
            Some(bytes) => backend.file(bytes, video),
            None => backend.stream(),
        };
        let id = player.id();
        self.players.insert(id, player);
        id
    }

    /// Appends to a buffer. Returns what is wrong with the bytes, empty when nothing is.
    pub(super) fn append(&self, player: u64, buffer: usize, bytes: &[u8]) -> String {
        match self.players.get(&player) {
            Some(player) => player.append(buffer, bytes).err().unwrap_or_default(),
            None => "the player is gone".into(),
        }
    }

    /// Does `action` with the numbers `a`, `b` and `c`, and returns its answer.
    pub(super) fn call(&mut self, id: u64, action: &str, a: f64, b: f64, c: f64) -> Value {
        let Some(player) = self.players.get(&id) else { return Value::Undefined };
        let buffer = a.max(0.0) as usize;
        match action {
            "play" => player.play(),
            "pause" => player.pause(),
            "seek" => player.seek(a),
            "volume" => player.set_volume(a as f32),
            "duration" => player.set_duration(a.is_finite().then_some(a)),
            "finish" => player.finish(),
            "buffer" => return Value::Int(player.add_buffer(a > 0.0) as i32),
            "abort" => player.abort(buffer),
            "offset" => player.set_offset(buffer, b),
            "remove" => player.remove(buffer, b, c),
            "size" => return Value::Number(player.buffer_size(buffer) as f64),
            "buffered" => {
                let ranges = player.buffered((a >= 0.0).then_some(buffer));
                let text: Vec<String> = ranges.iter().map(|(from, to)| format!("{from},{to}")).collect();
                return Value::String(text.join(",").as_str().into());
            }
            "status" => {
                let status = player.status();
                let (width, height) = status.size.unwrap_or_default();
                let flag = |on: bool| u8::from(on);
                let text = format!(
                    "{},{},{width},{height},{},{},{}",
                    status.position,
                    status.duration.unwrap_or(-1.0),
                    flag(status.has_sound),
                    flag(status.ended),
                    flag(status.failed)
                );
                return Value::String(text.as_str().into());
            }
            "close" => {
                player.pause();
                self.players.remove(&id);
            }
            _ => {}
        }
        Value::Undefined
    }
}

impl Drop for Media {
    /// The page is gone, and its sound with it.
    fn drop(&mut self) {
        self.players.values().for_each(|player| player.pause());
    }
}
