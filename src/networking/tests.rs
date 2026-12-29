use super::NetworkManager;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Serves each connection with `respond(request head)` and closes it.
async fn serve(respond: fn(&str) -> String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                match stream.read(&mut byte).await {
                    Ok(1) => head.push(byte[0]),
                    _ => break,
                }
            }
            let response = respond(&String::from_utf8_lossy(&head));
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    base
}

fn reply(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn cookie(head: &str) -> String {
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("cookie").then(|| value.trim())
        })
        .unwrap_or("")
        .to_string()
}

#[tokio::test]
async fn cookies_set_during_a_redirect_reach_the_next_hop() {
    let base = serve(|head| {
        if head.starts_with("GET /login") {
            reply("302 Found", "Location: /home\r\nSet-Cookie: session=abc; Path=/\r\n", "")
        } else {
            reply("200 OK", "", &format!("cookie={}", cookie(head)))
        }
    })
    .await;
    let network = NetworkManager::new();
    let response = network.fetch(&format!("{base}/login")).await.expect("fetch");
    assert_eq!(String::from_utf8_lossy(&response.body), "cookie=session=abc");
    let document = network.fetch_document(&format!("{base}/login#top"), None).await.expect("fetch");
    assert_eq!(document.url, format!("{base}/home#top"), "the page has the address it came from");
}

#[tokio::test]
async fn a_shared_network_keeps_cookies_between_fetches() {
    let base = serve(|head| {
        if head.starts_with("GET /set") {
            reply("200 OK", "Set-Cookie: seen=1; Path=/\r\n", "set")
        } else {
            reply("200 OK", "", &format!("cookie={}", cookie(head)))
        }
    })
    .await;
    let network = NetworkManager::new();
    network.fetch(&format!("{base}/set")).await.expect("set");
    let response = network.fetch(&format!("{base}/check")).await.expect("check");
    assert_eq!(String::from_utf8_lossy(&response.body), "cookie=seen=1");
}

static FRESH_HITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static UNCACHED_HITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[tokio::test]
async fn only_responses_with_max_age_are_reused() {
    use std::sync::atomic::Ordering;
    let base = serve(|head| {
        if head.starts_with("GET /fresh") {
            FRESH_HITS.fetch_add(1, Ordering::SeqCst);
            reply("200 OK", "Cache-Control: public, max-age=60\r\n", "fresh")
        } else {
            UNCACHED_HITS.fetch_add(1, Ordering::SeqCst);
            reply("200 OK", "Cache-Control: no-store\r\n", "uncached")
        }
    })
    .await;
    let network = NetworkManager::new();
    for _ in 0..3 {
        network.fetch(&format!("{base}/fresh")).await.expect("fresh");
        network.fetch(&format!("{base}/other")).await.expect("other");
    }
    assert_eq!(FRESH_HITS.load(Ordering::SeqCst), 1);
    assert_eq!(UNCACHED_HITS.load(Ordering::SeqCst), 3);
}

#[test]
fn responses_without_cache_headers_are_not_stored() {
    let mut headers = super::http::Headers::new();
    let response = |headers: &super::http::Headers| super::http::Response {
        version: super::http::Version::Http11,
        status: super::http::Status { code: 200, text: "OK".into() },
        headers: headers.clone(),
        body: Vec::new(),
    };
    assert!(super::freshness(&response(&headers)).is_none());
    headers.append("Cache-Control".into(), "max-age=10".into());
    assert!(super::freshness(&response(&headers)).is_some());
    headers.append("Vary".into(), "Cookie".into());
    assert!(super::freshness(&response(&headers)).is_none());
}

/// Answers requests on each connection until `requests_per_connection`
/// have been served, then closes it. Counts the connections it accepted.
async fn serve_kept(
    requests_per_connection: usize,
    body: &'static [u8],
    accepted: &'static std::sync::atomic::AtomicUsize,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            accepted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                for _ in 0..requests_per_connection {
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        match stream.read(&mut byte).await {
                            Ok(1) => head.push(byte[0]),
                            _ => return,
                        }
                    }
                    if stream.write_all(body).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    base
}

const KEPT: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nkept";

