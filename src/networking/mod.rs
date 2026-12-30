mod cookies;
mod error;
pub(crate) mod http;
pub mod log;
mod pool;
mod tcp;
mod uri;
mod user_agent;
pub mod websocket;
pub mod websocket_client;

pub use user_agent::{client_hints, languages, navigator_platform, product, set_product, user_agent};

/// The text of a downloaded document, script or sheet, without its byte-order mark.
pub fn body_text(body: &[u8]) -> std::borrow::Cow<'_, str> {
    let wide = |pair: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = body[2..].chunks_exact(2).map(|b| pair([b[0], b[1]])).collect();
        String::from_utf16_lossy(&units).into()
    };
    match body {
        [0xEF, 0xBB, 0xBF, text @ ..] => String::from_utf8_lossy(text),
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        _ => String::from_utf8_lossy(body),
    }
}

/// The document a response shows: its own text when it is a page, else a page with the picture or the plain text.
pub fn document_text(response: &http::Response, url: &str) -> String {
    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
    let declared = response.headers.get("content-type").map(|value| value.split(';').next().unwrap_or("").trim().to_ascii_lowercase()).unwrap_or_default();
    let picture = match response.body.as_slice() {
        [0x89, b'P', b'N', b'G', ..] | [b'G', b'I', b'F', b'8', ..] | [0xFF, 0xD8, 0xFF, ..] => true,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => true,
        _ => declared.starts_with("image/"),
    };
    if picture {
        let name = url.split(['?', '#']).next().and_then(|path| path.rsplit('/').next()).unwrap_or(url);
        return format!(
            "<!DOCTYPE html><html style=\"height:100%\"><head><title>{}</title></head><body style=\"margin:0;height:100%;display:flex;background:#0e0e0e\"><img style=\"margin:auto;max-width:100%;max-height:100%\" src=\"{}\"></body></html>",
            escape(name),
            escape(url)
        );
    }
    let text = body_text(&response.body);
    let plain = matches!(declared.as_str(), "text/plain" | "text/css" | "text/javascript" | "application/javascript" | "application/json" | "text/markdown");
    if plain {
        return format!("<!DOCTYPE html><html><head></head><body><pre style=\"white-space:pre-wrap;overflow-wrap:break-word\">{}</pre></body></html>", escape(&text));
    }
    text.into_owned()
}

/// The answer to a request for a `data:` address, which holds its own body.
fn data_response(url: &str) -> Option<http::Response> {
    let body = crate::data_url(url)?;
    let mime = url.strip_prefix("data:")?.split([';', ',']).next().filter(|mime| !mime.is_empty()).unwrap_or("text/plain");
    let mut headers = http::Headers::new();
    headers.insert("content-type".to_string(), mime.to_string());
    Some(http::Response { version: http::Version::Http11, status: http::Status { code: 200, text: "OK".into() }, headers, body })
}

pub use error::NetworkError;
pub use uri::Uri;
use cookies::CookieJar;
use pool::ConnectionPool;
use tokio::sync::Mutex;
use std::collections::HashMap;
use std::sync::Arc;

pub struct NetworkManager {
    cache: Arc<Mutex<ResponseCache>>,
    /// Held only for a lookup or an update, never across an await, so page
    /// scripts can read and write it synchronously.
    cookies: Arc<std::sync::Mutex<CookieJar>>,
    pool: Arc<ConnectionPool>,
    /// What the page using this one asked for.
    log: Arc<log::RequestLog>,
}

impl NetworkManager {
    pub fn new() -> Self {
        Self {
            cache: Arc::new(Mutex::new(ResponseCache::new())),
            cookies: Arc::new(std::sync::Mutex::new(CookieJar::new())),
            pool: Arc::new(ConnectionPool::new()),
            log: Default::default(),
        }
    }

    /// The same cache, cookies and connections for another page, with a request log of its own.
    pub fn for_page(&self) -> Self {
        Self { cache: Arc::clone(&self.cache), cookies: Arc::clone(&self.cookies), pool: Arc::clone(&self.pool), log: Default::default() }
    }

    pub fn log(&self) -> &log::RequestLog {
        &self.log
    }

    /// The cookies a request to `url` sends, for the developer tools.
    pub fn cookie_facts(&self, url: &str) -> Vec<crate::inspect::CookieFacts> {
        self.jar().facts(url)
    }

    pub fn remove_cookie(&self, name: &str, domain: &str, path: &str) {
        self.jar().remove(name, domain, path);
    }

    fn jar(&self) -> std::sync::MutexGuard<'_, CookieJar> {
        // A panic mid-update leaves the jar usable: every update is one push or remove.
        self.cookies.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `document.cookie` for a page at `url`.
    pub fn document_cookie(&self, url: &str) -> String {
        self.jar().script_cookies(url)
    }

