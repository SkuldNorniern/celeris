//! A WebSocket connection run on its own thread. The page side only sends
//! commands and drains [`Event`]s, so blocking socket I/O never runs on the
//! page's thread.

use super::websocket::{check_handshake, encode_frame, handshake_request, new_key, Decoder, Message};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

pub const CONNECTING: u8 = 0;
pub const OPEN: u8 = 1;
pub const CLOSING: u8 = 2;
pub const CLOSED: u8 = 3;

/// What the socket reports to the page.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Open { protocol: String },
    Message(Message),
    Error(String),
    Close { code: u16, reason: String, clean: bool },
}

enum Command {
    Send(Message),
    Close { code: u16, reason: String },
}

/// The page's handle on one socket.
pub struct Socket {
    commands: Sender<Command>,
    events: Receiver<Event>,
    state: Arc<AtomicU8>,
    pub url: String,
}

/// `ws://host[:port]/path` as (host, port, path), or the reason it is not usable.
pub fn parse_ws_url(url: &str) -> Result<(String, u16, String), String> {
    if url.starts_with("wss://") {
        return Err("wss is not supported yet".into());
    }
    let rest = url.strip_prefix("ws://").ok_or("URL scheme must be ws or wss")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| "bad port")?),
        None => (authority.to_string(), 80),
    };
    if host.is_empty() {
        return Err("missing host".into());
    }
    Ok((host, port, path.to_string()))
}

impl Socket {
    /// Starts connecting in the background; events arrive through [`Socket::poll`].
    pub fn connect(url: &str, protocols: Vec<String>) -> Socket {
        let (commands, command_rx) = channel();
        let (event_tx, events) = channel();
        let state = Arc::new(AtomicU8::new(CONNECTING));
        let thread_state = Arc::clone(&state);
        let target = url.to_string();
        std::thread::spawn(move || run(&target, protocols, command_rx, event_tx, thread_state));
        Socket { commands, events, state, url: url.to_string() }
    }

    pub fn ready_state(&self) -> u8 {
        self.state.load(Ordering::SeqCst)
    }

    /// Queues a message; ignored unless the socket is open.
    pub fn send(&self, message: Message) -> bool {
        if self.ready_state() != OPEN {
            return false;
        }
        self.commands.send(Command::Send(message)).is_ok()
    }

    pub fn close(&self, code: u16, reason: String) {
        if matches!(self.ready_state(), CONNECTING | OPEN) {
            self.state.store(CLOSING, Ordering::SeqCst);
            let _ = self.commands.send(Command::Close { code, reason });
        }
    }

    /// Everything that has happened since the last call.
    pub fn poll(&self) -> Vec<Event> {
        let mut out = Vec::new();
        loop {
            match self.events.try_recv() {
                Ok(event) => out.push(event),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
        out
    }
}

fn run(url: &str, protocols: Vec<String>, commands: Receiver<Command>, events: Sender<Event>, state: Arc<AtomicU8>) {
    let fail = |message: String| {
        let _ = events.send(Event::Error(message.clone()));
        let _ = events.send(Event::Close { code: 1006, reason: String::new(), clean: false });
        state.store(CLOSED, Ordering::SeqCst);
    };
    let (host, port, path) = match parse_ws_url(url) {
        Ok(parts) => parts,
        Err(message) => return fail(message),
    };
    let mut stream = match TcpStream::connect((host.as_str(), port)) {
        Ok(stream) => stream,
        Err(error) => return fail(format!("connection failed: {error}")),
    };
    let key = new_key();
    let origin = format!("http://{host}");
    let request = handshake_request(&format!("{host}:{port}"), &path, &key, &protocols, &origin);
    if stream.write_all(request.as_bytes()).is_err() {
        return fail("handshake write failed".into());
    }
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return fail("handshake ended early".into()),
        }
        if head.len() > 16 * 1024 {
            return fail("handshake header too large".into());
        }
    }
    let head = String::from_utf8_lossy(&head[..head.len() - 4]).into_owned();
    let handshake = match check_handshake(&head, &key) {
        Ok(handshake) => handshake,
        Err(message) => return fail(message),
    };
    state.store(OPEN, Ordering::SeqCst);
    let _ = events.send(Event::Open { protocol: handshake.protocol });

