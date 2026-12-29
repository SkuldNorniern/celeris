//! What the browser says about itself: the `User-Agent` header,
//! `navigator.platform`, and the User-Agent Client Hints behind
//! `navigator.userAgentData`.
//!
//! The agent string and `navigator.platform` follow what every current
//! browser sends, because sites match on them: Windows is always
//! `Windows NT 10.0` and `Win32`, and macOS is always
//! `Intel Mac OS X 10_15_7` and `MacIntel`, Apple silicon included (Safari,
//! Chrome and Firefox all freeze these). Elsewhere the real CPU
//! architecture is named. The precise facts (CPU architecture, bitness,
//! OS version) are reported only through the high-entropy client hints,
//! which is where the platform expects them.

use std::sync::OnceLock;

static PRODUCT: OnceLock<(String, String)> = OnceLock::new();

/// Names the browser built on the engine, before its first page. Later calls change nothing.
pub fn set_product(name: &str, version: &str) {
    let _ = PRODUCT.set((name.to_string(), version.to_string()));
}

/// The browser's name and version: the engine's own when nobody named one.
pub fn product() -> (&'static str, &'static str) {
    PRODUCT.get().map_or(("Celeris", env!("CARGO_PKG_VERSION")), |(name, version)| (name, version))
}

pub fn user_agent() -> &'static str {
    static AGENT: OnceLock<String> = OnceLock::new();
    // Every browser starts with `Mozilla/5.0`, and sites refuse one that does not. The rest is ours.
    AGENT.get_or_init(|| agent(&platform(), product()))
}

fn agent(platform: &str, (name, version): (&str, &str)) -> String {
    let short = |version: &str| version.split('.').take(2).collect::<Vec<_>>().join(".");
    let engine = format!("Mozilla/5.0 ({platform}) Celeris/{}", short(env!("CARGO_PKG_VERSION")));
    if name == "Celeris" { engine } else { format!("{engine} {name}/{}", short(version)) }
}

/// The machine name Linux-family systems report (`uname -m` style).
fn machine() -> &'static str {
    match std::env::consts::ARCH {
        "x86" => "i686",
        "arm" => "armv7l",
        "powerpc64" => "ppc64le",
        other => other,
    }
}

/// What `navigator.platform` reports.
pub fn navigator_platform() -> &'static str {
    static PLATFORM: OnceLock<String> = OnceLock::new();
    PLATFORM.get_or_init(|| match std::env::consts::OS {
        "windows" => "Win32".to_string(),
        "macos" => "MacIntel".to_string(),
        "ios" => "iPhone".to_string(),
        "android" => match std::env::consts::ARCH {
            "aarch64" => "Linux armv8l".to_string(),
            _ => format!("Linux {}", machine()),
        },
        "freebsd" => format!("FreeBSD {}", std::env::consts::ARCH),
        _ => format!("Linux {}", machine()),
    })
}

fn platform() -> String {
    match std::env::consts::OS {
        "windows" => match std::env::consts::ARCH {
            "x86" => "Windows NT 10.0".to_string(),
            "aarch64" => "Windows NT 10.0; ARM64".to_string(),
            _ => "Windows NT 10.0; Win64; x64".to_string(),
        },
        "macos" => "Macintosh; Intel Mac OS X 10_15_7".to_string(),
        "ios" => "iPhone; CPU iPhone OS 18_0 like Mac OS X".to_string(),
        "android" => "Linux; Android 10; K".to_string(),
        "freebsd" => format!("X11; FreeBSD {}", std::env::consts::ARCH),
        _ => format!("X11; Linux {}", machine()),
    }
}

/// The user's languages, most preferred first: the OS locale, its bare
/// language, then English as the fallback (`ko-KR, ko, en-US, en`).
pub fn languages() -> &'static [String] {
    static LANGUAGES: OnceLock<Vec<String>> = OnceLock::new();
    LANGUAGES.get_or_init(|| {
        let mut out: Vec<String> = Vec::new();
        let mut add = |tag: &str| {
            if !tag.is_empty() && !out.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                out.push(tag.to_string());
            }
        };
        if let Some(locale) = locale::read() {
            add(&locale);
            add(locale.split('-').next().unwrap_or(""));
        }
        add("en-US");
        add("en");
        out
    })
}

/// `Accept-Language` for [`languages`], with descending weights.
pub fn accept_language() -> &'static str {
    static HEADER: OnceLock<String> = OnceLock::new();
    HEADER.get_or_init(|| {
        languages()
            .iter()
            .enumerate()
            .map(|(i, tag)| if i == 0 { tag.clone() } else { format!("{tag};q=0.{}", (10 - i.min(9)).max(1)) })
            .collect::<Vec<_>>()
            .join(",")
    })
}

#[cfg(windows)]
mod locale {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(name: *mut u16, length: i32) -> i32;
    }

    pub fn read() -> Option<String> {
        let mut buffer = [0u16; 85];
        // SAFETY: the buffer holds LOCALE_NAME_MAX_LENGTH (85) wide chars,
        // the length passed; the call writes a terminated name into it.
        let written = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
        if written <= 1 {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..written as usize - 1]))
    }
}

