//! The style sheets as scripts see them (`document.styleSheets`, `sheet.cssRules`,
//! `insertRule`): the engine side of `31_cssom.js`.
//!
//! Nothing here costs anything until a script asks. A sheet's rules are handed to script as
//! the texts of its top-level rules, cut from the sheet's own text when asked for. A script
//! that changes a sheet (`insertRule`, `deleteRule`, a rule's `style`) changes a list of rule
//! texts kept here; the sheet is parsed again from that list once, at the next style pass, not
//! once per call (a styling library inserts thousands of rules one by one).
//!
//! Who may read: a `<style>` element's sheet always; a sheet that came over the network only
//! when both the address asked for and the address its response came from (after redirects)
//! have this document's origin. Every other sheet keeps its rules to itself: reading or
//! changing them is refused, whether it loaded or not (a script must not learn that).

use super::{frames, Page, SlotState};
use crate::atom::a;
use crate::css::selector::parse_selector_list;
use crate::css::tokenizer::{split_commas, tokenize_value};
use crate::dom::{NodeId, NO_NODE};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Default)]
pub(crate) struct Cssom {
    /// Sheets a script changed: their rules as they are now, by owner element.
    pub(crate) edited: HashMap<NodeId, Edited>,
    /// Sheets of `<link>` elements: where each came from and, when scripts may read it, its text.
    pub(crate) link_src: HashMap<NodeId, Source>,
    /// The same for imported sheets, by slot id.
    pub(crate) import_src: HashMap<u32, Source>,
    /// Sheets a script disabled (`sheet.disabled = true`): listed, not applied. By element,
    /// with the base key of the sheet that was disabled (a new sheet starts enabled).
    pub(crate) disabled: HashMap<NodeId, u64>,
    /// During a sync: the imports of sheets rebuilt after a script's edit, kept for the
    /// rebuild (element -> (the old sheet's slot id, its import slots in order)).
    pub(crate) reuse: HashMap<NodeId, (u32, Vec<super::Slot>)>,
    /// Counts changes to which sheets exist (elements added, removed or changed, loads); a
    /// script's own rule edits do not count. `synced`: the count at the last sync for script.
    pub(crate) epoch: u64,
    pub(crate) synced: u64,
    next_sid: u32,
}

pub(crate) struct Edited {
    /// The base key of the sheet the edits apply to (a new text or address drops them).
    pub(crate) base: u64,
    pub(crate) rules: Vec<String>,
    pub(crate) gen: u64,
}

pub(crate) struct Source {
    pub(crate) base: u64,
    /// The address the sheet was asked for (relative addresses in it resolve against it).
    pub(crate) url: String,
    /// Its text when scripts may read it; `None`: another origin, scripts may not.
    pub(crate) text: Option<Rc<str>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SheetErr {
    /// No sheet (not loaded, failed, not a style sheet element).
    NoSheet,
    /// The sheet the script holds was replaced (new text or address).
    Stale,
    Security,
    Index,
    Syntax,
    Hierarchy,
}

impl SheetErr {
    pub(crate) fn code(self) -> i32 {
        match self {
            SheetErr::NoSheet => -1,
            SheetErr::Stale => -2,
            SheetErr::Security => -3,
            SheetErr::Index => -4,
            SheetErr::Syntax => -5,
            SheetErr::Hierarchy => -6,
        }
    }
}

/// What a script asks to do to a sheet's top-level rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edit {
    Insert,
    Delete,
    Replace,
}

impl Cssom {
    pub(crate) fn next_sid(&mut self) -> u32 {
        self.next_sid += 1;
        self.next_sid
    }

    /// The content key of a sheet element: its base key, changed by each script edit.
    pub(crate) fn key_for(&self, n: NodeId, base: u64) -> u64 {
        match self.edited.get(&n) {
            Some(e) if e.base == base => base ^ (e.gen.wrapping_add(1)).wrapping_mul(0x9E37_79B9_7F4A_7C15),
            _ => base,
        }
    }

