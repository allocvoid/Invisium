//! Character references: every name of the standard's table and its matching rules.

use super::entities::{decode, value};
use super::entities_table::{INDEX, NAMES};

#[test]
fn decodes() {
    assert_eq!(decode("a &amp; b &lt;c&gt; &#65;&#x42; &nbsp;x", false), "a & b <c> AB \u{a0}x");
    assert_eq!(decode("&copy 2024 &unknown; &", false), "\u{a9} 2024 &unknown; &");
    assert_eq!(decode("?a=1&copy=2&amp;b=3", true), "?a=1&copy=2&b=3");
    assert_eq!(decode("&#150;&#8212;", false), "\u{2013}\u{2014}");
}

#[test]
fn every_name_in_the_table() {
    assert_eq!(INDEX.len(), 2125);
    let legacy = INDEX.iter().filter(|e| e.2 & 0x80 != 0).count();
    assert_eq!(legacy, 106);
    assert_eq!(INDEX.len() + legacy, 2231);
    let mut prev: &[u8] = b"";
    for (i, &(ns, _, nl, _)) in INDEX.iter().enumerate() {
        let name = &NAMES[ns as usize..ns as usize + (nl & 0x7f) as usize];
        assert!(name.as_bytes() > prev, "sorted at {name}");
        prev = name.as_bytes();
        let v = value(i);
        assert!(!v.is_empty());
        assert_eq!(decode(&format!("<&{name};>"), false), format!("<{v}>"), "{name}");
        assert_eq!(decode(&format!("&{name};"), true), v, "{name}");
        if nl & 0x80 != 0 {
            assert_eq!(decode(&format!("&{name} "), false), format!("{v} "), "legacy {name}");
            assert_eq!(decode(&format!("&{name}="), true), format!("&{name}="), "legacy {name} in attribute");
        } else {
            // a name that needs `;` is not a reference without it, unless a legacy prefix is
            let got = decode(&format!("&{name} "), false);
            assert!(got == format!("&{name} ") || !got.starts_with('&'), "{name}: {got}");
        }
    }
}

#[test]
fn standard_matching_rules() {
    // longest match, then the longest legacy prefix
    assert_eq!(decode("&notin; &notit; &not;x &notx", false), "\u{2209} \u{ac}it; \u{ac}x \u{ac}x");
    assert_eq!(
        decode("&CounterClockwiseContourIntegral; &nGt; &NotEqualTilde;", false),
        "\u{2233} \u{226b}\u{20d2} \u{2242}\u{338}"
    );
    assert_eq!(decode("&ampx &amp;x &AMP &ltb", false), "&x &x & <b");
    // attributes: a legacy reference followed by = or an alphanumeric is literal text
    assert_eq!(decode("a&notb &not; &not= &not.", true), "a&notb \u{ac} &not= \u{ac}.");
    // numeric references
    assert_eq!(
        decode("&#0;&#x110000;&#xD800;&#x80;&#x81;&#9;&#x1F600;&#65x &#; &#x;", false),
        "\u{fffd}\u{fffd}\u{fffd}\u{20ac}\u{81}\t\u{1F600}Ax &#; &#x;"
    );
    assert_eq!(decode("&#99999999999999999999;", false), "\u{fffd}");
    // unknown and odd
    assert_eq!(decode("&&&& &a&a&a &zz; &;", false), "&&&& &a&a&a &zz; &;");
}

#[test]
fn entity_like_text_is_linear() {
    for unit in ["&", "&a", "&am", "&#", "&#x", "&notin", "&CounterClockwiseContourIntegra"] {
        let s = unit.repeat((8 << 20) / unit.len());
        let t0 = std::time::Instant::now();
        let out = decode(&s, false);
        // `&notin` without `;` is `&not` + "in"; the rest are not references at all
        assert!(if unit == "&notin" { out.starts_with("\u{ac}in\u{ac}in") } else { out == s }, "{unit}");
        assert!(t0.elapsed().as_secs_f64() < 10.0, "{unit}: {:?}", t0.elapsed());
    }
}