    /// `document.cookie = text` from a page at `url`.
    pub fn set_document_cookie(&self, url: &str, text: &str) {
        self.jar().set_from_script(url, text);
    }

    /// Drops the stored copy of `url`, so the next fetch goes to the server.
    pub async fn forget(&self, url: &str) {
        self.cache.lock().await.entries.remove(url);
    }

    pub async fn fetch(&self, url: &str) -> Result<http::Response, NetworkError> {
        Ok(self.fetch_with(url, Vec::new()).await?.response)
    }

    /// Fetches `url`, with the address it came from in the end.
    pub async fn fetch_at(&self, url: &str) -> Result<Fetched, NetworkError> {
        self.fetch_with(url, Vec::new()).await
    }

    /// Fetches the document at `url`, with the address it came from in the end: the page's own.
    /// A form's `post` is sent once, and its answer is never kept.
    pub async fn fetch_document(&self, url: &str, post: Option<&crate::FormPost>) -> Result<Fetched, NetworkError> {
        let accept = "text/html,application/xhtml+xml,application/xml;q=0.9,image/*;q=0.8,*/*;q=0.7";
        let mut headers = vec![("Accept".to_string(), accept.to_string()), ("Upgrade-Insecure-Requests".into(), "1".into())];
        let mut fetched = match post {
            Some(post) => {
                headers.extend([("Content-Type".into(), post.content_type.clone()), ("Origin".into(), post.origin.clone())]);
                headers.extend(post.referrer.clone().map(|referrer| ("Referer".into(), referrer)));
                // What was kept of the address is out of date once something is posted to it.
                self.cache.lock().await.remove(url);
                self.send_request(&OutgoingRequest { method: "POST".into(), headers, body: post.body.clone(), ..OutgoingRequest::get(url) }).await?
            }
            None => self.fetch_with(url, headers).await?,
        };
        // A redirect that names no fragment keeps the one asked for.
        if let Some((_, fragment)) = url.split_once('#')
            && !fetched.url.contains('#')
        {
            fetched.url = format!("{}#{fragment}", fetched.url);
        }
        Ok(fetched)
    }

    /// Fetches a font for a page of `origin`. Another site's font needs that site's leave, and is
    /// asked for without cookies.
    pub async fn fetch_font(&self, url: &str, origin: &str) -> Result<Vec<u8>, NetworkError> {
        let used = |response: http::Response| match response.status.code {
            200..=299 => Ok(response.body),
            code => Err(NetworkError::ParseError(format!("status {code}"))),
        };
        if url.starts_with("data:") || Uri::parse(url).is_ok_and(|url| url.origin() == origin) {
            return used(self.fetch(url).await?);
        }
        let allowed = |response: &http::Response| response.headers.get("access-control-allow-origin").is_some_and(|allowed| matches!(allowed.trim(), "*") || allowed.trim() == origin);
        let kept = self.cache.lock().await.get(url);
        if let Some(hit) = kept.filter(|hit| allowed(hit)) {
            return used(hit);
        }
        let mut request = OutgoingRequest { credentials: false, ..OutgoingRequest::get(url) };
        request.headers = vec![("Origin".to_string(), origin.to_string())];
        let (response, _, redirected) = self.fetch_hops(&request).await?;
        if !allowed(&response) {
            return Err(NetworkError::ParseError("its site does not allow other sites to use it".to_string()));
        }
        if !redirected {
            self.cache.lock().await.insert(url, &response);
        }
        used(response)
    }

    async fn fetch_with(&self, url: &str, headers: Vec<(String, String)>) -> Result<Fetched, NetworkError> {
        let direct = |response| Fetched { response, url: url.to_string(), redirected: false };
        if let Some(response) = data_response(url) {
            return Ok(direct(response));
        }
        if let Some(hit) = self.cache.lock().await.get(url) {
            let id = self.log.begin(url, "GET", &headers);
            self.log.end(id, Ok(&hit), true);
            return Ok(direct(hit));
        }
        let mut request = OutgoingRequest::get(url);
        request.headers.extend(headers);

        // Retry logic: retry up to 3 times on failure
        const MAX_RETRIES: usize = 3;
        let mut last_error = None;
        
        for attempt in 0..MAX_RETRIES {
            match self.fetch_hops(&request).await {
                Ok((response, at, redirected)) => {
                    if !redirected {
                        self.cache.lock().await.insert(url, &response);
                    }
                    return Ok(if redirected { Fetched { response, url: at, redirected } } else { direct(response) });
                }
                Err(e) => {
                    last_error = Some(e);
                    if attempt < MAX_RETRIES - 1 {
                        // Exponential backoff: wait 100ms, 200ms, 400ms
                        let delay_ms = 100 * (1 << attempt);
                        ::log::warn!(target: "network", "Request failed (attempt {}/{}), retrying in {}ms: {}", 
                            attempt + 1, MAX_RETRIES, delay_ms, last_error.as_ref().unwrap());
                        tokio::time::sleep(tokio::time::Duration::from_millis(delay_ms)).await;
                    }
                }
            }
        }
        
        // All retries failed
        Err(last_error.unwrap())
    }