    /// Drop what belongs to sheets that are gone or were replaced. `owners`: (element, key, base).
    pub(crate) fn forget_stale(&mut self, owners: &[(NodeId, u64, u64)]) {
        if !self.edited.is_empty() {
            self.edited.retain(|n, e| owners.iter().any(|o| o.0 == *n && o.2 == e.base));
        }
        if !self.link_src.is_empty() {
            self.link_src.retain(|n, s| owners.iter().any(|o| o.0 == *n && o.2 == s.base));
        }
        if !self.disabled.is_empty() {
            self.disabled.retain(|n, b| owners.iter().any(|o| o.0 == *n && o.2 == *b));
        }
    }

    /// Bytes of sheet text kept for scripts to read (`--dump`).
    pub(crate) fn text_bytes(&self) -> usize {
        self.link_src.values().chain(self.import_src.values()).filter_map(|s| s.text.as_ref()).map(|t| t.len()).sum()
    }

    /// The text of a sheet scripts changed, to parse in place of the element's own.
    pub(crate) fn edited_text(&self, n: NodeId) -> Option<String> {
        self.edited.get(&n).map(|e| e.rules.join("\n"))
    }
}

/// Byte ranges of the top-level rules of a sheet's text, in order. A rule with a block runs to
/// its closing brace (one left open runs to the end); an at-rule without one to its `;`.
/// Comments, `<!--` / `-->` and stray `}` between rules are skipped.
pub(crate) fn split_rules(text: &str) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let (mut i, mut depth) = (0usize, 0usize);
    let mut start: Option<(usize, bool)> = None;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut j = i + 2;
            while j + 1 < b.len() && !(b[j] == b'*' && b[j + 1] == b'/') {
                j += 1;
            }
            i = (j + 2).min(b.len());
            continue;
        }
        let Some((s, at)) = start else {
            if c.is_ascii_whitespace() || c == b'}' {
                i += 1;
            } else if b[i..].starts_with(b"<!--") {
                i += 4;
            } else if b[i..].starts_with(b"-->") {
                i += 3;
            } else {
                start = Some((i, c == b'@'));
            }
            continue;
        };
        match c {
            b'\\' => {
                i += 2;
                continue;
            }
            b'"' | b'\'' => {
                let mut j = i + 1;
                while j < b.len() && b[j] != c && b[j] != b'\n' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                i = j + 1;
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    out.push((s, i + 1));
                    start = None;
                }
            }
            // (in a qualified rule's prelude a `;` is just part of it)
            b';' if depth == 0 && at => {
                out.push((s, i + 1));
                start = None;
            }
            _ => {}
        }
        i += 1;
    }
    if let Some((s, _)) = start {
        let t = text.get(s..).unwrap_or("").trim_end();
        if !t.is_empty() {
            out.push((s, s + t.len()));
        }
    }
    out
}

/// The name of an at-rule's text (`@media ...` -> "media"), lowercased; `None` for a style rule.
fn at_name(rule: &str) -> Option<String> {
    let rest = rule.strip_prefix('@')?;
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).unwrap_or(rest.len());
    Some(rest[..end].to_ascii_lowercase())
}

/// The top-level rules of a sheet's text as scripts list them (`@charset` is not a rule).
pub(crate) fn rule_texts(text: &str) -> Vec<String> {
    split_rules(text)
        .into_iter()
        .filter_map(|(s, e)| text.get(s..e))
        .filter(|r| at_name(r).as_deref() != Some("charset"))
        .map(close_open)
        .collect()
}

/// Check the text `insertRule` was given: exactly one rule. A style rule must have a selector
/// and a block this engine parses; an at-rule a name. Returns the rule's text.
pub(crate) fn check_rule(text: &str) -> Result<String, SheetErr> {
    let t = text.trim();
    let parts = split_rules(t);
    let [(s, e)] = parts[..] else { return Err(SheetErr::Syntax) };
    let r = t.get(s..e).ok_or(SheetErr::Syntax)?;
    if t[e..].trim().is_empty() && t[..s].trim().is_empty() {
        match at_name(r) {
            Some(name) if !name.is_empty() && name != "charset" => return Ok(close_open(r)),
            Some(_) => return Err(SheetErr::Syntax),
            None => {}
        }
        // a style rule: every selector of its list must be one this engine reads (the
        // declarations are not checked: unknown ones are dropped, as in a sheet's text)
        if let Some(open) = r.find('{') {
            let toks = tokenize_value(&r[..open]);
            let parts = split_commas(&toks).len();
            let list = parse_selector_list(&toks, None);
            if !list.is_empty() && list.len() == parts {
                return Ok(close_open(r));
            }
        }
    }
    Err(SheetErr::Syntax)
}

