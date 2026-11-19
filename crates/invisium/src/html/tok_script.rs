//! Script data with the standard's escape and double-escape states: inside `<!-- ... -->` in a
//! `<script>`, a `<script>` start tag "double escapes" the text so that the next `</script>`
//! does not end the element (`<script><!--<script></script>--></script>` is one script).
//! One pass over the bytes, so the cost is linear in the script's length.

#[derive(Clone, Copy, PartialEq)]
enum S {
    Data,
    Esc,
    EscDash,
    EscDashDash,
    Dbl,
    DblDash,
    DblDashDash,
}

fn delim(c: Option<&u8>) -> bool {
    matches!(c, Some(b' ' | b'\t' | b'\n' | b'\r' | 0x0c | b'/' | b'>'))
}

/// `<script` / `</script` (ASCII case-insensitive) at `i`, followed by whitespace, `/` or `>`
/// (at the end of the input it is text).
fn tag_at(b: &[u8], i: usize, end: bool) -> bool {
    let start = if end { i + 2 } else { i + 1 };
    if b.get(i) != Some(&b'<') || (end && b.get(i + 1) != Some(&b'/')) {
        return false;
    }
    if start + 6 > b.len() || !b[start..start + 6].eq_ignore_ascii_case(b"script") {
        return false;
    }
    delim(b.get(start + 6))
}

/// The position of the `</script` that ends script data starting at `from`, if any.
pub fn find_script_end(b: &[u8], from: usize) -> Option<usize> {
    let mut s = S::Data;
    let mut i = from;
    while i < b.len() {
        let c = b[i];
        match s {
            S::Data => {
                if c == b'<' {
                    if tag_at(b, i, true) {
                        return Some(i);
                    }
                    if b[i + 1..].starts_with(b"!--") {
                        s = S::EscDashDash;
                        i += 4;
                        continue;
                    }
                }
                i += 1;
            }
            S::Esc | S::EscDash | S::EscDashDash => {
                if c == b'<' {
                    if tag_at(b, i, true) {
                        return Some(i);
                    }
                    if tag_at(b, i, false) {
                        s = S::Dbl;
                        i += 7;
                        continue;
                    }
                    s = S::Esc;
                } else if c == b'-' {
                    s = if s == S::Esc { S::EscDash } else { S::EscDashDash };
                } else if c == b'>' && s == S::EscDashDash {
                    s = S::Data;
                } else {
                    s = S::Esc;
                }
                i += 1;
            }
            S::Dbl | S::DblDash | S::DblDashDash => {
                if c == b'<' {
                    if tag_at(b, i, true) {
                        s = S::Esc;
                        i += 8;
                        continue;
                    }
                    s = S::Dbl;
                } else if c == b'-' {
                    s = if s == S::Dbl { S::DblDash } else { S::DblDashDash };
                } else if c == b'>' && s == S::DblDashDash {
                    s = S::Data;
                } else {
                    s = S::Dbl;
                }
                i += 1;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::find_script_end;

    fn content(s: &str) -> &str {
        &s[..find_script_end(s.as_bytes(), 0).unwrap_or(s.len())]
    }

    #[test]
    fn escapes_and_double_escapes() {
        assert_eq!(content("a</script>b"), "a");
        assert_eq!(content("a</SCRIPT >"), "a");
        assert_eq!(content("a</scripts></script>"), "a</scripts>");
        // escaped: </script> still ends it
        assert_eq!(content("<!--a</script>b-->"), "<!--a");
        // double escaped: the inner </script> does not
        assert_eq!(content("<!--<script>x</script>y--></script>z"), "<!--<script>x</script>y-->");
        // after --> the text is plain script data again
        assert_eq!(content("<!--<script>--></script>"), "<!--<script>-->");
        // <!--> opens and closes at once
        assert_eq!(content("<!--><script></script>"), "<!--><script>");
        // <scriptx> does not double escape
        assert_eq!(content("<!--<scriptx></script>"), "<!--<scriptx>");
        // the end of the input: everything is content
        assert_eq!(content("<!--<script></script>"), "<!--<script></script>");
        assert_eq!(content("a</script"), "a</script");
    }
}
