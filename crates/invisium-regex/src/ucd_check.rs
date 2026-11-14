//! The generated Script, Script_Extensions and binary property tables: every name in them
//! compiles in every form, and the Script values split the code space between them.

use crate::charset::{CharSet, MAX_CODE_POINT};
use crate::props::lookup;
use crate::ucd_tables::{BINARY, SCRIPTS};
use crate::{Flags, Regex};

fn compiles(pattern: &str, flags: &str) -> bool {
    let units: Vec<u16> = pattern.encode_utf16().collect();
    Regex::new(&units, Flags::parse(flags).expect("flags")).is_ok()
}

#[test]
fn every_script_name_and_code_compiles_in_every_form() {
    assert!(SCRIPTS.len() >= 170, "only {} scripts", SCRIPTS.len());
    for (long, codes, _, _) in SCRIPTS {
        for value in std::iter::once(long).chain(codes.iter()) {
            for key in ["Script", "sc", "Script_Extensions", "scx"] {
                for (p, flags) in [("p", "u"), ("P", "u"), ("p", "iu"), ("p", "v")] {
                    let pattern = format!(r"\{p}{{{key}={value}}}[\{p}{{{key}={value}}}x]");
                    assert!(compiles(&pattern, flags), "/{pattern}/{flags} does not compile");
                }
            }
        }
    }
}

#[test]
fn every_binary_property_compiles_by_name_and_alias() {
    for (long, alias, ranges) in BINARY {
        assert!(!ranges.is_empty(), "{long} is empty");
        for name in [long, alias].into_iter().filter(|n| !n.is_empty()) {
            for flags in ["u", "iu", "v"] {
                assert!(compiles(&format!(r"\p{{{name}}}\P{{{name}}}[^\p{{{name}}}]"), flags), "{name} /{flags}");
            }
            assert!(lookup(&format!("gc={name}")).is_none(), "gc={name} must be refused");
        }
    }
}

#[test]
fn scripts_tile_the_code_space_and_extensions_contain_scripts() {
    let mut all: Vec<(u32, u32, &str)> = Vec::new();
    for (long, _, sc, scx) in SCRIPTS {
        all.extend(sc.iter().map(|&(lo, hi)| (lo, hi, *long)));
        let sc_set = CharSet::from_ranges(sc);
        let scx_set = CharSet::from_ranges(scx);
        // Common and Inherited characters with extensions leave those two scripts' scx.
        if !matches!(*long, "Common" | "Inherited") {
            assert_eq!(sc_set.intersection(&scx_set), sc_set, "sc={long} is not inside scx={long}");
        }
    }
    all.sort_unstable();
    let mut next = 0u32;
    for (lo, hi, name) in all {
        assert_eq!(lo, next, "{name}: gap or overlap at U+{lo:04X}");
        next = hi + 1;
    }
    assert_eq!(next, MAX_CODE_POINT + 1);
}
