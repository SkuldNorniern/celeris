//! The `User-Agent` header.
//!
//! Frozen per platform, as current browsers do: the OS version is never
//! detected (no process or file reads per request) and reveals nothing
//! about the machine. `Mozilla/5.0` first, because sites sniff for it.

use std::sync::OnceLock;

pub fn user_agent() -> &'static str {
    static AGENT: OnceLock<String> = OnceLock::new();
    AGENT.get_or_init(|| format!("Mozilla/5.0 ({}) Celeris/0.1", platform()))
}

fn platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86") => "Windows NT 10.0",
        ("windows", "aarch64") => "Windows NT 10.0; ARM64",
        ("windows", _) => "Windows NT 10.0; Win64; x64",
        ("macos", _) => "Macintosh; Intel Mac OS X 10_15_7",
        ("linux", "aarch64") => "X11; Linux aarch64",
        ("linux", _) => "X11; Linux x86_64",
        ("freebsd", _) => "X11; FreeBSD amd64",
        ("android", _) => "Linux; Android 10; K",
        ("ios", _) => "iPhone; CPU iPhone OS 18_0 like Mac OS X",
        _ => "X11",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn agent_is_computed_once_and_starts_with_mozilla() {
        let first = super::user_agent();
        assert!(first.starts_with("Mozilla/5.0 ("));
        assert!(std::ptr::eq(first, super::user_agent()));
    }
}
