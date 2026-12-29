//! UI strings the engine draws itself (file input labels, validation messages), in the page's
//! language: the host's choice, else the system language. English is the fallback.

use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    Korean,
}

/// The engine's own strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Text {
    ChooseFile,
    NoFileChosen,
    ValueMissing,
    TypeMismatchEmail,
    TypeMismatchUrl,
    BadInput,
    RangeUnderflow,
    RangeOverflow,
    PatternMismatch,
    BadValue,
}

thread_local! {
    static OVERRIDE: Cell<Option<Language>> = const { Cell::new(None) };
}

/// Sets the language from a BCP 47 tag such as `ko-KR` or `en-US`. Korean for `ko*`, else English.
pub fn set_language(tag: &str) {
    let language = if tag.trim().to_ascii_lowercase().starts_with("ko") { Language::Korean } else { Language::English };
    OVERRIDE.with(|cell| cell.set(Some(language)));
}

/// The language the engine's strings use: the one set with `set_language`, else the system's first language.
pub fn language() -> Language {
    OVERRIDE.with(Cell::get).unwrap_or_else(|| {
        let system = crate::networking::languages().first().map(String::as_str).unwrap_or("en");
        if system.to_ascii_lowercase().starts_with("ko") { Language::Korean } else { Language::English }
    })
}

pub fn text(key: Text) -> &'static str {
    match (language(), key) {
        (Language::English, Text::ChooseFile) => "Choose File",
        (Language::English, Text::NoFileChosen) => "No file chosen",
        (Language::English, Text::ValueMissing) => "Please fill out this field.",
        (Language::English, Text::TypeMismatchEmail) => "Please enter an email address.",
        (Language::English, Text::TypeMismatchUrl) => "Please enter a URL.",
        (Language::English, Text::BadInput) => "Please enter a number.",
        (Language::English, Text::RangeUnderflow) => "The value is too low.",
        (Language::English, Text::RangeOverflow) => "The value is too high.",
        (Language::English, Text::PatternMismatch) => "Please match the requested format.",
        (Language::English, Text::BadValue) => "Please enter a valid value.",
        (Language::Korean, Text::ChooseFile) => "파일 선택",
        (Language::Korean, Text::NoFileChosen) => "선택된 파일 없음",
        (Language::Korean, Text::ValueMissing) => "이 입력란을 작성하세요.",
        (Language::Korean, Text::TypeMismatchEmail) => "이메일 주소를 입력하세요.",
        (Language::Korean, Text::TypeMismatchUrl) => "URL을 입력하세요.",
        (Language::Korean, Text::BadInput) => "숫자를 입력하세요.",
        (Language::Korean, Text::RangeUnderflow) => "값이 너무 작습니다.",
        (Language::Korean, Text::RangeOverflow) => "값이 너무 큽니다.",
        (Language::Korean, Text::PatternMismatch) => "요청된 형식과 일치하도록 입력하세요.",
        (Language::Korean, Text::BadValue) => "올바른 값을 입력하세요.",
    }
}