    let _ = stream.set_read_timeout(Some(Duration::from_millis(10)));
    let mut decoder = Decoder::default();
    let mut buf = [0u8; 8192];
    let mut closing_sent = false;
    loop {
        loop {
            match commands.try_recv() {
                Ok(Command::Send(message)) => {
                    let frame = encode_frame(&message, mask());
                    if stream.write_all(&frame).is_err() {
                        return fail("write failed".into());
                    }
                }
                Ok(Command::Close { code, reason }) => {
                    let frame = encode_frame(&Message::Close { code, reason }, mask());
                    let _ = stream.write_all(&frame);
                    closing_sent = true;
                }
                Err(_) => break,
            }
        }
        match stream.read(&mut buf) {
            Ok(0) => {
                state.store(CLOSED, Ordering::SeqCst);
                let _ = events.send(Event::Close { code: 1006, reason: String::new(), clean: false });
                return;
            }
            Ok(n) => decoder.push(&buf[..n]),
            Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(error) => return fail(format!("read failed: {error}")),
        }
        loop {
            match decoder.next_message() {
                Ok(Some(Message::Ping(payload))) => {
                    let _ = stream.write_all(&encode_frame(&Message::Pong(payload), mask()));
                }
                Ok(Some(Message::Pong(_))) => {}
                Ok(Some(Message::Close { code, reason })) => {
                    if !closing_sent {
                        let _ = stream.write_all(&encode_frame(&Message::Close { code, reason: String::new() }, mask()));
                    }
                    state.store(CLOSED, Ordering::SeqCst);
                    let _ = events.send(Event::Close { code, reason, clean: true });
                    return;
                }
                Ok(Some(message)) => {
                    let _ = events.send(Event::Message(message));
                }
                Ok(None) => break,
                Err(message) => return fail(message),
            }
        }
    }
}

/// A client mask. Masks only hide payloads from naive proxies, so any value works.
fn mask() -> [u8; 4] {
    let mut bytes = [0u8; 4];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A server that echoes each message once, then closes when asked.
    fn echo_server() -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/echo", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let text = String::from_utf8_lossy(&head).to_string();
            let key = text.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")).unwrap().trim().to_string();
            let accept = super::super::websocket::accept_key(&key);
            write!(stream, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").unwrap();
            let mut decoder = Decoder::default();
            let mut buf = [0u8; 1024];
            loop {
                let n = match stream.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                decoder.push(&buf[..n]);
                while let Ok(Some(message)) = decoder.next_message() {
                    match message {
                        Message::Close { code, .. } => {
                            let _ = stream.write_all(&encode_frame(&Message::Close { code, reason: String::new() }, [0; 4]));
                            return;
                        }
                        other => {
                            // Server frames are not masked.
                            let frame = match other {
                                Message::Text(t) => { let mut v = vec![0x81, t.len() as u8]; v.extend(t.bytes()); v }
                                Message::Binary(b) => { let mut v = vec![0x82, b.len() as u8]; v.extend(b); v }
                                _ => continue,
                            };
                            stream.write_all(&frame).unwrap();
                        }
                    }
                }
            }
        });
        (url, handle)
    }

    fn wait_for(socket: &Socket, events: &mut Vec<Event>, done: impl Fn(&[Event]) -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while !done(events) {
            assert!(std::time::Instant::now() < end, "socket did not finish: {events:?}");
            events.extend(socket.poll());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn urls_are_split_and_wss_is_refused_for_now() {
        assert_eq!(parse_ws_url("ws://example.test:8080/a?b").unwrap(), ("example.test".into(), 8080, "/a?b".into()));
        assert_eq!(parse_ws_url("ws://h").unwrap(), ("h".into(), 80, "/".into()));
        assert!(parse_ws_url("wss://h/").is_err());
        assert!(parse_ws_url("http://h/").is_err());
    }

    #[test]
    fn echo_round_trip_and_clean_close() {
        let (url, server) = echo_server();
        let socket = Socket::connect(&url, vec!["chat".into()]);
        let mut events = Vec::new();
        wait_for(&socket, &mut events, |e| e.iter().any(|x| matches!(x, Event::Open { .. })));
        assert_eq!(socket.ready_state(), OPEN);
        assert!(socket.send(Message::Text("hi".into())));
        assert!(socket.send(Message::Binary(vec![1, 2, 3])));
        wait_for(&socket, &mut events, |e| e.len() >= 3);
        socket.close(1000, "bye".into());
        wait_for(&socket, &mut events, |e| e.iter().any(|x| matches!(x, Event::Close { .. })));
        assert_eq!(events[0], Event::Open { protocol: String::new() });
        assert_eq!(events[1], Event::Message(Message::Text("hi".into())));
        assert_eq!(events[2], Event::Message(Message::Binary(vec![1, 2, 3])));
        assert_eq!(events.last(), Some(&Event::Close { code: 1000, reason: String::new(), clean: true }));
        assert_eq!(socket.ready_state(), CLOSED);
        assert!(!socket.send(Message::Text("late".into())));
        server.join().unwrap();
    }

    #[test]
    fn refused_connection_reports_error_then_close() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let socket = Socket::connect(&format!("ws://127.0.0.1:{port}/"), vec![]);
        let mut events = Vec::new();
        wait_for(&socket, &mut events, |e| e.iter().any(|x| matches!(x, Event::Close { .. })));
        assert!(matches!(events[0], Event::Error(_)));
        assert_eq!(socket.ready_state(), CLOSED);
    }
}
