//! Streaming compression for `CompressionStream` and `DecompressionStream`: one
//! flate2 state per stream, fed chunk by chunk, returning the output so far.
//! gzip is raw deflate with the gzip header and trailer written and read here.

use flate2::{Compress, Compression, Crc, Decompress, FlushCompress, FlushDecompress, Status};
use std::collections::BTreeMap;

const CHUNK: usize = 32 * 1024;

enum Stream {
    Deflate(Compress),
    Inflate(Decompress),
    Gzip { compress: Compress, crc: Crc, size: u64, header_sent: bool, trailer_sent: bool },
    Gunzip { decompress: Decompress, header: Vec<u8>, header_done: bool },
}

/// The live streams of one page, by the id the page holds them under.
#[derive(Default)]
pub struct Streams {
    next: u32,
    streams: BTreeMap<u32, Stream>,
}

impl Streams {
    /// A new stream: `compress` or `decompress`, with format `deflate`,
    /// `deflate-raw` or `gzip`. Its id.
    pub fn create(&mut self, direction: &str, format: &str) -> Result<u32, String> {
        let stream = match (direction, format) {
            ("compress", "deflate") => Stream::Deflate(Compress::new(Compression::default(), true)),
            ("compress", "deflate-raw") => Stream::Deflate(Compress::new(Compression::default(), false)),
            ("compress", "gzip") => Stream::Gzip {
                compress: Compress::new(Compression::default(), false),
                crc: Crc::new(),
                size: 0,
                header_sent: false,
                trailer_sent: false,
            },
            ("decompress", "deflate") => Stream::Inflate(Decompress::new(true)),
            ("decompress", "deflate-raw") => Stream::Inflate(Decompress::new(false)),
            ("decompress", "gzip") => Stream::Gunzip { decompress: Decompress::new(false), header: Vec::new(), header_done: false },
            _ => return Err("TypeError: unsupported compression format".to_string()),
        };
        self.next += 1;
        self.streams.insert(self.next, stream);
        Ok(self.next)
    }

    /// Feeds `input` (all of it, when `finish`), returning the output produced.
    pub fn write(&mut self, id: u32, input: &[u8], finish: bool) -> Result<Vec<u8>, String> {
        let stream = self.streams.get_mut(&id).ok_or_else(|| "TypeError: unknown stream".to_string())?;
        match stream {
            Stream::Deflate(compress) => run_compress(compress, input, finish),
            Stream::Inflate(decompress) => run_decompress(decompress, input, finish),
            Stream::Gzip { compress, crc, size, header_sent, trailer_sent } => {
                let mut out = Vec::new();
                if !*header_sent {
                    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0, 0, 0, 0, 0, 0, 0xff]);
                    *header_sent = true;
                }
                crc.update(input);
                *size += input.len() as u64;
                out.extend(run_compress(compress, input, finish)?);
                if finish && !*trailer_sent {
                    out.extend_from_slice(&crc.sum().to_le_bytes());
                    out.extend_from_slice(&(*size as u32).to_le_bytes());
                    *trailer_sent = true;
                }
                Ok(out)
            }
            Stream::Gunzip { decompress, header, header_done } => {
                if *header_done {
                    return run_decompress(decompress, input, finish);
                }
                header.extend_from_slice(input);
                match gzip_header_len(header) {
                    Some(len) => {
                        *header_done = true;
                        let rest = header.split_off(len);
                        header.clear();
                        run_decompress(decompress, &rest, finish)
                    }
                    None if finish => Err("TypeError: the data is not valid gzip data".to_string()),
                    None => Ok(Vec::new()),
                }
            }
        }
    }

    /// The stream is finished; its state goes.
    pub fn close(&mut self, id: u32) {
        self.streams.remove(&id);
    }
}

/// The length of a complete gzip header at the start of `data`, if it is complete.
fn gzip_header_len(data: &[u8]) -> Option<usize> {
    if data.len() < 10 {
        return None;
    }
    let flags = data[3];
    let mut at = 10;
    if flags & 0x04 != 0 {
        let xlen = u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) as usize;
        at += 2 + xlen;
    }
    for flag in [0x08u8, 0x10] {
        if flags & flag != 0 {
            let end = data.get(at..)?.iter().position(|&b| b == 0)?;
            at += end + 1;
        }
    }
    if flags & 0x02 != 0 {
        at += 2;
    }
    (data.len() >= at).then_some(at)
}

fn run_compress(compress: &mut Compress, input: &[u8], finish: bool) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut consumed = 0;
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let (in_before, out_before) = (compress.total_in(), compress.total_out());
        let flush = if finish { FlushCompress::Finish } else { FlushCompress::Sync };
        let status = compress
            .compress(&input[consumed..], &mut buffer, flush)
            .map_err(|error| format!("TypeError: compression failed: {error}"))?;
        consumed += (compress.total_in() - in_before) as usize;
        let produced = (compress.total_out() - out_before) as usize;
        out.extend_from_slice(&buffer[..produced]);
        let done = if finish { status == Status::StreamEnd } else { consumed >= input.len() && produced < CHUNK };
        if done || (produced == 0 && consumed >= input.len()) {
            return Ok(out);
        }
    }
}

fn run_decompress(decompress: &mut Decompress, input: &[u8], finish: bool) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut consumed = 0;
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let (in_before, out_before) = (decompress.total_in(), decompress.total_out());
        let flush = if finish { FlushDecompress::Finish } else { FlushDecompress::Sync };
        let status = decompress
            .decompress(&input[consumed..], &mut buffer, flush)
            .map_err(|error| format!("TypeError: the data is not valid compressed data: {error}"))?;
        consumed += (decompress.total_in() - in_before) as usize;
        let produced = (decompress.total_out() - out_before) as usize;
        out.extend_from_slice(&buffer[..produced]);
        if status == Status::StreamEnd || (consumed >= input.len() && produced < CHUNK) {
            return Ok(out);
        }
        if produced == 0 && consumed >= input.len() {
            return Ok(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Streams;

    fn round_trip(format: &str, chunk_in: usize, chunk_out: usize) {
        let mut streams = Streams::default();
        let compress = streams.create("compress", format).unwrap();
        let decompress = streams.create("decompress", format).unwrap();
        let text: Vec<u8> = b"hello zlib stream ".repeat(500);
        let mut packed = Vec::new();
        for chunk in text.chunks(chunk_in) {
            packed.extend(streams.write(compress, chunk, false).unwrap());
        }
        packed.extend(streams.write(compress, &[], true).unwrap());
        let mut restored = Vec::new();
        for chunk in packed.chunks(chunk_out) {
            restored.extend(streams.write(decompress, chunk, false).unwrap());
        }
        restored.extend(streams.write(decompress, &[], true).unwrap());
        assert_eq!(restored, text, "{format}");
    }

    #[test]
    fn deflate_round_trips_in_chunks() {
        round_trip("deflate", 700, 90);
        round_trip("deflate-raw", 700, 90);
    }

    #[test]
    fn gzip_round_trips_and_has_its_magic() {
        round_trip("gzip", 700, 90);
        let mut streams = Streams::default();
        let compress = streams.create("compress", "gzip").unwrap();
        let packed = streams.write(compress, b"x", true).unwrap();
        assert_eq!(&packed[..2], &[0x1f, 0x8b]);
    }

    #[test]
    fn unknown_formats_are_rejected() {
        assert!(Streams::default().create("compress", "lzma").is_err());
    }
}