#[cfg(not(windows))]
mod locale {
    /// From `LC_ALL`, `LC_MESSAGES` or `LANG`: `ko_KR.UTF-8` is `ko-KR`.
    pub fn read() -> Option<String> {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.is_empty() && value != "C" && value != "POSIX")
            .map(|value| value.split(['.', '@']).next().unwrap_or("").replace('_', "-"))
            .filter(|tag| !tag.is_empty())
    }
}

/// User-Agent Client Hints (`navigator.userAgentData`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientHints {
    /// `Windows`, `macOS`, `Linux`, `Android`, `iOS`, ...
    pub platform: &'static str,
    /// The OS version, as the hints spell it (see [`platform_version`]).
    pub platform_version: String,
    /// `x86` or `arm`, empty when neither.
    pub architecture: &'static str,
    /// `64` or `32`.
    pub bitness: &'static str,
    pub mobile: bool,
}

pub fn client_hints() -> &'static ClientHints {
    static HINTS: OnceLock<ClientHints> = OnceLock::new();
    HINTS.get_or_init(|| ClientHints {
        platform: match std::env::consts::OS {
            "windows" => "Windows",
            "macos" => "macOS",
            "ios" => "iOS",
            "android" => "Android",
            "linux" => "Linux",
            "freebsd" => "FreeBSD",
            "chromeos" => "Chrome OS",
            _ => "Unknown",
        },
        platform_version: platform_version(),
        architecture: match std::env::consts::ARCH {
            "x86" | "x86_64" => "x86",
            "arm" | "aarch64" => "arm",
            _ => "",
        },
        bitness: if cfg!(target_pointer_width = "64") { "64" } else { "32" },
        mobile: matches!(std::env::consts::OS, "android" | "ios"),
    })
}

/// The OS version as the client hints report it. Windows follows the
/// established convention of the Windows release's API contract version,
/// so that `13.0.0` and up means Windows 11: `14.0.0` for 21H2, `15.0.0`
/// for 22H2/23H2, `19.0.0` for 24H2 and later, and `10.0.0` for Windows
/// 10. Other systems report their own version number. Empty when unknown.
pub fn platform_version() -> String {
    os_version::read()
}

#[cfg(windows)]
mod os_version {
    #[repr(C)]
    struct OsVersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform_id: u32,
        service_pack: [u16; 128],
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
    }

    pub fn read() -> String {
        let mut info = OsVersionInfo { size: std::mem::size_of::<OsVersionInfo>() as u32, major: 0, minor: 0, build: 0, platform_id: 0, service_pack: [0; 128] };
        // SAFETY: `info` is a correctly sized OSVERSIONINFOW that
        // RtlGetVersion fills in; it keeps no pointer to it.
        let status = unsafe { RtlGetVersion(&mut info) };
        if status != 0 {
            return String::new();
        }
        windows_hint(info.major, info.build).to_string()
    }

    pub(super) fn windows_hint(major: u32, build: u32) -> &'static str {
        match (major, build) {
            (10, 26100..) => "19.0.0",
            (10, 22621..) => "15.0.0",
            (10, 22000..) => "14.0.0",
            (10, _) => "10.0.0",
            _ => "0.0.0",
        }
    }
}

#[cfg(target_os = "macos")]
mod os_version {
    pub fn read() -> String {
        let plist = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").unwrap_or_default();
        let after = plist.split("<key>ProductVersion</key>").nth(1).unwrap_or("");
        let value = after.split("<string>").nth(1).and_then(|rest| rest.split("</string>").next()).unwrap_or("");
        let mut parts: Vec<&str> = value.split('.').collect();
        while parts.len() < 3 && !value.is_empty() {
            parts.push("0");
        }
        parts.join(".")
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod os_version {
    pub fn read() -> String {
        let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        // `6.5.0-14-generic` reports as `6.5.0`.
        release.trim().split(|c: char| !(c.is_ascii_digit() || c == '.')).next().unwrap_or("").to_string()
    }
}

#[cfg(not(any(windows, unix)))]
mod os_version {
    pub fn read() -> String {
        String::new()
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

    #[test]
    fn the_agent_names_the_engine_and_the_browser() {
        assert_eq!(super::agent("X", ("Celeris", "0.1.0")), "Mozilla/5.0 (X) Celeris/0.1");
        assert_eq!(super::agent("X", ("Rune", "0.3.7")), "Mozilla/5.0 (X) Celeris/0.1 Rune/0.3");
    }

    #[test]
    fn client_hints_describe_this_machine() {
        let hints = super::client_hints();
        assert_ne!(hints.platform, "Unknown");
        assert!(matches!(hints.bitness, "32" | "64"));
        if cfg!(target_arch = "x86_64") {
            assert_eq!(hints.architecture, "x86");
        }
        if cfg!(target_arch = "aarch64") {
            assert_eq!(hints.architecture, "arm");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_versions_follow_the_contract_convention() {
        use super::os_version::windows_hint;
        assert_eq!(windows_hint(10, 19045), "10.0.0");
        assert_eq!(windows_hint(10, 22000), "14.0.0");
        assert_eq!(windows_hint(10, 22631), "15.0.0");
        assert_eq!(windows_hint(10, 26100), "19.0.0");
        assert!(!super::platform_version().is_empty());
    }
}
