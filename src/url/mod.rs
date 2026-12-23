//! URLs as the WHATWG URL Standard defines them: the basic URL parser
//! (with the state overrides the `URL` setters use), host parsing
//! (domains, IPv4, IPv6, opaque hosts), percent-encoding and
//! serialization. Networking and the script `URL` object share it.
//!
//! Domains are lowercased and non-ASCII labels Punycode-encoded; full
//! UTS #46 mapping is not applied.

mod host;
mod percent;

pub use host::Host;
pub use percent::{
    COMPONENT, C0_CONTROL, EncodeSet, FORM_URLENCODED, FRAGMENT, PATH, QUERY, SPECIAL_QUERY, USERINFO, percent_decode,
    percent_encode,
};

use std::fmt;

/// A parsed URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    scheme: String,
    username: String,
    password: String,
    host: Option<Host>,
    port: Option<u16>,
    path: Path,
    query: Option<String>,
    fragment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Path {
    Opaque(String),
    Segments(Vec<String>),
}

/// Parse failure: the input is not a valid URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError;

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid URL")
    }
}

impl std::error::Error for ParseError {}

/// The default port of a special scheme.
pub fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

fn is_special(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "ws" | "wss" | "ftp" | "file")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    SchemeStart,
    Scheme,
    NoScheme,
    SpecialRelativeOrAuthority,
    PathOrAuthority,
    Relative,
    RelativeSlash,
    SpecialAuthoritySlashes,
    SpecialAuthorityIgnoreSlashes,
    Authority,
    Host,
    Hostname,
    Port,
    File,
    FileSlash,
    FileHost,
    PathStart,
    Path,
    OpaquePath,
    Query,
    Fragment,
}

fn is_windows_drive_letter(chars: &[char], normalized_only: bool) -> bool {
    chars.len() == 2 && chars[0].is_ascii_alphabetic() && (chars[1] == ':' || !normalized_only && chars[1] == '|')
}

fn starts_with_windows_drive_letter(rest: &[char]) -> bool {
    rest.len() >= 2
        && is_windows_drive_letter(&rest[..2], false)
        && (rest.len() == 2 || matches!(rest[2], '/' | '\\' | '?' | '#'))
}

fn is_single_dot(segment: &str) -> bool {
    segment == "." || segment.eq_ignore_ascii_case("%2e")
}

fn is_double_dot(segment: &str) -> bool {
    matches!(segment.to_ascii_lowercase().as_str(), ".." | ".%2e" | "%2e." | "%2e%2e")
}

impl Url {
    /// Parses `input` against an optional base URL.
    pub fn parse_with_base(input: &str, base: Option<&Url>) -> Result<Url, ParseError> {
        let trimmed = input.trim_matches(|c: char| c <= ' ');
        let cleaned: String = trimmed.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
        let mut url = Url::empty();
        url.run(&cleaned, base, None)?;
        Ok(url)
    }

    pub fn parse(input: &str) -> Result<Url, ParseError> {
        Self::parse_with_base(input, None)
    }

    fn empty() -> Url {
        Url {
            scheme: String::new(),
            username: String::new(),
            password: String::new(),
            host: None,
            port: None,
            path: Path::Segments(Vec::new()),
            query: None,
            fragment: None,
        }
    }

    fn special(&self) -> bool {
        is_special(&self.scheme)
    }

    fn segments_mut(&mut self) -> &mut Vec<String> {
        if let Path::Opaque(_) = self.path {
            self.path = Path::Segments(Vec::new());
        }
        match &mut self.path {
            Path::Segments(segments) => segments,
            Path::Opaque(_) => unreachable!("replaced just above"),
        }
    }

    fn shorten_path(&mut self) {
        let file = self.scheme == "file";
        let segments = self.segments_mut();
        if file && segments.len() == 1 && is_windows_drive_letter(&segments[0].chars().collect::<Vec<_>>(), true) {
            return;
        }
        segments.pop();
    }

    fn includes_credentials(&self) -> bool {
        !self.username.is_empty() || !self.password.is_empty()
    }

    fn cannot_have_credentials_or_port(&self) -> bool {
        matches!(&self.host, None | Some(Host::Empty)) || self.scheme == "file"
    }

