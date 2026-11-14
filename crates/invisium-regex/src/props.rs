//! `\p{…}` property sets: every General_Category value, every Script and Script_Extensions
//! value, and every binary property ECMAScript lists. The data is generated (Unicode 16.0.0)
//! into `gc_table.rs` and `ucd_tables.rs` by `tools/gen_unicode.py`. Names are matched
//! exactly, as ECMAScript requires: no loose matching of case, spaces or underscores.

use crate::charset::{CharSet, MAX_CODE_POINT};
use crate::gc_table::{CATEGORY_NAMES, GC_TABLE};
use crate::ucd_tables::{BINARY, SCRIPTS};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// The set for the text between the braces of `\p{…}`, or `None` if it is not supported.
/// Each supported name's set is built once per process and cloned after that; the cache only
/// ever holds names that exist, so its size is bounded by the tables.
pub(crate) fn lookup(spec: &str) -> Option<CharSet> {
    static CACHE: OnceLock<Mutex<HashMap<String, CharSet>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(set) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(spec) {
        return Some(set.clone());
    }
    let set = build(spec)?;
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(spec.to_string(), set.clone());
    Some(set)
}

fn build(spec: &str) -> Option<CharSet> {
    match spec.split_once('=') {
        Some((name, value)) => match name {
            "General_Category" | "gc" => gc_mask(value).map(from_table),
            "Script" | "sc" => script(value, false),
            "Script_Extensions" | "scx" => script(value, true),
            _ => None,
        },
        None => gc_mask(spec).map(from_table).or_else(|| binary_property(spec)),
    }
}

/// Long names and other aliases of the General_Category values, with their short names.
const GC_ALIASES: &[(&str, &str)] = &[
    ("Letter", "L"), ("Cased_Letter", "LC"), ("Uppercase_Letter", "Lu"),
    ("Lowercase_Letter", "Ll"), ("Titlecase_Letter", "Lt"), ("Modifier_Letter", "Lm"),
    ("Other_Letter", "Lo"), ("Mark", "M"), ("Combining_Mark", "M"), ("Nonspacing_Mark", "Mn"),
    ("Spacing_Mark", "Mc"), ("Enclosing_Mark", "Me"), ("Number", "N"), ("Decimal_Number", "Nd"),
    ("digit", "Nd"), ("Letter_Number", "Nl"), ("Other_Number", "No"), ("Punctuation", "P"),
    ("punct", "P"), ("Connector_Punctuation", "Pc"), ("Dash_Punctuation", "Pd"),
    ("Open_Punctuation", "Ps"), ("Close_Punctuation", "Pe"), ("Initial_Punctuation", "Pi"),
    ("Final_Punctuation", "Pf"), ("Other_Punctuation", "Po"), ("Symbol", "S"),
    ("Math_Symbol", "Sm"), ("Currency_Symbol", "Sc"), ("Modifier_Symbol", "Sk"),
    ("Other_Symbol", "So"), ("Separator", "Z"), ("Space_Separator", "Zs"),
    ("Line_Separator", "Zl"), ("Paragraph_Separator", "Zp"), ("Other", "C"), ("Control", "Cc"),
    ("cntrl", "Cc"), ("Format", "Cf"), ("Surrogate", "Cs"), ("Private_Use", "Co"),
    ("Unassigned", "Cn"),
];

/// The leaf categories a General_Category value stands for; bit `i` is `CATEGORY_NAMES[i]`.
fn gc_mask(name: &str) -> Option<u32> {
    let short = GC_ALIASES.iter().find(|(alias, _)| *alias == name).map_or(name, |(_, s)| *s);
    let leaf = |n: &str| CATEGORY_NAMES.iter().position(|&c| c == n).map(|i| 1u32 << i);
    if short == "LC" {
        return Some(leaf("Lu")? | leaf("Ll")? | leaf("Lt")?);
    }
    if let Some(bit) = leaf(short) {
        return Some(bit);
    }
    if short.len() == 1 && "LMNPSZC".contains(short) {
        let group = CATEGORY_NAMES.iter().enumerate().filter(|(_, c)| c.starts_with(short));
        return Some(group.fold(0, |mask, (i, _)| mask | 1 << i));
    }
    None
}

/// Every code point whose category is in `mask`: one pass over the table.
fn from_table(mask: u32) -> CharSet {
    let mut set = CharSet::new();
    let ends = GC_TABLE.iter().skip(1).map(|&e| (e >> 8).saturating_sub(1));
    for (&entry, end) in GC_TABLE.iter().zip(ends.chain(std::iter::once(MAX_CODE_POINT))) {
        if mask & 1u32.checked_shl(entry & 0xFF).unwrap_or(0) != 0 {
            set.add_range(entry >> 8, end);
        }
    }
    set.normalize();
    set
}

/// A Script (or Script_Extensions) value by its long name or one of its four-letter codes.
fn script(value: &str, extensions: bool) -> Option<CharSet> {
    let (_, _, sc, scx) = SCRIPTS.iter().find(|(long, codes, _, _)| *long == value || codes.contains(&value))?;
    Some(CharSet::from_ranges(if extensions { scx } else { sc }))
}

fn binary_property(name: &str) -> Option<CharSet> {
    Some(match name {
        "Any" => CharSet::from_ranges(&[(0, MAX_CODE_POINT)]),
        "ASCII" => CharSet::from_ranges(&[(0, 0x7F)]),
        "Assigned" => from_table(gc_mask("Cn")?).negated(),
        _ => {
            let (_, _, ranges) = BINARY.iter().find(|(long, alias, _)| *long == name || (!alias.is_empty() && *alias == name))?;
            CharSet::from_ranges(ranges)
        }
    })
}
