//! The tokenizer's comment states, as the HTML standard has them (13.2.5.43 - 13.2.5.52), and
//! the bogus comment state (13.2.5.41). Each function starts just after the opening markup and
//! returns the comment's data and the position after the comment. A comment cut off by the end
//! of the file ends there. U+0000 becomes U+FFFD. Runs of ordinary characters are copied in one
//! piece, so a 50 MiB comment costs one pass and one string.

/// Comment start state onwards; `i` is just after `<!--`.
pub(super) fn comment(src: &str, mut i: usize) -> (String, usize) {
    #[derive(Clone, Copy)]
    enum S {
        Data,
        Lt,
        LtBang,
        LtBangDash,
        LtBangDashDash,
        EndDash,
        End,
        EndBang,
    }
    let b = src.as_bytes();
    let n = b.len();
    let mut d = String::new();
    // comment start / comment start dash: `<!-->` and `<!--->` are empty comments
    let mut s = match b.get(i) {
        None => return (d, n),
        Some(b'>') => return (d, i + 1),
        Some(b'-') => match b.get(i + 1) {
            None => return (d, n),
            Some(b'>') => return (d, i + 2),
            Some(b'-') => {
                i += 2;
                S::End
            }
            Some(_) => {
                d.push('-');
                i += 1;
                S::Data
            }
        },
        Some(_) => S::Data,
    };
    loop {
        let c = b.get(i).copied();
        s = match s {
            S::Data => {
                let run = b[i..].iter().position(|&c| matches!(c, b'<' | b'-' | 0)).map_or(n, |p| i + p);
                d.push_str(&src[i..run]);
                i = run;
                match b.get(i) {
                    None => return (d, n),
                    Some(b'<') => {
                        d.push('<');
                        i += 1;
                        S::Lt
                    }
                    Some(b'-') => {
                        i += 1;
                        S::EndDash
                    }
                    Some(_) => {
                        d.push('\u{FFFD}');
                        i += 1;
                        S::Data
                    }
                }
            }
            S::Lt => match c {
                Some(b'!') => {
                    d.push('!');
                    i += 1;
                    S::LtBang
                }
                Some(b'<') => {
                    d.push('<');
                    i += 1;
                    S::Lt
                }
                _ => S::Data,
            },
            S::LtBang => match c {
                Some(b'-') => {
                    i += 1;
                    S::LtBangDash
                }
                _ => S::Data,
            },
            S::LtBangDash => match c {
                Some(b'-') => {
                    i += 1;
                    S::LtBangDashDash
                }
                _ => S::EndDash,
            },
            // `<!--` inside a comment: a parse error (nested comment) with no effect on the data
            S::LtBangDashDash => S::End,
            S::EndDash => match c {
                None => return (d, n),
                Some(b'-') => {
                    i += 1;
                    S::End
                }
                Some(_) => {
                    d.push('-');
                    S::Data
                }
            },
            S::End => match c {
                None => return (d, n),
                Some(b'>') => return (d, i + 1),
                Some(b'!') => {
                    i += 1;
                    S::EndBang
                }
                Some(b'-') => {
                    d.push('-');
                    i += 1;
                    S::End
                }
                Some(_) => {
                    d.push_str("--");
                    S::Data
                }
            },
            // `--!>` closes the comment too
            S::EndBang => match c {
                None => return (d, n),
                Some(b'>') => return (d, i + 1),
                Some(b'-') => {
                    d.push_str("--!");
                    i += 1;
                    S::EndDash
                }
                Some(_) => {
                    d.push_str("--!");
                    S::Data
                }
            },
        };
    }
}

/// Bogus comment state: everything from `i` up to the next `>` (`<!x>`, `<?x>`, `</ x>`, and
/// `<![CDATA[` in HTML content).
pub(super) fn bogus(src: &str, i: usize) -> (String, usize) {
    let b = src.as_bytes();
    let end = b[i.min(b.len())..].iter().position(|&c| c == b'>').map_or(b.len(), |p| i + p);
    let raw = &src[i.min(end)..end];
    let d = if raw.as_bytes().contains(&0) { raw.replace('\0', "\u{FFFD}") } else { raw.to_owned() };
    (d, (end + 1).min(b.len()))
}