pub(crate) fn is_import(rule: &str) -> bool {
    at_name(rule).as_deref() == Some("import")
}

/// Take from `slots` the import of `parent` loaded from `url`, with the imports below it, in
/// their order. Returns (the import's slot id, the slots).
pub(crate) fn take_import(slots: &mut Vec<super::Slot>, parent: u32, url: &str) -> Option<(u32, Vec<super::Slot>)> {
    let at = slots.iter().position(|s| s.import_of.is_some_and(|p| p.0 == parent) && s.url == url)?;
    let direct = slots[at].sid;
    let mut ids = vec![direct];
    // (below it: slots whose importing slot is one of these; a few dozen at most)
    loop {
        let more: Vec<u32> = slots.iter().filter(|s| s.import_of.is_some_and(|p| ids.contains(&p.0)) && !ids.contains(&s.sid)).map(|s| s.sid).collect();
        if more.is_empty() {
            break;
        }
        ids.extend(more);
    }
    let (out, rest): (Vec<super::Slot>, Vec<super::Slot>) = std::mem::take(slots).into_iter().partition(|s| ids.contains(&s.sid));
    *slots = rest;
    Some((direct, out))
}

/// A rule's text with whatever it leaves open closed: an unfinished comment, string, `(`, `[`
/// and `{`. Each rule kept for a sheet is then complete in itself, so one cut short cannot
/// swallow the rules after it when the sheet's text is put back together.
pub(crate) fn close_open(rule: &str) -> String {
    let b = rule.as_bytes();
    let mut open: Vec<u8> = Vec::new();
    let mut i = 0;
    let mut tail = "";
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut j = i + 2;
            while j + 1 < b.len() && !(b[j] == b'*' && b[j + 1] == b'/') {
                j += 1;
            }
            if j + 1 >= b.len() {
                tail = "*/";
                break;
            }
            i = j + 2;
            continue;
        }
        match c {
            b'\\' => i += 1,
            b'"' | b'\'' => {
                let mut j = i + 1;
                while j < b.len() && b[j] != c && b[j] != b'\n' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                if j >= b.len() {
                    tail = if c == b'"' { "\"" } else { "'" };
                    break;
                }
                i = j;
            }
            b'{' => open.push(b'}'),
            b'(' => open.push(b')'),
            b'[' => open.push(b']'),
            b'}' | b')' | b']' => {
                if let Some(k) = open.iter().rposition(|&x| x == c) {
                    open.truncate(k);
                }
            }
            _ => {}
        }
        i += 1;
    }
    if tail.is_empty() && open.is_empty() {
        return rule.to_string();
    }
    let mut out = String::with_capacity(rule.len() + open.len() + 2);
    out.push_str(rule);
    // (a backslash at the very end would escape what is added)
    if rule.ends_with('\\') && tail != "*/" {
        out.push(' ');
    }
    out.push_str(tail);
    out.extend(open.iter().rev().map(|&x| x as char));
    out
}

impl Page {
    /// Note where a loaded sheet came from, and keep its text when scripts may read it.
    pub(crate) fn keep_sheet_source(&mut self, slot: (NodeId, u64, u32, Option<(u32, u32)>), url: &str, css: &str, final_url: Option<&str>) {
        if !self.cfg.scripting {
            return;
        }
        let (owner, base, sid, import_of) = slot;
        // (both ends of any redirect: one that started elsewhere stays the other site's)
        let readable = final_url.is_some_and(|f| self.same_origin_address(f)) && self.same_origin_address(url);
        let src = Source { base, url: url.to_string(), text: readable.then(|| Rc::from(css)) };
        match import_of {
            None => self.cssom.link_src.insert(owner, src),
            Some(_) => self.cssom.import_src.insert(sid, src),
        };
    }