    /// Sends `spec`, following redirects when it asks to. Each hop sends the
    /// cookies for its own URL (when credentials are on) and keeps the cookies
    /// its response sets. Returns the response, the URL it came from and
    /// whether any redirect was followed.
    async fn fetch_hops(&self, spec: &OutgoingRequest) -> Result<(http::Response, String, bool), NetworkError> {
        let id = self.log.begin(&spec.url, &spec.method, &spec.headers);
        let result = self.fetch_hops_now(spec).await;
        self.log.end(id, result.as_ref().map(|(response, ..)| response), false);
        result
    }

    async fn fetch_hops_now(&self, spec: &OutgoingRequest) -> Result<(http::Response, String, bool), NetworkError> {
        const MAX_REDIRECTS: usize = 10;
        let mut method = spec.method.clone();
        let mut body = spec.body.clone();
        let mut current = spec.url.clone();
        let mut headers = spec.headers.clone();

        for hop in 0..MAX_REDIRECTS {
            let uri = Uri::parse(&current)?;
            let cookie_header = if spec.credentials { self.jar().get_cookie_header(&current) } else { None };
            let (mut connection, reused) = self.pool.get(&uri).await?;

            let mut builder = http::Request::new()
                .method(http::Method::from_name(&method))
                .uri(uri.request_target())
                .header("Host", &host_header(&uri))
                .header("Connection", "keep-alive")
                .header("User-Agent", user_agent::user_agent())
                .header("Accept", "*/*")
                .header("Accept-Encoding", "gzip, deflate, br")
                .header("Accept-Language", user_agent::accept_language());
            for (name, value) in &headers {
                builder = builder.header(name.as_str(), value.as_str());
            }
            if let Some(cookies) = cookie_header.as_deref() {
                if !cookies.is_empty() {
                    builder = builder.header("Cookie", cookies);
                }
            }
            if !body.is_empty() || matches!(method.as_str(), "POST" | "PUT" | "PATCH") {
                builder = builder.header("Content-Length", body.len().to_string());
            }

            let request = builder.body(body.clone()).build()?;

            let response = match send(&mut connection, &request).await {
                Ok(response) => response,
                // An idle pooled connection the server already closed:
                // try once more on a new one.
                Err(error) if reused && !matches!(error, NetworkError::Timeout(_)) => {
                    ::log::debug!(target: "network", "Pooled connection failed ({error}), reconnecting");
                    connection = self.pool.connect(&uri).await?;
                    send(&mut connection, &request).await?
                }
                Err(error) => return Err(error),
            };
            if connection.is_keep_alive() {
                self.pool.put(&uri, connection).await;
            }
            if spec.credentials {
                self.jar().extract_cookies(&current, &response.headers);
            }

            let code = response.status.code;
            if is_redirect_status(code) {
                if let Some(location) = response.headers.get("location").cloned() {
                    if !spec.follow_redirects {
                        return Ok((response, current, false));
                    }
                    let next = uri.resolve_reference(&location)?;
                    // 303 always becomes GET; 301 and 302 turn a POST into GET.
                    let becomes_get = code == 303 || (matches!(code, 301 | 302) && method == "POST");
                    if becomes_get {
                        if method != "HEAD" {
                            method = "GET".to_string();
                        }
                        body.clear();
                        headers.retain(|(name, _)| !name.to_ascii_lowercase().starts_with("content-"));
                    }
                    // Another site never sees the login of this one, and is told when the request
                    // came to it by way of a third.
                    let origin = |url: &str| crate::url::Url::parse(url).map(|url| url.origin()).unwrap_or_default();
                    let (from, to) = (origin(&current), origin(&next));
                    if from == to {
                        headers.retain(|(name, value)| !becomes_get || !name.eq_ignore_ascii_case("origin") || *value != from);
                    } else {
                        headers.retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
                        for (_, value) in headers.iter_mut().filter(|(name, value)| name.eq_ignore_ascii_case("origin") && *value != from) {
                            *value = "null".to_string();
                        }
                    }
                    current = next;
                    continue;
                }
            }
            return Ok((response, current, hop > 0));
        }

        Err(NetworkError::TooManyRedirects)
    }

    /// Sends a request a page made: any method, headers and body. Responses
    /// are not cached.
    pub async fn send_request(&self, spec: &OutgoingRequest) -> Result<Fetched, NetworkError> {
        let (response, url, redirected) = self.fetch_hops(spec).await?;
        Ok(Fetched { response, url, redirected })
    }
}

