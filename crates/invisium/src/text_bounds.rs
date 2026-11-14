//! Where text may be split: character clusters (a base letter with its combining marks, an
//! emoji with its modifiers and joined parts, a flag of two regional indicators) and words.
//!
//! All positions are byte offsets into a `&str`; a Rust string never holds half a surrogate
//! pair, so clusters are the only thing a caret must not split. Script counts in UTF-16 code
//! units: `to_utf16` / `from_utf16` convert.

/// A mark that belongs to the character before it.
fn is_extend(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7
        | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC | 0x06DF..=0x06E4 | 0x06E7..=0x06E8 | 0x06EA..=0x06ED
        | 0x0900..=0x0903 | 0x093A..=0x093C | 0x093E..=0x094F | 0x0951..=0x0957 | 0x0962..=0x0963
        | 0x0981..=0x0983 | 0x09BC | 0x09BE..=0x09CD | 0x0A01..=0x0A03 | 0x0A3C..=0x0A51
        | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E | 0x0EB1 | 0x0EB4..=0x0EBC | 0x0EC8..=0x0ECD
        | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x200C..=0x200D | 0x20D0..=0x20FF | 0x302A..=0x302F | 0x3099..=0x309A
        | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F | 0xE0100..=0xE01EF)
}

fn is_regional(c: char) -> bool {
    matches!(c as u32, 0x1F1E6..=0x1F1FF)
}

const ZWJ: char = '\u{200D}';

/// How many regional indicators `is_cluster_boundary` looks back over.
const REGIONAL_LOOK_BACK: usize = 64;

/// May a caret stand at byte `i` of `s`?
pub fn is_cluster_boundary(s: &str, i: usize) -> bool {
    if i == 0 || i >= s.len() {
        return i <= s.len();
    }
    if !s.is_char_boundary(i) {
        return false;
    }
    let (Some(prev), Some(next)) = (s[..i].chars().next_back(), s[i..].chars().next()) else { return true };
    if prev == '\r' && next == '\n' {
        return false;
    }
    if prev.is_control() || next.is_control() {
        return true;
    }
    if is_extend(next) {
        return false;
    }
    if prev == ZWJ {
        return false;
    }
    if is_regional(prev) && is_regional(next) {
        // flags pair up from the start of a run of regional indicators. The look back is
        // bounded (else every step through a long run costs its whole length): deep inside a
        // run longer than that, pairs are counted from the start of the text (4 bytes each).
        let run = s[..i].chars().rev().take(REGIONAL_LOOK_BACK).take_while(|&c| is_regional(c)).count();
        if run == REGIONAL_LOOK_BACK {
            return (i / 4).is_multiple_of(2);
        }
        return run % 2 == 0;
    }
    true
}

/// The cluster boundary after `i` (the end of `s` at most).
pub fn next_cluster(s: &str, i: usize) -> usize {
    let mut j = i.min(s.len());
    while j < s.len() {
        j += s[j..].chars().next().map_or(1, char::len_utf8);
        if is_cluster_boundary(s, j) {
            break;
        }
    }
    j
}

/// The cluster boundary before `i` (0 at least).
pub fn prev_cluster(s: &str, i: usize) -> usize {
    let mut j = snap_char(s, i);
    while j > 0 {
        j -= s[..j].chars().next_back().map_or(1, char::len_utf8);
        if is_cluster_boundary(s, j) {
            break;
        }
    }
    j
}

/// `i` moved back to a character boundary of `s` (and into it).
pub fn snap_char(s: &str, i: usize) -> usize {
    let mut j = i.min(s.len());
    while !s.is_char_boundary(j) {
        j -= 1;
    }
    j
}

/// `i` moved back to the nearest cluster boundary at or before it.
pub fn snap_cluster(s: &str, i: usize) -> usize {
    let mut j = snap_char(s, i);
    while j > 0 && !is_cluster_boundary(s, j) {
        j -= s[..j].chars().next_back().map_or(1, char::len_utf8);
    }
    j
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    Space,
    /// A line break: a word of its own that never joins a run.
    Break,
    Word,
    /// Han, kana: without a dictionary every character is a word of its own.
    Ideo,
    Punct,
}