    /// Bytes of style sheet text this document keeps so that its scripts can read it.
    pub fn script_sheet_text_bytes(&self) -> usize {
        self.cssom.text_bytes()
    }

    /// The sheets of these elements are gone or about to be replaced (the element left the
    /// document, or its address changed): their text is not kept for scripts a moment longer.
    pub(crate) fn forget_sheet_text(&mut self, root: NodeId, subtree: bool) {
        if self.cssom.link_src.is_empty() && self.cssom.import_src.is_empty() {
            return;
        }
        let gone: Vec<NodeId> = if subtree { std::iter::once(root).chain(self.doc.descendants(root)).filter(|&n| self.doc.tag(n) == a::LINK).collect() } else { vec![root] };
        for n in gone {
            self.cssom.link_src.remove(&n);
            let sids: Vec<u32> = self.slots.iter().filter(|s| s.owner == n && s.import_of.is_some()).map(|s| s.sid).collect();
            for sid in sids {
                self.cssom.import_src.remove(&sid);
            }
        }
    }

    /// Is this address of this document's origin (an opaque origin matches nothing)?
    fn same_origin_address(&self, url: &str) -> bool {
        let own = self.origin();
        own != "null" && frames::origin_of(&self.join, url) == own
    }

    fn top_slot(&self, owner: NodeId) -> Option<&super::Slot> {
        self.slots.iter().find(|s| s.owner == owner && s.import_of.is_none() && matches!(s.state, SlotState::Loaded { .. }))
    }

    /// The base key of an element's style sheet, or `None` if it has none (yet).
    pub(crate) fn sheet_base_of(&self, owner: NodeId) -> Option<u64> {
        self.top_slot(owner).map(|s| s.base)
    }

    /// The elements whose sheets a tree lists (`document.styleSheets` / a shadow root's), in
    /// tree order: connected `<style>` and loaded `<link>` elements of that tree.
    pub(crate) fn sheet_owner_list(&self, scope: NodeId) -> Vec<NodeId> {
        let want = if scope == crate::dom::DOCUMENT_NODE { NO_NODE } else { scope };
        self.slots
            .iter()
            .filter(|s| s.import_of.is_none() && matches!(s.state, SlotState::Loaded { .. }))
            .map(|s| s.owner)
            .filter(|&o| self.doc.is_connected(o) && self.doc.sheet_scope(o) == want)
            .collect()
    }

    /// The texts of a sheet's top-level rules: the element's sheet, or (`path`: which
    /// `@import` at each level) one it imports.
    pub(crate) fn sheet_rules(&self, owner: NodeId, path: &[u32]) -> Result<Vec<String>, SheetErr> {
        let top = self.top_slot(owner).ok_or(SheetErr::NoSheet)?;
        if path.is_empty() {
            if let Some(e) = self.cssom.edited.get(&owner).filter(|e| e.base == top.base) {
                return Ok(e.rules.clone());
            }
            if self.doc.tag(owner) == a::STYLE {
                return Ok(rule_texts(&self.doc.text_content(owner)));
            }
            return match self.cssom.link_src.get(&owner).filter(|s| s.base == top.base) {
                Some(Source { text: Some(t), .. }) => Ok(rule_texts(t)),
                _ => Err(SheetErr::Security),
            };
        }
        let mut cur = top.sid;
        for &nth in path {
            let s = self.slots.iter().find(|s| s.owner == owner && s.import_of == Some((cur, nth))).ok_or(SheetErr::NoSheet)?;
            if !matches!(s.state, SlotState::Loaded { .. }) {
                // another site's sheet is refused by its address, loaded or not: whether that
                // address loaded is not for this document to learn
                return Err(if self.same_origin_address(&s.url) { SheetErr::NoSheet } else { SheetErr::Security });
            }
            cur = s.sid;
        }
        match self.cssom.import_src.get(&cur) {
            Some(Source { text: Some(t), .. }) => Ok(rule_texts(t)),
            _ => Err(SheetErr::Security),
        }
    }

