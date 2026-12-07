//! Where text may break a line. A simplified form of the UAX #14 rules: spaces always break;
//! Han, kana and Hangul follow `word-break` (CJK ideographs break between any two characters,
//! Hangul only at spaces unless `break-all`); closing punctuation never starts a line and opening
//! punctuation never ends one; a hyphen before a letter or digit breaks after itself.

/// The `overflow-wrap` value: a word may break between any two characters (`anywhere`), or only
/// when it cannot fit on a line otherwise (`break-word`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverflowWrap {
    #[default]
    Normal,
    BreakWord,
    Anywhere,
}

/// The `word-break` value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WordBreak {
    #[default]
    Normal,
    KeepAll,
    BreakAll,
}

/// Han ideographs, kana and their extensions: the CJK text that breaks between any characters.
pub fn is_ideographic(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF66..=0xFF9D | 0x20000..=0x2FFFF)
}

/// Hangul jamo and syllables.
pub fn is_hangul(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF)
}

fn is_cjk(c: char) -> bool {
    is_ideographic(c) || is_hangul(c)
}

/// Punctuation that must stay with the character before it.
fn no_break_before(c: char) -> bool {
    matches!(
        c,
        '、' | '。' | '，' | '．' | '：' | '；' | '？' | '！' | '」' | '』' | '）' | '〕' | '】' | '》' | '〉' | '・' | 'ー' | '々'
            | 'ゃ' | 'ゅ' | 'ょ' | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'ャ' | 'ュ' | 'ョ' | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ'
            | ',' | '.' | ':' | ';' | '!' | '?' | ')' | ']' | '}' | '%'
    )
}

/// Punctuation that must stay with the character after it.
fn no_break_after(c: char) -> bool {
    matches!(c, '「' | '『' | '（' | '〔' | '【' | '《' | '〈' | '(' | '[' | '{' | '$' | '¥')
}

/// Whether a line may break between the characters `a` and `b`.
pub fn may_break(a: char, b: char, mode: WordBreak) -> bool {
    if a.is_whitespace() || b.is_whitespace() || no_break_before(b) || no_break_after(a) {
        return false;
    }
    match mode {
        WordBreak::BreakAll => true,
        WordBreak::KeepAll if is_cjk(a) && is_cjk(b) => false,
        _ => (is_ideographic(a) || is_ideographic(b)) || (a == '-' && b.is_alphanumeric()),
    }
}

/// Whether a line may break before `chars[index]` (inside a word). `anywhere` (overflow-wrap
/// anywhere or break-word) allows a break between any two characters.
pub fn may_break_at(chars: &[char], index: usize, mode: WordBreak, anywhere: bool) -> bool {
    index > 0 && index < chars.len() && (chars[index - 1].is_whitespace() || anywhere || may_break(chars[index - 1], chars[index], mode))
}

/// The visual lines of `chars` in `width`, as character ranges. Breaks go at the last break
/// opportunity that fits. With no opportunity, a run overflows unless `overflow` allows breaking
/// inside the word: then it breaks where it stops fitting.
pub fn wrap(chars: &[char], width: f32, mode: WordBreak, overflow: OverflowWrap, measure: &dyn Fn(&str) -> f32) -> Vec<(usize, usize)> {
    let anywhere = overflow == OverflowWrap::Anywhere;
    let n = chars.len();
    let mut lines = Vec::new();
    let mut start = 0;
    while start < n {
        let mut cut: Option<usize> = None;
        let mut end = start + 1;
        while end <= n {
            let text: String = chars[start..end].iter().collect();
            if end > start + 1 && measure(&text) > width {
                break;
            }
            if end < n && may_break_at(chars, end, mode, anywhere) {
                cut = Some(end);
            }
            end += 1;
        }
        if end > n {
            lines.push((start, n));
            break;
        }
        // Characters start..end-1 fit; the next one does not.
        let fit_end = end - 1;
        let next = match cut {
            Some(c) if c > start && c <= fit_end => c,
            // Characters may break anywhere: cut where it stops fitting.
            _ if overflow != OverflowWrap::Normal => fit_end,
            // Otherwise the run overflows up to its next break opportunity.
            _ => (fit_end..n).find(|&i| may_break_at(chars, i, mode, false)).unwrap_or(n),
        };
        lines.push((start, next));
        start = next;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::{OverflowWrap, WordBreak, wrap};

    /// Ten units per character, so a line of `n` characters is `n * 10` wide.
    fn lines(text: &str, width: f32, mode: WordBreak, anywhere: bool) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let overflow = if anywhere { OverflowWrap::Anywhere } else { OverflowWrap::Normal };
        wrap(&chars, width, mode, overflow, &|s: &str| s.chars().count() as f32 * 10.0)
            .into_iter()
            .map(|(a, b)| chars[a..b].iter().collect())
            .collect()
    }

    #[test]
    fn hangul_breaks_only_at_spaces_by_default() {
        assert_eq!(lines("가나다 라마바", 40.0, WordBreak::Normal, false), vec!["가나다 ", "라마바"]);
        assert_eq!(lines("가나다라마바", 50.0, WordBreak::Normal, false), vec!["가나다라마바"]);
        assert_eq!(lines("가나다라마바", 50.0, WordBreak::BreakAll, false), vec!["가나다라마", "바"]);
    }

    #[test]
    fn ideographs_break_between_any_characters() {
        assert_eq!(lines("漢字漢字漢字", 30.0, WordBreak::Normal, false), vec!["漢字漢", "字漢字"]);
        assert_eq!(lines("漢字漢字漢字", 30.0, WordBreak::KeepAll, false), vec!["漢字漢字漢字"]);
    }

    #[test]
    fn closing_punctuation_stays_with_the_text_before_it() {
        // "漢字。" is 30 wide; "。" must not start a line.
        assert_eq!(lines("漢字漢字。", 30.0, WordBreak::Normal, false), vec!["漢字漢", "字。"]);
        assert_eq!(lines("「漢字」", 20.0, WordBreak::Normal, false), vec!["「漢", "字」"]);
    }

    #[test]
    fn overflow_anywhere_breaks_inside_a_word_as_a_last_resort() {
        assert_eq!(lines("abcdefgh", 30.0, WordBreak::Normal, true), vec!["abc", "def", "gh"]);
        assert_eq!(lines("abcdefgh", 30.0, WordBreak::Normal, false), vec!["abcdefgh"]);
        assert_eq!(lines("ab cd", 30.0, WordBreak::Normal, true), vec!["ab ", "cd"]);
    }

    #[test]
    fn a_hyphen_before_a_letter_is_a_break_point() {
        assert_eq!(lines("well-known", 50.0, WordBreak::Normal, false), vec!["well-", "known"]);
    }
}
