//! The cookie jar, after RFC 6265: domain and path matching, `Secure`,
//! `HttpOnly`, and `Max-Age` / `Expires`, which sites use to log out.
//! Scripts reach it through `document.cookie`, which never sees or replaces
//! `HttpOnly` cookies. `SameSite` is not applied yet.

use super::Uri;
use super::http::Headers;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
struct Cookie {
    name: String,
    value: String,
    /// Lowercase, no leading dot.
    domain: String,
    /// Set without `Domain`: only this exact host gets it back.
    host_only: bool,
    path: String,
    secure: bool,
    /// Hidden from `document.cookie`.
    http_only: bool,
    /// `None` lasts for the session.
    expires: Option<SystemTime>,
    created: u64,
}

#[derive(Default)]
pub(super) struct CookieJar {
    cookies: Vec<Cookie>,
    next: u64,
}

/// Cookies kept per jar, oldest dropped first past this.
const MAX_COOKIES: usize = 3000;

impl CookieJar {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Stores what `headers` set for a response from `url`.
    pub(super) fn extract_cookies(&mut self, url: &str, headers: &Headers) {
        let Ok(uri) = Uri::parse(url) else { return };
        let Some(values) = headers.get_all("set-cookie") else {
            return;
        };
        let now = SystemTime::now();
        for value in values {
            if let Some(cookie) = parse(value, &uri, now) {
                self.store(cookie, now);
            }
        }
    }

    /// `document.cookie = text` on a page at `url`.
    pub(super) fn set_from_script(&mut self, url: &str, text: &str) {
        let Ok(uri) = Uri::parse(url) else { return };
        let now = SystemTime::now();
        let Some(cookie) = parse(text, &uri, now) else { return };
        // Scripts cannot create HttpOnly cookies or replace existing ones.
        let shadows_http_only =
            self.cookies.iter().any(|c| c.http_only && c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path);
        if cookie.http_only || shadows_http_only {
            return;
        }
        self.store(cookie, now);
    }

    /// `document.cookie` for a page at `url`: what a request would send,
    /// without `HttpOnly` cookies.
    pub(super) fn script_cookies(&self, url: &str) -> String {
        self.matching(url, false).join("; ")
    }

    fn store(&mut self, mut cookie: Cookie, now: SystemTime) {
        let existing = self.cookies.iter().position(|c| {
            c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path
        });
        if let Some(index) = existing {
            cookie.created = self.cookies[index].created;
            self.cookies.remove(index);
        } else {
            cookie.created = self.next;
            self.next += 1;
        }
        if cookie.expires.is_some_and(|at| at <= now) {
            // Deleting: already done above.
            return;
        }
        self.cookies.push(cookie);
        if self.cookies.len() > MAX_COOKIES {
            self.cookies.retain(|c| !c.expires.is_some_and(|at| at <= now));
            if self.cookies.len() > MAX_COOKIES {
                self.cookies.sort_by_key(|c| c.created);
                let extra = self.cookies.len() - MAX_COOKIES;
                self.cookies.drain(..extra);
            }
        }
    }

    /// The cookies a request to `url` sends, one by one.
    pub(super) fn facts(&self, url: &str) -> Vec<crate::inspect::CookieFacts> {
        self.matched(url, true)
            .into_iter()
            .map(|c| crate::inspect::CookieFacts {
                name: c.name.clone(),
                value: c.value.clone(),
                domain: c.domain.clone(),
                path: c.path.clone(),
                secure: c.secure,
                http_only: c.http_only,
            })
            .collect()
    }

    pub(super) fn remove(&mut self, name: &str, domain: &str, path: &str) {
        self.cookies.retain(|c| c.name != name || c.domain != domain || c.path != path);
    }

    /// The `Cookie` header for a request to `url`.
    pub(super) fn get_cookie_header(&self, url: &str) -> Option<String> {
        let cookies = self.matching(url, true);
        (!cookies.is_empty()).then(|| cookies.join("; "))
    }

    /// `name=value` pairs for `url`, longest path first, then oldest.
    fn matching(&self, url: &str, include_http_only: bool) -> Vec<String> {
        self.matched(url, include_http_only).iter().map(|c| format!("{}={}", c.name, c.value)).collect()
    }