    /// Change one top-level rule of an element's sheet. `base`: the base key of the sheet the
    /// script holds. The sheet is parsed again at the next style pass.
    pub(crate) fn sheet_edit(&mut self, owner: NodeId, base: u64, op: Edit, index: usize, text: &str) -> Result<(), SheetErr> {
        let top_base = self.top_slot(owner).ok_or(SheetErr::NoSheet)?.base;
        if top_base != base {
            return Err(SheetErr::Stale);
        }
        if !self.cssom.edited.get(&owner).is_some_and(|e| e.base == base) {
            // (reading the rules is where a sheet of another origin is refused)
            let rules = self.sheet_rules(owner, &[])?;
            self.cssom.edited.insert(owner, Edited { base, rules, gen: 0 });
        }
        let e = self.cssom.edited.get_mut(&owner).expect("just made");
        match op {
            Edit::Insert => {
                if index > e.rules.len() {
                    return Err(SheetErr::Index);
                }
                let t = check_rule(text)?;
                // `@import` rules come first, before every other rule
                let misplaced = if is_import(&t) { index > 0 && !is_import(&e.rules[index - 1]) } else { e.rules.get(index).is_some_and(|r| is_import(r)) };
                if misplaced {
                    return Err(SheetErr::Hierarchy);
                }
                e.rules.insert(index, t);
            }
            Edit::Delete => {
                if index >= e.rules.len() {
                    return Err(SheetErr::Index);
                }
                e.rules.remove(index);
            }
            Edit::Replace => {
                if index >= e.rules.len() {
                    return Err(SheetErr::Index);
                }
                e.rules[index] = check_rule(text)?;
            }
        }
        e.gen += 1;
        Ok(())
    }

    /// `sheet.disabled`: read, or set (true: the sheet stays listed and does not apply).
    pub(crate) fn sheet_disabled(&mut self, owner: NodeId, set: Option<bool>) -> bool {
        let Some(base) = self.sheet_base_of(owner) else { return false };
        if let Some(on) = set {
            let changed = if on { self.cssom.disabled.insert(owner, base) != Some(base) } else { self.cssom.disabled.remove(&owner).is_some() };
            if changed {
                self.sheets_dirty = true;
                self.dirty_style = true;
            }
        }
        self.cssom.disabled.get(&owner) == Some(&base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(s: &str) -> Vec<String> {
        rule_texts(s)
    }

    #[test]
    fn a_sheet_is_cut_into_its_top_level_rules() {
        let css = "@charset \"utf-8\";\n/* a } comment */ @import url(a.css) screen;\n<!-- p{color:red}\n.a, .b { content: \"}{;\" ; }\
                   @media (min-width: 1px) { .c { x: y } .d{} }  }  a; b { c: d } @font-face{font-family:x} .open { color: red";
        assert_eq!(
            texts(css),
            vec![
                "@import url(a.css) screen;",
                "p{color:red}",
                ".a, .b { content: \"}{;\" ; }",
                "@media (min-width: 1px) { .c { x: y } .d{} }",
                "a; b { c: d }",
                "@font-face{font-family:x}",
                ".open { color: red}",
            ]
        );
        assert!(texts("").is_empty());
        assert!(texts("  /* only */ ").is_empty());
        // (cutting never splits a character)
        assert_eq!(texts("p{content:\"\\é\"} \\é{}"), vec!["p{content:\"\\é\"}", "\\é{}"]);
    }

    #[test]
    fn insert_rule_takes_one_rule_it_can_parse() {
        assert_eq!(check_rule("  .x { color: red }  ").as_deref(), Ok(".x { color: red }"));
        assert_eq!(check_rule("@media print { p {} }").as_deref(), Ok("@media print { p {} }"));
        assert_eq!(check_rule("@supports (display: grid) { p {} }").as_deref(), Ok("@supports (display: grid) { p {} }"));
        for bad in ["", "   ", ".x {} .y {}", "p", "@charset \"x\";", "@{}", "}{", "!! {}", "a, {}"] {
            assert_eq!(check_rule(bad), Err(SheetErr::Syntax), "{bad:?}");
        }
    }
}
