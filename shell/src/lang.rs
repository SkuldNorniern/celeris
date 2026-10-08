//! English and Korean. Missing text stays English.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    En,
    Ko,
}

pub enum Text {
    AddressPlaceholder,
    Loading,
    NothingLoaded,
    Console,
    Log,
    Empty,
}

impl Lang {
    pub fn detect() -> Self {
        let wanted = std::env::var("CELERIS_LANG")
            .ok()
            .or_else(sys_locale::get_locale)
            .unwrap_or_default();
        if wanted.to_ascii_lowercase().starts_with("ko") {
            Self::Ko
        } else {
            Self::En
        }
    }

    /// Off Windows, Aurea finds fonts by file name.
    pub const fn font_family(self) -> &'static str {
        if cfg!(windows) {
            match self {
                Self::En => "Segoe UI",
                Self::Ko => "Malgun Gothic",
            }
        } else if cfg!(target_os = "macos") {
            match self {
                Self::En => "Helvetica",
                Self::Ko => "AppleSDGothicNeo",
            }
        } else {
            match self {
                Self::En => "DejaVuSans",
                Self::Ko => "NotoSansCJK",
            }
        }
    }

    pub const fn text(self, text: Text) -> &'static str {
        match (self, text) {
            (Self::En, Text::AddressPlaceholder) => "Enter an address",
            (Self::Ko, Text::AddressPlaceholder) => "주소를 입력하세요",
            (Self::En, Text::Loading) => "Loading…",
            (Self::Ko, Text::Loading) => "불러오는 중…",
            (Self::En, Text::NothingLoaded) => "No page loaded",
            (Self::Ko, Text::NothingLoaded) => "열린 페이지 없음",
            (Self::En, Text::Console) => "Console",
            (Self::Ko, Text::Console) => "콘솔",
            (Self::En, Text::Log) => "Log",
            (Self::Ko, Text::Log) => "로그",
            (Self::En, Text::Empty) => "(empty)",
            (Self::Ko, Text::Empty) => "(비어 있음)",
        }
    }
}