/// A body whose data holds what looks like the last chunk.
const TRICKY_CHUNKS: &[u8] =
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\na\r\n0\r\n\r\nb\r\n3\r\nend\r\n0\r\n\r\n";

#[tokio::test]
async fn connections_are_reused_between_requests() {
    static ACCEPTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let base = serve_kept(usize::MAX, KEPT, &ACCEPTED).await;
    let network = NetworkManager::new();
    for path in ["a", "b", "c"] {
        let response = network.fetch(&format!("{base}/{path}")).await.expect("fetch");
        assert_eq!(response.body, b"kept");
    }
    assert_eq!(ACCEPTED.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_pooled_connection_the_server_closed_is_replaced() {
    static ACCEPTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let base = serve_kept(1, KEPT, &ACCEPTED).await;
    let network = NetworkManager::new();
    for path in ["a", "b"] {
        let response = network.fetch(&format!("{base}/{path}")).await.expect("fetch");
        assert_eq!(response.body, b"kept");
    }
    assert_eq!(ACCEPTED.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn chunk_data_that_looks_like_the_end_is_kept() {
    static ACCEPTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let base = serve_kept(usize::MAX, TRICKY_CHUNKS, &ACCEPTED).await;
    let network = NetworkManager::new();
    for path in ["a", "b"] {
        let response = network.fetch(&format!("{base}/{path}")).await.expect("fetch");
        assert_eq!(response.body, b"a\r\n0\r\n\r\nbend");
    }
    assert_eq!(ACCEPTED.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn chunked_bodies_end_after_the_last_chunk_and_trailers() {
    use super::tcp::chunked_end;
    assert_eq!(chunked_end(b"4\r\nwiki\r\n0\r\n\r\n").ok(), Some(Some(14)));
    assert_eq!(chunked_end(b"4;ext=1\r\nwiki\r\n0\r\nX-T: 1\r\n\r\nrest").ok(), Some(Some(28)));
    assert_eq!(chunked_end(b"4\r\nwik").ok(), Some(None));
    assert_eq!(chunked_end(b"4\r\nwiki\r\n0\r\n").ok(), Some(None));
    assert!(chunked_end(b"zz\r\n").is_err());
}

#[test]
fn references_keep_their_own_scheme_and_slashes() {
    let page = super::Uri::parse("https://example.test/a/b?q=1").expect("page address");
    for (reference, expected) in [
        ("about:blank", "about:blank"),
        ("javascript:void(0)", "javascript:void(0)"),
        ("https://other.test/x", "https://other.test/x"),
        ("//other.test/x", "https://other.test/x"),
        ("c/d/", "https://example.test/a/c/d/"),
        ("../c?x=../y", "https://example.test/c?x=../y"),
        ("/p//q", "https://example.test/p//q"),
        ("?z", "https://example.test/a/b?z"),
        ("#top", "https://example.test/a/b?q=1"),
        ("", "https://example.test/a/b?q=1"),
    ] {
        assert_eq!(page.resolve_reference(reference).ok().as_deref(), Some(expected), "{reference}");
    }
}

#[test]
fn a_body_loses_its_byte_order_mark() {
    assert_eq!(super::body_text(b"\xEF\xBB\xBF<p>"), "<p>");
    assert_eq!(super::body_text(b"\xFF\xFE<\0p\0"), "<p");
    assert_eq!(super::body_text(b"<p>"), "<p>");
    let shown = |url: &str| super::document_text(&super::data_response(url).unwrap(), url);
    assert_eq!(shown("data:text/html,<p>"), "<p>");
    assert!(shown("data:image/svg+xml,<svg/>").contains("<img "));
    assert!(shown("data:text/html,GIF89a").contains("<img "), "a picture is told by its first bytes");
    assert!(shown("data:text/plain,<p>").contains("&lt;p></pre>"));
}

#[tokio::test]
async fn a_reply_without_a_reason_or_with_an_odd_header_line_is_read() {
    let base = serve(|_| "HTTP/1.1 200\r\nnot a header\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_string()).await;
    let response = NetworkManager::new().fetch(&base).await.expect("fetch");
    assert_eq!(response.body, b"ok");
}
