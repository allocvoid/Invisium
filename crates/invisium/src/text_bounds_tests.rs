use super::*;

#[test]
fn ascii_words_and_clusters() {
    let s = "hello world, foo";
    assert_eq!(next_cluster(s, 0), 1);
    assert_eq!(prev_cluster(s, 0), 0);
    assert_eq!(next_cluster(s, s.len()), s.len());
    assert_eq!(next_word(s, 0), 6);
    assert_eq!(next_word(s, 6), 11);
    assert_eq!(next_word(s, 11), 13);
    assert_eq!(next_word(s, 13), 16);
    assert_eq!(next_word(s, 16), 16);
    assert_eq!(prev_word(s, 16), 13);
    assert_eq!(prev_word(s, 13), 11);
    assert_eq!(prev_word(s, 11), 6);
    assert_eq!(prev_word(s, 3), 0);
    assert_eq!(prev_word(s, 0), 0);
    assert_eq!(word_at(s, 2), (0, 5));
    assert_eq!(word_at(s, 5), (5, 6));
    assert_eq!(word_at(s, 16), (13, 16));
    assert_eq!(line_at("ab\ncd\nef", 4), (3, 5));
    assert_eq!(line_at("ab\ncd", 2), (0, 2));
}

#[test]
fn accents_as_combining_marks_stay_with_their_letter() {
    // "café ok" with the accent as U+0301
    let s = "cafe\u{301} ok";
    assert!(!is_cluster_boundary(s, 4));
    assert_eq!(next_cluster(s, 3), 6);
    assert_eq!(prev_cluster(s, 6), 3);
    assert_eq!(snap_cluster(s, 5), 3);
    assert_eq!(next_word(s, 0), 7);
    assert_eq!(word_at(s, 1), (0, 6));
    // several marks on one letter
    let t = "a\u{301}\u{323}b";
    assert_eq!(next_cluster(t, 0), 5);
    assert_eq!(prev_cluster(t, 6), 5);
    assert_eq!(prev_cluster(t, 5), 0);
}

#[test]
fn emoji_never_split() {
    let s = "a\u{1F600}b";
    assert_eq!(next_cluster(s, 1), 5);
    assert_eq!(prev_cluster(s, 5), 1);
    assert_eq!(to_utf16(s, 5), 3);
    assert_eq!(utf16_len(s), 4);
    // a UTF-16 offset inside the surrogate pair stays before it
    assert_eq!(from_utf16(s, 2), 1);
    assert_eq!(from_utf16(s, 3), 5);
    assert_eq!(from_utf16(s, 99), s.len());
    // a family joined with ZWJ, a thumb with a skin tone, two flags
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    assert_eq!(next_cluster(family, 0), family.len());
    let thumb = "\u{1F44D}\u{1F3FD}!";
    assert_eq!(next_cluster(thumb, 0), 8);
    let flags = "\u{1F1F8}\u{1F1EA}\u{1F1F3}\u{1F1F4}";
    assert_eq!(next_cluster(flags, 0), 8);
    assert_eq!(next_cluster(flags, 8), 16);
    assert_eq!(prev_cluster(flags, 16), 8);
    // a word with an emoji in it moves as one
    assert_eq!(next_word("ok\u{1F600}ok go", 0), 9);
}

#[test]
fn cjk_characters_are_words_of_their_own() {
    let s = "日本語 テキスト";
    assert_eq!(next_cluster(s, 0), 3);
    assert_eq!(next_word(s, 0), 3);
    assert_eq!(next_word(s, 6), 10);
    assert_eq!(prev_word(s, 9), 6);
    assert_eq!(word_at(s, 3), (3, 6));
    assert_eq!(prev_word(s, 10), 6);
}

#[test]
fn line_breaks_are_their_own_unit() {
    let s = "ab\r\ncd\nef";
    assert!(!is_cluster_boundary(s, 3));
    assert_eq!(next_cluster(s, 2), 4);
    assert_eq!(next_word("ab\ncd", 2), 3);
    assert_eq!(prev_word("ab\ncd", 3), 2);
    assert_eq!(word_at("ab\ncd", 2), (0, 2));
}

#[test]
fn a_long_run_of_regional_indicators_is_linear() {
    // 1 MiB of U+1F1E6: a look back over the whole run at every boundary would be about
    // 3 * 10^10 steps for one walk through it; bounded it is a few million
    let s = "\u{1F1E6}".repeat(1 << 18);
    assert_eq!(next_word(&s, 0), s.len());
    assert_eq!(prev_word(&s, s.len()), 0);
    let (a, b) = word_at(&s, s.len() / 2);
    assert_eq!((a, b), (0, s.len()));
    // flags still pair from the start of the run, deep inside it too
    assert_eq!(next_cluster(&s, 0), 8);
    assert_eq!(next_cluster(&s, s.len() / 2), s.len() / 2 + 8);
    assert!(!is_cluster_boundary(&s, s.len() / 2 + 4));
}