fn is_ideographic(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FFFF)
}

fn class(c: char) -> Class {
    if c == '\n' || c == '\r' {
        Class::Break
    } else if c.is_whitespace() {
        Class::Space
    } else if is_ideographic(c) {
        Class::Ideo
    } else if c.is_alphanumeric() || c == '_' || c == '\'' || is_extend(c) {
        Class::Word
    } else if (c as u32) >= 0x1F000 {
        // emoji read as part of the words around them
        Class::Word
    } else {
        Class::Punct
    }
}

fn class_at(s: &str, i: usize) -> Option<Class> {
    s.get(i..)?.chars().next().map(class)
}

fn class_before(s: &str, i: usize) -> Option<Class> {
    let p = prev_cluster(s, i);
    if p == i {
        return None;
    }
    class_at(s, p)
}

/// The end of the run of `c` that starts at `i`.
fn run_end(s: &str, mut i: usize, c: Class) -> usize {
    if matches!(c, Class::Ideo | Class::Break) {
        return next_cluster(s, i);
    }
    while i < s.len() && class_at(s, i) == Some(c) {
        i = next_cluster(s, i);
    }
    i
}

/// The start of the run of `c` that ends at `i`.
fn run_start(s: &str, mut i: usize, c: Class) -> usize {
    if matches!(c, Class::Ideo | Class::Break) {
        return prev_cluster(s, i);
    }
    while i > 0 && class_before(s, i) == Some(c) {
        i = prev_cluster(s, i);
    }
    i
}

/// Ctrl+Right (as on Windows): past the word at `i`, then past the spaces after it.
pub fn next_word(s: &str, i: usize) -> usize {
    let i = snap_cluster(s, i);
    let Some(c) = class_at(s, i) else { return s.len() };
    let mut j = if c == Class::Space { i } else { run_end(s, i, c) };
    if c != Class::Break {
        j = run_end(s, j, Class::Space);
    }
    j
}

/// Ctrl+Left: back over spaces, then to the start of the word before them.
pub fn prev_word(s: &str, i: usize) -> usize {
    let mut j = run_start(s, snap_cluster(s, i), Class::Space);
    match class_before(s, j) {
        Some(c) => {
            j = run_start(s, j, c);
            j
        }
        None => j,
    }
}

/// The word (or run of spaces, of punctuation) that starts at or holds `i`: what a double
/// click selects. At the end of a line or of the text, the word before.
pub fn word_at(s: &str, i: usize) -> (usize, usize) {
    let i = snap_cluster(s, i);
    // a position at the end of a word (or of the text) takes the word before it
    let c = match class_at(s, i) {
        Some(Class::Break) | None => match class_before(s, i) {
            Some(Class::Break) | None => return (i, i),
            Some(c) => return (run_start(s, i, c), i),
        },
        Some(c) => c,
    };
    if matches!(c, Class::Ideo | Class::Break) {
        return (i, next_cluster(s, i));
    }
    (run_start(s, i, c), run_end(s, i, c))
}

/// The hard line (between line breaks) that holds `i`, without its line break.
pub fn line_at(s: &str, i: usize) -> (usize, usize) {
    let i = snap_char(s, i);
    let start = s[..i].rfind('\n').map_or(0, |p| p + 1);
    let end = s[i..].find('\n').map_or(s.len(), |p| i + p);
    (start, end)
}

/// UTF-16 length of `s[..i]`.
pub fn to_utf16(s: &str, i: usize) -> usize {
    s[..snap_char(s, i)].chars().map(char::len_utf16).sum()
}

/// The byte offset of UTF-16 position `u` (inside a surrogate pair: the character's start;
/// past the end: the end).
pub fn from_utf16(s: &str, u: usize) -> usize {
    let mut n = 0;
    for (b, c) in s.char_indices() {
        let next = n + c.len_utf16();
        if next > u {
            return b;
        }
        n = next;
    }
    s.len()
}

pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

#[cfg(test)]
#[path = "text_bounds_tests.rs"]
mod tests;