    /// The basic URL parser. With `state_override`, parses one component
    /// into an existing URL, as the `URL` setters do.
    fn run(&mut self, input: &str, base: Option<&Url>, state_override: Option<State>) -> Result<(), ParseError> {
        let chars: Vec<char> = input.chars().collect();
        let mut state = state_override.unwrap_or(State::SchemeStart);
        let mut buffer = String::new();
        let (mut at_sign_seen, mut inside_brackets, mut password_token_seen) = (false, false, false);
        let mut pointer: usize = 0;
        loop {
            let c = chars.get(pointer).copied();
            let rest = if pointer < chars.len() { &chars[pointer + 1..] } else { &[][..] };
            match state {
                State::SchemeStart => match c {
                    Some(c) if c.is_ascii_alphabetic() => {
                        buffer.push(c.to_ascii_lowercase());
                        state = State::Scheme;
                    }
                    _ if state_override.is_none() => {
                        state = State::NoScheme;
                        continue;
                    }
                    _ => return Err(ParseError),
                },
                State::Scheme => match c {
                    Some(c) if c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.') => buffer.push(c.to_ascii_lowercase()),
                    Some(':') => {
                        if state_override.is_some() {
                            if is_special(&self.scheme) != is_special(&buffer)
                                || (self.includes_credentials() || self.port.is_some()) && buffer == "file"
                                || self.scheme == "file" && matches!(self.host, Some(Host::Empty))
                            {
                                return Ok(());
                            }
                        }
                        self.scheme = std::mem::take(&mut buffer);
                        if state_override.is_some() {
                            if self.port.is_some() && self.port == default_port(&self.scheme) {
                                self.port = None;
                            }
                            return Ok(());
                        }
                        if self.scheme == "file" {
                            state = State::File;
                        } else if self.special() && base.is_some_and(|b| b.scheme == self.scheme) {
                            state = State::SpecialRelativeOrAuthority;
                        } else if self.special() {
                            state = State::SpecialAuthoritySlashes;
                        } else if rest.first() == Some(&'/') {
                            state = State::PathOrAuthority;
                            pointer += 1;
                        } else {
                            self.path = Path::Opaque(String::new());
                            state = State::OpaquePath;
                        }
                    }
                    _ if state_override.is_none() => {
                        buffer.clear();
                        state = State::NoScheme;
                        pointer = 0;
                        continue;
                    }
                    _ => return Err(ParseError),
                },
                State::NoScheme => {
                    let Some(base) = base else { return Err(ParseError) };
                    if let Path::Opaque(opaque) = &base.path {
                        if c != Some('#') {
                            return Err(ParseError);
                        }
                        self.scheme = base.scheme.clone();
                        self.path = Path::Opaque(opaque.clone());
                        self.query = base.query.clone();
                        self.fragment = Some(String::new());
                        state = State::Fragment;
                    } else if base.scheme != "file" {
                        state = State::Relative;
                        continue;
                    } else {
                        state = State::File;
                        continue;
                    }
                }
                State::SpecialRelativeOrAuthority => {
                    if c == Some('/') && rest.first() == Some(&'/') {
                        state = State::SpecialAuthorityIgnoreSlashes;
                        pointer += 1;
                    } else {
                        state = State::Relative;
                        continue;
                    }
                }
                State::PathOrAuthority => {
                    if c == Some('/') {
                        state = State::Authority;
                    } else {
                        state = State::Path;
                        continue;
                    }
                }
                State::Relative => {
                    let base = base.ok_or(ParseError)?;
                    self.scheme = base.scheme.clone();
                    if c == Some('/') || self.special() && c == Some('\\') {
                        state = State::RelativeSlash;
                    } else {
                        self.username = base.username.clone();
                        self.password = base.password.clone();
                        self.host = base.host.clone();
                        self.port = base.port;
                        self.path = base.path.clone();
                        self.query = base.query.clone();
                        match c {
                            Some('?') => {
                                self.query = Some(String::new());
                                state = State::Query;
                            }
                            Some('#') => {
                                self.fragment = Some(String::new());
                                state = State::Fragment;
                            }
                            None => {}
                            Some(_) => {
                                self.query = None;
                                self.shorten_path();
                                state = State::Path;
                                continue;
                            }
                        }
                    }
                }
                State::RelativeSlash => {
                    if self.special() && matches!(c, Some('/' | '\\')) {
                        state = State::SpecialAuthorityIgnoreSlashes;
                    } else if c == Some('/') {
                        state = State::Authority;
                    } else {
                        let base = base.ok_or(ParseError)?;
                        self.username = base.username.clone();
                        self.password = base.password.clone();
                        self.host = base.host.clone();
                        self.port = base.port;
                        state = State::Path;
                        continue;
                    }
                }
                State::SpecialAuthoritySlashes => {
                    if c == Some('/') && rest.first() == Some(&'/') {
                        state = State::SpecialAuthorityIgnoreSlashes;
                        pointer += 1;
                    } else {
                        state = State::SpecialAuthorityIgnoreSlashes;
                        continue;
                    }
                }
                State::SpecialAuthorityIgnoreSlashes => {
                    if !matches!(c, Some('/' | '\\')) {
                        state = State::Authority;
                        continue;
                    }
                }
                State::Authority => {
                    if c == Some('@') {
                        if at_sign_seen {
                            buffer.insert_str(0, "%40");
                        }
                        at_sign_seen = true;
                        for code_point in buffer.chars() {
                            if code_point == ':' && !password_token_seen {
                                password_token_seen = true;
                                continue;
                            }
                            let encoded = percent_encode(&code_point.to_string(), USERINFO);
                            if password_token_seen {
                                self.password.push_str(&encoded);
                            } else {
                                self.username.push_str(&encoded);
                            }
                        }
                        buffer.clear();
                    } else if c.is_none() || matches!(c, Some('/' | '?' | '#')) || self.special() && c == Some('\\') {
                        if at_sign_seen && buffer.is_empty() {
                            return Err(ParseError);
                        }
                        pointer -= buffer.chars().count() + 1;
                        buffer.clear();
                        state = State::Host;
                    } else if let Some(c) = c {
                        buffer.push(c);
                    }
                }
                State::Host | State::Hostname => {
                    if state_override.is_some() && self.scheme == "file" {
                        state = State::FileHost;
                        continue;
                    } else if c == Some(':') && !inside_brackets {
                        if buffer.is_empty() {
                            return Err(ParseError);
                        }
                        if state_override == Some(State::Hostname) {
                            return Err(ParseError);
                        }
                        self.host = Some(Host::parse(&buffer, !self.special())?);
                        buffer.clear();
                        state = State::Port;
                    } else if c.is_none() || matches!(c, Some('/' | '?' | '#')) || self.special() && c == Some('\\') {
                        if self.special() && buffer.is_empty() {
                            return Err(ParseError);
                        }
                        if state_override.is_some() && buffer.is_empty() && (self.includes_credentials() || self.port.is_some()) {
                            return Err(ParseError);
                        }
                        self.host = Some(Host::parse(&buffer, !self.special())?);
                        buffer.clear();
                        state = State::PathStart;
                        if state_override.is_some() {
                            return Ok(());
                        }
                        continue;
                    } else if let Some(c) = c {
                        if c == '[' {
                            inside_brackets = true;
                        }
                        if c == ']' {
                            inside_brackets = false;
                        }
                        buffer.push(c);
                    }
                }
                State::Port => match c {
                    Some(d) if d.is_ascii_digit() => buffer.push(d),
                    _ if c.is_none() || matches!(c, Some('/' | '?' | '#')) || self.special() && c == Some('\\') || state_override.is_some() => {
                        if !buffer.is_empty() {
                            let port: u32 = buffer.parse().map_err(|_| ParseError)?;
                            let port = u16::try_from(port).map_err(|_| ParseError)?;
                            self.port = if default_port(&self.scheme) == Some(port) { None } else { Some(port) };
                            buffer.clear();
                            if state_override.is_some() {
                                return Ok(());
                            }
                        }
                        if state_override.is_some() {
                            return Err(ParseError);
                        }
                        state = State::PathStart;
                        continue;
                    }
                    _ => return Err(ParseError),
                },
                State::File => {
                    self.scheme = "file".to_string();
                    self.host = Some(Host::Empty);
                    if matches!(c, Some('/' | '\\')) {
                        state = State::FileSlash;
                    } else if let Some(base) = base.filter(|b| b.scheme == "file") {
                        self.host = base.host.clone();
                        self.path = base.path.clone();
                        self.query = base.query.clone();
                        match c {
                            Some('?') => {
                                self.query = Some(String::new());
                                state = State::Query;
                            }
                            Some('#') => {
                                self.fragment = Some(String::new());
                                state = State::Fragment;
                            }
                            None => {}
                            Some(_) => {
                                self.query = None;
                                if !starts_with_windows_drive_letter(&chars[pointer..]) {
                                    self.shorten_path();
                                } else {
                                    self.path = Path::Segments(Vec::new());
                                }
                                state = State::Path;
                                continue;
                            }
                        }
                    } else {
                        state = State::Path;
                        continue;
                    }
                }
                State::FileSlash => {
                    if matches!(c, Some('/' | '\\')) {
                        state = State::FileHost;
                    } else {
                        if let Some(base) = base.filter(|b| b.scheme == "file") {
                            self.host = base.host.clone();
                            if !starts_with_windows_drive_letter(&chars[pointer..])
                                && let Path::Segments(segments) = &base.path
                                && let Some(first) = segments.first()
                                && is_windows_drive_letter(&first.chars().collect::<Vec<_>>(), true)
                            {
                                self.segments_mut().push(first.clone());
                            }
                        }
                        state = State::Path;
                        continue;
                    }
                }
                State::FileHost => {
                    if c.is_none() || matches!(c, Some('/' | '\\' | '?' | '#')) {
                        let buffer_chars: Vec<char> = buffer.chars().collect();
                        if state_override.is_none() && is_windows_drive_letter(&buffer_chars, false) {
                            state = State::Path;
                        } else if buffer.is_empty() {
                            self.host = Some(Host::Empty);
                            if state_override.is_some() {
                                return Ok(());
                            }
                            state = State::PathStart;
                        } else {
                            let mut host = Host::parse(&buffer, false)?;
                            if host == Host::Domain("localhost".to_string()) {
                                host = Host::Empty;
                            }
                            self.host = Some(host);
                            if state_override.is_some() {
                                return Ok(());
                            }
                            buffer.clear();
                            state = State::PathStart;
                        }
                        continue;
                    } else if let Some(c) = c {
                        buffer.push(c);
                    }
                }
                State::PathStart => {
                    if self.special() {
                        state = State::Path;
                        if !matches!(c, Some('/' | '\\')) {
                            continue;
                        }
                    } else if state_override.is_none() && c == Some('?') {
                        self.query = Some(String::new());
                        state = State::Query;
                    } else if state_override.is_none() && c == Some('#') {
                        self.fragment = Some(String::new());
                        state = State::Fragment;
                    } else if c.is_some() {
                        state = State::Path;
                        if c != Some('/') {
                            continue;
                        }
                    } else if state_override.is_some() && self.host.is_none() {
                        self.segments_mut().push(String::new());
                    }
                }
                State::Path => {
                    let end = c.is_none() || c == Some('/') || self.special() && c == Some('\\') || state_override.is_none() && matches!(c, Some('?' | '#'));
                    if end {
                        let slash = c == Some('/') || self.special() && c == Some('\\');
                        if is_double_dot(&buffer) {
                            self.shorten_path();
                            if !slash {
                                self.segments_mut().push(String::new());
                            }
                        } else if is_single_dot(&buffer) && !slash {
                            self.segments_mut().push(String::new());
                        } else if !is_single_dot(&buffer) {
                            if self.scheme == "file" && matches!(&self.path, Path::Segments(s) if s.is_empty()) {
                                let buffer_chars: Vec<char> = buffer.chars().collect();
                                if is_windows_drive_letter(&buffer_chars, false) {
                                    buffer = format!("{}:", buffer_chars[0]);
                                }
                            }
                            self.segments_mut().push(std::mem::take(&mut buffer));
                        }
                        buffer.clear();
                        match c {
                            Some('?') => {
                                self.query = Some(String::new());
                                state = State::Query;
                            }
                            Some('#') => {
                                self.fragment = Some(String::new());
                                state = State::Fragment;
                            }
                            _ => {}
                        }
                    } else if let Some(c) = c {
                        buffer.push_str(&percent_encode(&c.to_string(), PATH));
                    }
                }
                State::OpaquePath => match c {
                    Some('?') => {
                        self.query = Some(String::new());
                        state = State::Query;
                    }
                    Some('#') => {
                        self.fragment = Some(String::new());
                        state = State::Fragment;
                    }
                    Some(' ') if matches!(rest.first(), Some('?' | '#')) => {
                        if let Path::Opaque(path) = &mut self.path {
                            path.push_str("%20");
                        }
                    }
                    Some(c) => {
                        // The whole run at once: a `data:` body can be megabytes. A space ends
                        // it, as one before `?` or `#` is escaped.
                        let run = 1 + rest.iter().take_while(|c| !matches!(c, '?' | '#' | ' ')).count();
                        let run = if c == ' ' { 1 } else { run };
                        if let Path::Opaque(path) = &mut self.path {
                            path.push_str(&percent_encode(&chars[pointer..pointer + run].iter().collect::<String>(), C0_CONTROL));
                        }
                        pointer += run - 1;
                    }
                    None => {}
                },
                State::Query => {
                    if c.is_none() || state_override.is_none() && c == Some('#') {
                        let set = if self.special() { SPECIAL_QUERY } else { QUERY };
                        let encoded = percent_encode(&buffer, set);
                        self.query.get_or_insert_with(String::new).push_str(&encoded);
                        buffer.clear();
                        if c == Some('#') {
                            self.fragment = Some(String::new());
                            state = State::Fragment;
                        }
                    } else if let Some(c) = c {
                        buffer.push(c);
                    }
                }
                State::Fragment => {
                    if c.is_some() {
                        let encoded = percent_encode(&chars[pointer..].iter().collect::<String>(), FRAGMENT);
                        self.fragment.get_or_insert_with(String::new).push_str(&encoded);
                        pointer = chars.len();
                    }
                }
            }
            if pointer >= chars.len() {
                break;
            }
            pointer += 1;
        }
        Ok(())
    }

    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// `protocol`: the scheme and a colon.
    pub fn protocol(&self) -> String {
        format!("{}:", self.scheme)
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn password(&self) -> &str {
        &self.password
    }

    /// The host, serialized; empty when there is none.
    pub fn hostname(&self) -> String {
        self.host.as_ref().map(Host::to_string).unwrap_or_default()
    }

    pub fn host_ref(&self) -> Option<&Host> {
        self.host.as_ref()
    }

    /// `host`: hostname and a non-default port.
    pub fn host(&self) -> String {
        match (self.host.as_ref(), self.port) {
            (None, _) => String::new(),
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_string(),
        }
    }

    /// The explicit port, `None` when it is the scheme's default.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// The port to connect to: explicit or the scheme's default.
    pub fn port_or_default(&self) -> Option<u16> {
        self.port.or_else(|| default_port(&self.scheme))
    }

    pub fn pathname(&self) -> String {
        match &self.path {
            Path::Opaque(path) => path.clone(),
            Path::Segments(segments) => segments.iter().map(|s| format!("/{s}")).collect(),
        }
    }

    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// `search`: `?query`, empty when there is no or an empty query.
    pub fn search(&self) -> String {
        match self.query.as_deref() {
            None | Some("") => String::new(),
            Some(query) => format!("?{query}"),
        }
    }

    pub fn fragment(&self) -> Option<&str> {
        self.fragment.as_deref()
    }

    /// `hash`: `#fragment`, empty when there is no or an empty fragment.
    pub fn hash(&self) -> String {
        match self.fragment.as_deref() {
            None | Some("") => String::new(),
            Some(fragment) => format!("#{fragment}"),
        }
    }

    /// The origin, serialized: `scheme://host[:port]`, or `null` for opaque origins.
    pub fn origin(&self) -> String {
        match self.scheme.as_str() {
            "http" | "https" | "ws" | "wss" | "ftp" => format!("{}://{}", self.scheme, self.host()),
            "blob" => match &self.path {
                Path::Opaque(inner) => Url::parse(inner)
                    .ok()
                    .filter(|inner| matches!(inner.scheme.as_str(), "http" | "https"))
                    .map(|inner| inner.origin())
                    .unwrap_or_else(|| "null".to_string()),
                Path::Segments(_) => "null".to_string(),
            },
            _ => "null".to_string(),
        }
    }

    /// The path and query, as an HTTP request line wants it.
    pub fn request_target(&self) -> String {
        let mut target = self.pathname();
        if target.is_empty() {
            target.push('/');
        }
        if let Some(query) = &self.query {
            target.push('?');
            target.push_str(query);
        }
        target
    }

    /// The serialization without the fragment.
    pub fn without_fragment(&self) -> String {
        let mut url = self.clone();
        url.fragment = None;
        url.to_string()
    }

    // --- setters: each parses its input with a state override ---

    pub fn set_href(&mut self, value: &str) -> Result<(), ParseError> {
        *self = Url::parse(value)?;
        Ok(())
    }

    pub fn set_protocol(&mut self, value: &str) {
        let mut copy = self.clone();
        if copy.run(&format!("{value}:"), None, Some(State::SchemeStart)).is_ok() {
            *self = copy;
        }
    }

    pub fn set_username(&mut self, value: &str) {
        if !self.cannot_have_credentials_or_port() {
            self.username = percent_encode(value, USERINFO);
        }
    }

    pub fn set_password(&mut self, value: &str) {
        if !self.cannot_have_credentials_or_port() {
            self.password = percent_encode(value, USERINFO);
        }
    }

    pub fn set_host(&mut self, value: &str) {
        if matches!(self.path, Path::Opaque(_)) {
            return;
        }
        let mut copy = self.clone();
        if copy.run(&clean(value), None, Some(State::Host)).is_ok() {
            *self = copy;
        }
    }

    pub fn set_hostname(&mut self, value: &str) {
        if matches!(self.path, Path::Opaque(_)) {
            return;
        }
        let mut copy = self.clone();
        if copy.run(&clean(value), None, Some(State::Hostname)).is_ok() {
            *self = copy;
        }
    }

    pub fn set_port(&mut self, value: &str) {
        if self.cannot_have_credentials_or_port() {
            return;
        }
        if value.is_empty() {
            self.port = None;
            return;
        }
        let mut copy = self.clone();
        if copy.run(&clean(value), None, Some(State::Port)).is_ok() {
            *self = copy;
        }
    }

    pub fn set_pathname(&mut self, value: &str) {
        if matches!(self.path, Path::Opaque(_)) {
            return;
        }
        let mut copy = self.clone();
        copy.path = Path::Segments(Vec::new());
        if copy.run(&clean(value), None, Some(State::PathStart)).is_ok() {
            *self = copy;
        }
    }

    pub fn set_search(&mut self, value: &str) {
        let value = clean(value);
        let value = value.strip_prefix('?').unwrap_or(&value);
        if value.is_empty() {
            self.query = None;
            return;
        }
        let mut copy = self.clone();
        copy.query = Some(String::new());
        if copy.run(value, None, Some(State::Query)).is_ok() {
            *self = copy;
        }
    }

    /// Replaces the query with an already-serialized `application/x-www-form-urlencoded` string.
    pub fn set_query_raw(&mut self, query: Option<String>) {
        self.query = query;
    }

    pub fn set_hash(&mut self, value: &str) {
        let value = clean(value);
        let value = value.strip_prefix('#').unwrap_or(&value);
        if value.is_empty() {
            self.fragment = None;
            return;
        }
        let mut copy = self.clone();
        copy.fragment = Some(String::new());
        if copy.run(value, None, Some(State::Fragment)).is_ok() {
            *self = copy;
        }
    }
}

fn clean(value: &str) -> String {
    value.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect()
}

impl fmt::Display for Url {
    /// The URL serializer.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:", self.scheme)?;
        if let Some(host) = &self.host {
            f.write_str("//")?;
            if self.includes_credentials() {
                f.write_str(&self.username)?;
                if !self.password.is_empty() {
                    write!(f, ":{}", self.password)?;
                }
                f.write_str("@")?;
            }
            write!(f, "{host}")?;
            if let Some(port) = self.port {
                write!(f, ":{port}")?;
            }
        } else if let Path::Segments(segments) = &self.path
            && segments.len() > 1
            && segments[0].is_empty()
        {
            f.write_str("/.")?;
        }
        f.write_str(&self.pathname())?;
        if let Some(query) = &self.query {
            write!(f, "?{query}")?;
        }
        if let Some(fragment) = &self.fragment {
            write!(f, "#{fragment}")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for Url {
    type Err = ParseError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        Url::parse(input)
    }
}

#[cfg(test)]
mod tests;