    fn matched(&self, url: &str, include_http_only: bool) -> Vec<&Cookie> {
        let Ok(uri) = Uri::parse(url) else { return Vec::new() };
        let host = uri.host().to_ascii_lowercase();
        let path = request_path(uri.path());
        let secure = uri.scheme() == "https";
        let now = SystemTime::now();
        let mut matching: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| !c.expires.is_some_and(|at| at <= now))
            .filter(|c| secure || !c.secure)
            .filter(|c| include_http_only || !c.http_only)
            .filter(|c| {
                if c.host_only {
                    host == c.domain
                } else {
                    domain_matches(&host, &c.domain)
                }
            })
            .filter(|c| path_matches(path, &c.path))
            .collect();
        // Longer paths first, then older cookies first.
        matching.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then(a.created.cmp(&b.created)));
        matching
    }
}

fn request_path(path: &str) -> &str {
    let path = path.split(['?', '#']).next().unwrap_or("");
    if path.is_empty() { "/" } else { path }
}

fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain
        || (host.len() > domain.len()
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
            && host.parse::<std::net::IpAddr>().is_err())
}

fn path_matches(request: &str, cookie: &str) -> bool {
    request == cookie
        || (request.starts_with(cookie)
            && (cookie.ends_with('/') || request.as_bytes().get(cookie.len()) == Some(&b'/')))
}

/// The directory of the request path, the path a cookie gets by default.
fn default_path(uri: &Uri) -> String {
    let path = request_path(uri.path());
    match path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(end) => path[..end].to_string(),
    }
}

fn parse(header: &str, uri: &Uri, now: SystemTime) -> Option<Cookie> {
    let mut parts = header.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() {
        return None;
    }
    let host = uri.host().to_ascii_lowercase();
    let mut domain = None;
    let mut path = None;
    let mut secure = false;
    let mut http_only = false;
    let mut max_age = None;
    let mut expires = None;
    for attribute in parts {
        let (key, val) = match attribute.split_once('=') {
            Some((key, val)) => (key.trim(), val.trim()),
            None => (attribute.trim(), ""),
        };
        match key.to_ascii_lowercase().as_str() {
            "domain" if !val.is_empty() => {
                domain = Some(val.trim_start_matches('.').to_ascii_lowercase());
            }
            "path" if val.starts_with('/') => path = Some(val.to_string()),
            "secure" => secure = true,
            "httponly" => http_only = true,
            "max-age" => {
                max_age = val.parse::<i64>().ok().map(|seconds| {
                    u64::try_from(seconds)
                        .map_or(UNIX_EPOCH, |seconds| now + Duration::from_secs(seconds))
                });
            }
            "expires" => expires = http_date(val),
            _ => {}
        }
    }
    let (domain, host_only) = match domain {
        // A site may set cookies for itself and its parents, never for a
        // bare top-level domain or another site.
        Some(domain) if domain_matches(&host, &domain) && domain.contains('.') => (domain, false),
        Some(_) => return None,
        None => (host, true),
    };
    if secure && uri.scheme() != "https" {
        return None;
    }
    if (name.starts_with("__Secure-") || name.starts_with("__Host-")) && !secure {
        return None;
    }
    if name.starts_with("__Host-") && (!host_only || path.as_deref() != Some("/")) {
        return None;
    }
    Some(Cookie {
        name: name.to_string(),
        value: value.to_string(),
        domain,
        host_only,
        path: path.unwrap_or_else(|| default_path(uri)),
        secure,
        http_only,
        // Max-Age wins over Expires.
        expires: max_age.or(expires),
        created: 0,
    })
}

