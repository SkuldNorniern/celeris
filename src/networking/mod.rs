mod cookies;
mod error;
pub(crate) mod http;
mod pool;
mod tcp;
mod uri;
mod user_agent;
pub mod websocket;
pub mod websocket_client;

pub use user_agent::{client_hints, languages, navigator_platform, user_agent};

pub use error::NetworkError;
pub use uri::Uri;
use cookies::CookieJar;
use pool::ConnectionPool;
use tokio::sync::Mutex;
use std::collections::HashMap;

pub struct NetworkManager {
    cache: Mutex<ResponseCache>,
    /// Held only for a lookup or an update, never across an await, so page
    /// scripts can read and write it synchronously.
    cookies: std::sync::Mutex<CookieJar>,
    pool: ConnectionPool,
}

impl NetworkManager {
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(ResponseCache::new()),
            cookies: std::sync::Mutex::new(CookieJar::new()),
            pool: ConnectionPool::new(),
        }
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

    pub async fn fetch(&self, url: &str) -> Result<http::Response, NetworkError> {
        if let Some(hit) = self.cache.lock().await.get(url) {
            return Ok(hit);
        }

        // Retry logic: retry up to 3 times on failure
        const MAX_RETRIES: usize = 3;
        let mut last_error = None;
        
        for attempt in 0..MAX_RETRIES {
            match self.fetch_with_pool(url).await {
                Ok((response, redirected)) => {
                    if !redirected {
                        self.cache.lock().await.insert(url, &response);
                    }
                    return Ok(response);
                }
                Err(e) => {
                    last_error = Some(e);
                    if attempt < MAX_RETRIES - 1 {
                        // Exponential backoff: wait 100ms, 200ms, 400ms
                        let delay_ms = 100 * (1 << attempt);
                        log::warn!(target: "network", "Request failed (attempt {}/{}), retrying in {}ms: {}", 
                            attempt + 1, MAX_RETRIES, delay_ms, last_error.as_ref().unwrap());
                        tokio::time::sleep(tokio::time::Duration::from_millis(delay_ms)).await;
                    }
                }
            }
        }
        
        // All retries failed
        Err(last_error.unwrap())
    }

    /// Follows redirects. Each hop sends the cookies for its own URL and
    /// keeps the cookies its response sets, as login redirects need.
    /// Also says whether any redirect was followed.
    async fn fetch_with_pool(&self, url: &str) -> Result<(http::Response, bool), NetworkError> {
        const MAX_REDIRECTS: usize = 10;
        let mut current = url.to_string();

        for hop in 0..MAX_REDIRECTS {
            let uri = Uri::parse(&current)?;
            let cookie_header = self.jar().get_cookie_header(&current);
            let (mut connection, reused) = self.pool.get(&uri).await?;

            let mut builder = http::Request::new()
                .method(http::Method::GET)
                .uri(uri.request_target())
                .header("Host", &host_header(&uri))
                .header("Connection", "keep-alive")
                .header("User-Agent", user_agent::user_agent())
                .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
                .header("Accept-Encoding", "gzip, deflate, identity")
                .header("Accept-Language", user_agent::accept_language());

            if let Some(cookies) = cookie_header.as_deref() {
                if !cookies.is_empty() {
                    builder = builder.header("Cookie", cookies);
                }
            }

            let request = builder.build()?;
            
            let response = match send(&mut connection, &request).await {
                Ok(response) => response,
                // An idle pooled connection the server already closed:
                // try once more on a new one.
                Err(error) if reused && !matches!(error, NetworkError::Timeout(_)) => {
                    log::debug!(target: "network", "Pooled connection failed ({error}), reconnecting");
                    connection = self.pool.connect(&uri).await?;
                    send(&mut connection, &request).await?
                }
                Err(error) => return Err(error),
            };
            if connection.is_keep_alive() {
                self.pool.put(&uri, connection).await;
            }
            self.jar().extract_cookies(&current, &response.headers);

            if is_redirect_status(response.status.code) {
                if let Some(location) = response.headers.get("location") {
                    current = uri.resolve_reference(location)?;
                    continue;
                }
            }
            return Ok((response, hop > 0));
        }

        Err(NetworkError::TooManyRedirects)
    }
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

