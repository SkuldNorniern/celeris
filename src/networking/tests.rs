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