/// Reads an HTTP date such as `Thu, 01 Jan 1970 00:00:00 GMT`, also the
/// older `01-Jan-70` forms.
fn http_date(value: &str) -> Option<SystemTime> {
    let mut day = None;
    let mut month = None;
    let mut year = None;
    let mut time = None;
    for token in value.split([' ', ',', '-']).filter(|t| !t.is_empty()) {
        if time.is_none() && token.contains(':') {
            let mut fields = token.split(':').map(|f| f.parse::<u64>().ok());
            time = Some((fields.next()??, fields.next()??, fields.next().flatten().unwrap_or(0)));
        } else if let Ok(number) = token.parse::<u64>() {
            if day.is_none() && token.len() <= 2 {
                day = Some(number);
            } else if year.is_none() {
                year = Some(match number {
                    0..=69 => number + 2000,
                    70..=99 => number + 1900,
                    _ => number,
                });
            }
        } else if month.is_none() {
            let lower = token.get(..3)?.to_ascii_lowercase();
            month = [
                "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
            ]
            .iter()
            .position(|m| *m == lower)
            .map(|index| index as u64 + 1);
        }
    }
    let (day, month, year) = (day?, month?, year?);
    let (hour, minute, second) = time.unwrap_or((0, 0, 0));
    if !(1..=31).contains(&day) || year < 1970 || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(UNIX_EPOCH + Duration::from_secs(days * 86_400 + hour * 3600 + minute * 60 + second))
}

/// Days since 1970-01-01 for a Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: u64, month: u64, day: u64) -> u64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year / 400;
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar_with(url: &str, set: &[&str]) -> CookieJar {
        let mut headers = Headers::new();
        for value in set {
            headers.append("Set-Cookie".into(), (*value).into());
        }
        let mut jar = CookieJar::new();
        jar.extract_cookies(url, &headers);
        jar
    }

    #[test]
    fn domain_cookies_reach_subdomains_and_host_cookies_do_not() {
        let jar = jar_with(
            "https://login.example.com/",
            &["wide=1; Domain=.example.com; Path=/", "narrow=2; Path=/"],
        );
        assert_eq!(
            jar.get_cookie_header("https://www.example.com/").as_deref(),
            Some("wide=1")
        );
        assert_eq!(
            jar.get_cookie_header("https://login.example.com/").as_deref(),
            Some("wide=1; narrow=2")
        );
        assert_eq!(jar.get_cookie_header("https://example.org/"), None);
    }

    #[test]
    fn foreign_and_top_level_domains_are_refused() {
        let jar = jar_with(
            "https://www.example.com/",
            &["a=1; Domain=other.com", "b=2; Domain=com"],
        );
        assert_eq!(jar.get_cookie_header("https://other.com/"), None);
        assert_eq!(jar.get_cookie_header("https://www.example.com/"), None);
    }

    #[test]
    fn secure_cookies_stay_off_plain_http() {
        let jar = jar_with("https://example.com/", &["s=1; Secure; Path=/"]);
        assert_eq!(jar.get_cookie_header("http://example.com/"), None);
        assert_eq!(jar.get_cookie_header("https://example.com/").as_deref(), Some("s=1"));
        let plain = jar_with("http://example.com/", &["s=1; Secure"]);
        assert_eq!(plain.get_cookie_header("https://example.com/"), None);
    }

    #[test]
    fn max_age_zero_and_past_expires_delete() {
        let mut jar = jar_with("https://example.com/", &["a=1; Path=/", "b=2; Path=/"]);
        let mut headers = Headers::new();
        headers.append("Set-Cookie".into(), "a=; Max-Age=0; Path=/".into());
        headers.append(
            "Set-Cookie".into(),
            "b=; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/".into(),
        );
        jar.extract_cookies("https://example.com/", &headers);
        assert_eq!(jar.get_cookie_header("https://example.com/"), None);
    }

    #[test]
    fn paths_match_by_segment_and_default_to_the_directory() {
        let jar = jar_with("https://example.com/app/login", &["d=1", "e=2; Path=/app/"]);
        assert_eq!(
            jar.get_cookie_header("https://example.com/app/home").as_deref(),
            Some("e=2; d=1")
        );
        assert_eq!(jar.get_cookie_header("https://example.com/apple"), None);
        assert_eq!(jar.get_cookie_header("https://example.com/"), None);
    }

    #[test]
    fn http_dates_parse() {
        let day = |text| http_date(text).and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        assert_eq!(day("Thu, 01 Jan 1970 00:00:00 GMT"), Some(Duration::ZERO));
        assert_eq!(
            day("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(Duration::from_secs(1_445_412_480))
        );
        assert_eq!(
            day("Wednesday, 21-Oct-15 07:28:00 GMT"),
            Some(Duration::from_secs(1_445_412_480))
        );
        assert_eq!(day("not a date"), None);
    }
}