/// A request a page makes: method, headers and body, with the page's choices
/// for redirects and credentials.
#[derive(Debug, Clone)]
pub struct OutgoingRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Follow redirects; otherwise the 3xx response itself is returned.
    pub follow_redirects: bool,
    /// Send and keep cookies.
    pub credentials: bool,
}

impl OutgoingRequest {
    /// A page-navigation style GET, as `fetch` of a plain URL sends.
    pub fn get(url: &str) -> Self {
        Self {
            method: "GET".to_string(),
            url: url.to_string(),
            headers: vec![("Accept".to_string(), "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_string())],
            body: Vec::new(),
            follow_redirects: true,
            credentials: true,
        }
    }
}

/// What a request got back.
pub struct Fetched {
    pub response: http::Response,
    /// The URL the response came from, after redirects.
    pub url: String,
    pub redirected: bool,
}

#[cfg(test)]
mod tests;

/// Sends `request` and reads the response, within the request timeout.
async fn send(connection: &mut tcp::TcpConnection, request: &http::Request) -> Result<http::Response, NetworkError> {
    const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
    tokio::time::timeout(REQUEST_TIMEOUT, connection.send_request(request))
        .await
        .map_err(|_| NetworkError::Timeout("Request timed out".to_string()))?
}

/// `Host` names the port too when it is not the scheme's default.
fn host_header(uri: &Uri) -> String {
    match uri.port() {
        Some(port) if !(uri.scheme() == "https" && port == 443 || uri.scheme() == "http" && port == 80) => {
            format!("{}:{}", uri.host(), port)
        }
        _ => uri.host().to_string(),
    }
}

fn is_redirect_status(code: u16) -> bool {
    matches!(code, 301 | 302 | 303 | 307 | 308)
}

/// Responses HTTP says may be reused, until they go stale. Only
/// `Cache-Control: max-age` makes a response fresh; there is no
/// revalidation yet, so anything else is fetched again.
struct ResponseCache {
    entries: HashMap<String, CachedResponse>,
    /// Insertion order, oldest first, for eviction.
    order: std::collections::VecDeque<String>,
    current_body_bytes: usize,
    max_body_bytes: usize,
    max_entry_body_bytes: usize,
}

struct CachedResponse {
    response: http::Response,
    expires: std::time::Instant,
}

impl ResponseCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: std::collections::VecDeque::new(),
            current_body_bytes: 0,
            max_body_bytes: 16 * 1024 * 1024, // 16 MiB
            max_entry_body_bytes: 2 * 1024 * 1024, // 2 MiB
        }
    }

    fn get(&mut self, url: &str) -> Option<http::Response> {
        let entry = self.entries.get(url)?;
        if entry.expires > std::time::Instant::now() {
            return Some(entry.response.clone());
        }
        self.remove(url);
        None
    }

    fn remove(&mut self, url: &str) {
        if let Some(old) = self.entries.remove(url) {
            self.current_body_bytes = self.current_body_bytes.saturating_sub(old.response.body.len());
            self.order.retain(|key| key != url);
        }
    }

    fn insert(&mut self, url: &str, response: &http::Response) {
        let Some(lifetime) = freshness(response) else {
            return;
        };
        let size = response.body.len();
        if size > self.max_entry_body_bytes {
            return;
        }
        self.remove(url);
        while self.current_body_bytes.saturating_add(size) > self.max_body_bytes {
            let Some(oldest) = self.order.pop_front() else { break };
            if let Some(old) = self.entries.remove(&oldest) {
                self.current_body_bytes = self.current_body_bytes.saturating_sub(old.response.body.len());
            }
        }
        self.entries.insert(url.to_string(), CachedResponse {
            response: response.clone(),
            expires: std::time::Instant::now() + lifetime,
        });
        self.order.push_back(url.to_string());
        self.current_body_bytes = self.current_body_bytes.saturating_add(size);
    }
}

/// How long `response` may be reused, or `None` if it may not be stored.
fn freshness(response: &http::Response) -> Option<std::time::Duration> {
    if response.status.code != 200 || response.headers.get("set-cookie").is_some() {
        return None;
    }
    if let Some(vary) = response.headers.get("vary") {
        if vary.split(',').any(|field| !field.trim().eq_ignore_ascii_case("accept-encoding")) {
            return None;
        }
    }
    let control = response.headers.get_all("cache-control")?;
    let mut max_age = None;
    for directive in control.iter().flat_map(|value| value.split(',')) {
        let directive = directive.trim().to_ascii_lowercase();
        if directive == "no-store" || directive == "no-cache" {
            return None;
        }
        if let Some(seconds) = directive.strip_prefix("max-age=") {
            max_age = seconds.trim_matches('"').parse::<u64>().ok();
        }
    }
    max_age.filter(|&seconds| seconds > 0).map(std::time::Duration::from_secs)
}

