//! Tree construction (WHATWG HTML 13.2.6): the insertion modes, the stack of open elements, the
//! list of active formatting elements with markers and the Noah's Ark clause, the adoption
//! agency algorithm, foster parenting, the "in table text" pending characters, template
//! contents, foreign content (SVG / MathML with their integration points), and the fragment
//! parsing algorithm.
//!
//! Bounds, so that hostile markup costs linear time and no recursion: at most `MAX_DEPTH` open
//! elements (deeper elements are created flat inside the element at the cap, see `cap_start`),
//! at most `MAX_FMT` active formatting elements after the last marker, the adoption agency's
//! 8 / 3 iteration limits, a budget of formatting-element copies proportional to the input
//! (`clones_left`), per-tag counts of open elements so end tags naming nothing open cost O(1),
//! and the tokenizer's caps (256 attributes per tag, 1 KiB names).

use super::foreign;
use super::tokenizer::{Token, Tokenizer};
use super::{MAX_DEPTH, MAX_OVERFLOW};
use crate::atom::{a, Atom};
use crate::dom::{Document, NodeId, DOCUMENT_NODE, NO_NODE, NS_HTML, NS_MATHML, NS_OTHER};
use std::collections::HashMap;

/// Most active formatting elements kept after the last marker (the oldest is dropped). Every
/// reconstruction may recreate this many elements, so it also bounds that amplification.
const MAX_FMT: usize = 64;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InSelect,
    InSelectInTable,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
    AfterAfterBody,
    AfterAfterFrameset,
}

/// A token being processed (it may be reprocessed in another mode, or partly consumed).
enum T {
    Chars(String),
    Start { name: Atom, attrs: Vec<(Atom, String)>, self_closing: bool },
    End(Atom),
    Comment(String),
    Doctype,
    Eof,
}

enum Step {
    Done,
    Again,
}
use Step::{Again, Done};

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Default,
    ListItem,
    Button,
    Table,
    Select,
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

fn all_ws(s: &str) -> bool {
    s.chars().all(is_ws)
}

/// Split off the leading whitespace of `s`.
fn split_ws(s: &str) -> (&str, &str) {
    let i = s.find(|c: char| !is_ws(c)).unwrap_or(s.len());
    s.split_at(i)
}

fn is_heading(t: Atom) -> bool {
    matches!(t, a::H1 | a::H2 | a::H3 | a::H4 | a::H5 | a::H6)
}

/// The standard's "special" category (HTML namespace part).
fn is_special_html(t: Atom) -> bool {
    matches!(
        t,
        a::ADDRESS | a::APPLET | a::AREA | a::ARTICLE | a::ASIDE | a::BASE | a::BLOCKQUOTE | a::BODY | a::BR
            | a::BUTTON | a::CAPTION | a::CENTER | a::COL | a::COLGROUP | a::DD | a::DETAILS | a::DIR | a::DIV | a::DL
            | a::DT | a::EMBED | a::FIELDSET | a::FIGCAPTION | a::FIGURE | a::FOOTER | a::FORM | a::FRAME
            | a::FRAMESET | a::H1 | a::H2 | a::H3 | a::H4 | a::H5 | a::H6 | a::HEAD | a::HEADER | a::HGROUP | a::HR
            | a::HTML | a::IFRAME | a::IMG | a::INPUT | a::LI | a::LINK | a::LISTING | a::MAIN | a::MARQUEE
            | a::MENU | a::META | a::NAV | a::NOEMBED | a::NOFRAMES | a::NOSCRIPT | a::OBJECT | a::OL | a::P | a::PARAM
            | a::PLAINTEXT | a::PRE | a::SCRIPT | a::SECTION | a::SELECT | a::SOURCE | a::STYLE | a::SUMMARY
            | a::TABLE | a::TBODY | a::TD | a::TEMPLATE | a::TEXTAREA | a::TFOOT | a::TH | a::THEAD | a::TITLE | a::TR
            | a::TRACK | a::UL | a::WBR | a::XMP
    ) || matches!(t.as_str(), "basefont" | "bgsound" | "keygen" | "search")
}

fn implied_end(t: Atom) -> bool {
    matches!(t, a::DD | a::DT | a::LI | a::OPTGROUP | a::OPTION | a::P | a::RB | a::RP | a::RT | a::RTC)
}

fn implied_end_thorough(t: Atom) -> bool {
    implied_end(t) || matches!(t, a::CAPTION | a::COLGROUP | a::TBODY | a::TD | a::TFOOT | a::TH | a::THEAD | a::TR)
}

/// Start tags of the "close a `<p>`, insert" group in body.
fn block_start(t: Atom) -> bool {
    matches!(
        t,
        a::ADDRESS | a::ARTICLE | a::ASIDE | a::BLOCKQUOTE | a::CENTER | a::DETAILS | a::DIALOG | a::DIR | a::DIV | a::DL
            | a::FIELDSET | a::FIGCAPTION | a::FIGURE | a::FOOTER | a::HEADER | a::HGROUP | a::MAIN | a::MENU | a::NAV
            | a::OL | a::P | a::SECTION | a::SUMMARY | a::UL
    ) || t.as_str() == "search"
}

/// End tags of the "generate implied end tags, pop until" group in body.
fn block_end(t: Atom) -> bool {
    matches!(
        t,
        a::ADDRESS | a::ARTICLE | a::ASIDE | a::BLOCKQUOTE | a::BUTTON | a::CENTER | a::DETAILS | a::DIALOG | a::DIR
            | a::DIV | a::DL | a::FIELDSET | a::FIGCAPTION | a::FIGURE | a::FOOTER | a::HEADER | a::HGROUP | a::LISTING
            | a::MAIN | a::MENU | a::NAV | a::OL | a::PRE | a::SECTION | a::SUMMARY | a::UL
    ) || t.as_str() == "search"
}

fn table_section(t: Atom) -> bool {
    matches!(t, a::TBODY | a::THEAD | a::TFOOT)
}

/// An entry of the list of active formatting elements (`NO_NODE` = marker).
#[derive(Clone, Copy)]
struct Fmt {
    node: NodeId,
}

pub(super) struct TreeBuilder<'a> {
    pub doc: Document,
    pub tok: Tokenizer<'a>,
    mode: Mode,
    orig: Mode,
    template_modes: Vec<Mode>,
    open: Vec<NodeId>,
    fmt: Vec<Fmt>,
    head: NodeId,
    form: NodeId,
    scripting: bool,
    frameset_ok: bool,
    foster: bool,
    pending: String,
    pending_non_ws: bool,
    skip_newline: bool,
    seen_doctype: bool,
    /// The fragment parsing algorithm's context element (a detached element), or `NO_NODE`.
    context: NodeId,
    /// Attach `<template shadowrootmode>` as shadow roots after the parse.
    pub shadow_roots: bool,
    /// Open `<p>` elements (HTML) and open `<template>`s, so the frequent "is there a p in
    /// button scope" / "is a template open" questions cost nothing in the common case.
    open_p: u32,
    open_template: u32,
    /// Elements created past `MAX_DEPTH` and not opened: their names and the open-stack depth
    /// they were created at (innermost last). An end tag naming one closes it (and those inside
    /// it); popping the stack below that depth forgets them.
    overflow: Vec<(Atom, u32)>,
    /// How many elements of each tag are on the stack (any namespace) or in `overflow`, so that
    /// end tags naming nothing open are rejected without walking the stack.
    open_tags: HashMap<Atom, u32>,
    overflow_tags: HashMap<Atom, u32>,
    /// `on_stack[id]`: the node is on the stack of open elements ("is in the stack" in O(1)).
    on_stack: Vec<bool>,
    /// Elements reconstruction and the adoption agency may still create as copies of formatting
    /// elements: proportional to the input, so hostile markup cannot multiply the document.
    clones_left: usize,
}

impl<'a> TreeBuilder<'a> {
    pub fn new(src: &'a str, scripting: bool) -> Self {
        let mut doc = Document::new();
        doc.quirks = true;
        TreeBuilder {
            doc,
            tok: Tokenizer::new(src, scripting),
            mode: Mode::Initial,
            orig: Mode::InBody,
            template_modes: Vec::new(),
            open: Vec::with_capacity(32),
            fmt: Vec::new(),
            head: NO_NODE,
            form: NO_NODE,
            scripting,
            frameset_ok: true,
            foster: false,
            pending: String::new(),
            pending_non_ws: false,
            skip_newline: false,
            seen_doctype: false,
            context: NO_NODE,
            shadow_roots: true,
            open_p: 0,
            open_template: 0,
            overflow: Vec::new(),
            open_tags: HashMap::new(),
            overflow_tags: HashMap::new(),
            on_stack: Vec::new(),
            clones_left: src.len() / 4 + 4096,
        }
    }

    /// Set up the fragment parsing algorithm for a context element `tag` in namespace `ns`.
    /// Returns the root `<html>` element whose children are the fragment.
    /// `uri`: the namespace URI of an `NS_OTHER` context (its tag is then `/name`).
    pub fn start_fragment(&mut self, tag: Atom, ns: u8, uri: Option<&str>) -> NodeId {
        self.doc.quirks = false;
        self.shadow_roots = false;
        let ctx = if ns == NS_OTHER {
            let local = tag.as_str().strip_prefix('/').unwrap_or(tag.as_str());
            self.doc.create_element_ns(NS_OTHER, uri, None, local)
        } else {
            let ctx = self.doc.create_element(tag, Vec::new());
            self.doc.set_ns(ctx, ns);
            ctx
        };
        self.context = ctx;
        let root = self.doc.create_element(a::HTML, Vec::new());
        self.doc.append_child(DOCUMENT_NODE, root);
        self.push_open(root);
        if ns == NS_HTML && tag == a::TEMPLATE {
            self.template_modes.push(Mode::InTemplate);
        }
        self.reset_mode();
        // the form element pointer would be the context's nearest form: the context is detached
        root
    }

    pub fn run(mut self) -> Document {
        loop {
            self.tok.cdata = {
                let n = self.adjusted_current();
                n != NO_NODE && self.doc.ns(n) != NS_HTML
            };
            let t = match self.tok.next_token() {
                Token::Eof => T::Eof,
                Token::Doctype => T::Doctype,
                Token::Text(s) => T::Chars(s),
                Token::Comment(s) => T::Comment(s),
                Token::Start { name, attrs, self_closing } => T::Start { name, attrs, self_closing },
                Token::End { name } => T::End(name),
            };
            let mut t = t;
            super::work::tick(1);
            if self.skip_newline {
                self.skip_newline = false;
                if let T::Chars(s) = &mut t {
                    if s.starts_with('\n') {
                        s.remove(0);
                        if s.is_empty() {
                            continue;
                        }
                    }
                }
            }
            let start_name = match &t {
                T::Start { name, .. } => Some(*name),
                _ => None,
            };
            let eof = matches!(t, T::Eof);
            self.process(t);
            // a raw-text start tag the tree builder did not open as an HTML element (ignored,
            // or foreign) is ordinary markup after all
            if let Some(name) = start_name {
                if self.tok.raw_element() == name {
                    let cur = self.current();
                    if cur == NO_NODE || self.doc.tag(cur) != name || self.doc.ns(cur) != NS_HTML {
                        self.tok.cancel_raw();
                    }
                }
            }
            if eof {
                break;
            }
        }
        if self.shadow_roots {
            self.doc.attach_declarative_shadow_roots();
        }
        self.doc.shrink();
        self.doc
    }

    // ───────────────────────────── the stack ─────────────────────────────

    fn current(&self) -> NodeId {
        self.open.last().copied().unwrap_or(NO_NODE)
    }

    fn adjusted_current(&self) -> NodeId {
        if self.context != NO_NODE && self.open.len() == 1 {
            self.context
        } else {
            self.current()
        }
    }

    fn tag(&self, n: NodeId) -> Atom {
        self.doc.tag(n)
    }

    /// True if `n` is an HTML element with tag `t`.
    fn is(&self, n: NodeId, t: Atom) -> bool {
        n != NO_NODE && self.doc.element(n).map_or(false, |e| e.tag == t && e.ns == NS_HTML)
    }

    fn cur_is(&self, t: Atom) -> bool {
        self.is(self.current(), t)
    }

    fn is_html(&self, n: NodeId) -> bool {
        self.doc.element(n).map_or(false, |e| e.ns == NS_HTML)
    }

    fn special(&self, n: NodeId) -> bool {
        match self.doc.element(n) {
            Some(e) if e.ns == NS_HTML => is_special_html(e.tag),
            Some(_) => foreign::is_scope_boundary(&self.doc, n) || {
                let e = self.doc.element(n).unwrap();
                e.ns == NS_MATHML && e.tag.as_str() == "annotation-xml"
            },
            None => false,
        }
    }

    fn count(&mut self, n: NodeId, delta: i32) {
        let i = n as usize;
        if i >= self.on_stack.len() {
            self.on_stack.resize(i + 1, false);
        }
        self.on_stack[i] = delta > 0;
        if let Some(e) = self.doc.element(n) {
            // an element in no / an unknown namespace counts under its name (`/x` -> `x`)
            let key = if e.ns == NS_OTHER { Atom::new(e.tag.as_str().trim_start_matches('/')) } else { e.tag };
            let c = self.open_tags.entry(key).or_insert(0);
            *c = (*c as i32 + delta).max(0) as u32;
            if e.ns == NS_HTML {
                if e.tag == a::P {
                    self.open_p = (self.open_p as i32 + delta) as u32;
                } else if e.tag == a::TEMPLATE {
                    self.open_template = (self.open_template as i32 + delta) as u32;
                }
            }
        }
    }

    fn push_open(&mut self, n: NodeId) {
        self.count(n, 1);
        self.open.push(n);
    }

    /// Pop the current node. The root (`<html>`, `open[0]`) is never popped: every insertion
    /// needs a parent, whatever hostile markup did to the stack.
    fn pop(&mut self) -> NodeId {
        super::work::tick(1);
        if self.open.len() <= 1 {
            return NO_NODE;
        }
        let Some(n) = self.open.pop() else { return NO_NODE };
        self.count(n, -1);
        let depth = self.open.len() as u32;
        while self.overflow.last().map_or(false, |&(_, d)| d > depth) {
            self.overflow_pop();
        }
        n
    }

    /// True if an element with tag `t` (any namespace) is on the stack.
    fn tag_open(&self, t: Atom) -> bool {
        self.open_tags.get(&t).map_or(false, |&c| c > 0)
    }

    fn overflow_pop(&mut self) {
        if let Some((t, _)) = self.overflow.pop() {
            if let Some(c) = self.overflow_tags.get_mut(&t) {
                *c = c.saturating_sub(1);
            }
        }
    }

    /// End an overflow element named `name` (and those created inside it); false if none.
    fn overflow_end(&mut self, name: Atom) -> bool {
        if self.overflow_tags.get(&name).map_or(true, |&c| c == 0) {
            return false;
        }
        super::work::tick(self.overflow.len());
        let Some(i) = self.overflow.iter().rposition(|&(n, _)| n == name) else { return false };
        while self.overflow.len() > i {
            self.overflow_pop();
        }
        true
    }

    fn remove_open(&mut self, n: NodeId) {
        super::work::tick(self.open.len());
        if let Some(i) = self.open.iter().rposition(|&x| x == n) {
            if i + 1 == self.open.len() {
                self.pop();
            } else {
                self.count(n, -1);
                self.open.remove(i);
            }
        }
    }

    fn template_open(&self) -> bool {
        self.open_template > 0
    }

    /// Pop until an HTML element with tag `t` has been popped.
    fn pop_until(&mut self, t: Atom) {
        while self.open.len() > 1 {
            let n = self.pop();
            if self.is(n, t) {
                break;
            }
        }
    }

    fn pop_until_any(&mut self, ts: &[Atom]) {
        while self.open.len() > 1 {
            let n = self.pop();
            if ts.iter().any(|&t| self.is(n, t)) {
                break;
            }
        }
    }

    fn pop_until_node(&mut self, node: NodeId) {
        while self.open.len() > 1 {
            if self.pop() == node {
                break;
            }
        }
    }

    fn in_scope_any(&self, targets: &[Atom], scope: Scope) -> bool {
        if !targets.iter().any(|&t| self.tag_open(t)) {
            return false;
        }
        super::work::tick(self.open.len());
        for &n in self.open.iter().rev() {
            let Some(e) = self.doc.element(n) else { continue };
            if e.ns == NS_HTML && targets.contains(&e.tag) {
                return true;
            }
            let boundary = if e.ns == NS_HTML {
                let t = e.tag;
                match scope {
                    Scope::Table => matches!(t, a::HTML | a::TABLE | a::TEMPLATE),
                    Scope::Select => !matches!(t, a::OPTGROUP | a::OPTION),
                    _ => {
                        matches!(t, a::APPLET | a::CAPTION | a::HTML | a::TABLE | a::TD | a::TH | a::MARQUEE | a::OBJECT | a::TEMPLATE)
                            || (scope == Scope::ListItem && matches!(t, a::OL | a::UL))
                            || (scope == Scope::Button && t == a::BUTTON)
                    }
                }
            } else {
                match scope {
                    Scope::Table => false,
                    Scope::Select => true,
                    _ => foreign::is_scope_boundary(&self.doc, n),
                }
            };
            if boundary {
                return false;
            }
        }
        false
    }

    fn in_scope(&self, t: Atom, scope: Scope) -> bool {
        if t == a::P && self.open_p == 0 {
            return false;
        }
        self.in_scope_any(&[t], scope)
    }

    fn node_in_scope(&self, node: NodeId) -> bool {
        if !self.is_open(node) {
            return false;
        }
        super::work::tick(self.open.len());
        for &n in self.open.iter().rev() {
            if n == node {
                return true;
            }
            let boundary = match self.doc.element(n) {
                Some(e) if e.ns == NS_HTML => {
                    matches!(e.tag, a::APPLET | a::CAPTION | a::HTML | a::TABLE | a::TD | a::TH | a::MARQUEE | a::OBJECT | a::TEMPLATE)
                }
                Some(_) => foreign::is_scope_boundary(&self.doc, n),
                None => false,
            };
            if boundary {
                return false;
            }
        }
        false
    }

    fn generate_implied(&mut self, except: Atom) {
        loop {
            let c = self.current();
            match self.doc.element(c) {
                Some(e) if e.ns == NS_HTML && e.tag != except && implied_end(e.tag) => {
                    self.pop();
                }
                _ => break,
            }
        }
    }

    fn generate_implied_thorough(&mut self) {
        loop {
            let c = self.current();
            match self.doc.element(c) {
                Some(e) if e.ns == NS_HTML && implied_end_thorough(e.tag) => {
                    self.pop();
                }
                _ => break,
            }
        }
    }

    fn close_p(&mut self) {
        if self.in_scope(a::P, Scope::Button) {
            self.generate_implied(a::P);
            self.pop_until(a::P);
        }
    }

    fn clear_to_ctx(&mut self, set: &[Atom]) {
        while let Some(&n) = self.open.last() {
            if self.open.len() <= 1 || self.is(n, a::HTML) || set.iter().any(|&t| self.is(n, t)) {
                break;
            }
            self.pop();
        }
    }

    // ───────────────────────────── inserting ─────────────────────────────

    /// The appropriate place for inserting a node: (parent, before).
    fn place(&self, target: NodeId) -> (NodeId, NodeId) {
        let target = if target == NO_NODE { self.current() } else { target };
        let (parent, before) = if self.foster
            && self.doc.element(target).map_or(false, |e| e.ns == NS_HTML && matches!(e.tag, a::TABLE | a::TBODY | a::TFOOT | a::THEAD | a::TR))
        {
            super::work::tick(2 * self.open.len());
            let last_template = self.open.iter().rposition(|&n| self.is(n, a::TEMPLATE));
            let last_table = self.open.iter().rposition(|&n| self.is(n, a::TABLE));
            match (last_template, last_table) {
                (Some(tp), lt) if lt.map_or(true, |t| tp > t) => (self.open[tp], NO_NODE),
                (_, None) => (self.open[0], NO_NODE),
                (_, Some(t)) => {
                    let table = self.open[t];
                    let p = self.doc.parent(table);
                    if p != NO_NODE {
                        (p, table)
                    } else {
                        (self.open[t.saturating_sub(1)], NO_NODE)
                    }
                }
            }
        } else {
            (target, NO_NODE)
        };
        // children of a template go into its content
        if self.is(parent, a::TEMPLATE) {
            (self.doc.content_or_self(parent), NO_NODE)
        } else {
            (parent, before)
        }
    }

    fn create(&mut self, name: Atom, attrs: Vec<(Atom, String)>, ns: u8) -> NodeId {
        super::work::tick(1 + attrs.len());
        if ns == NS_OTHER {
            // a foreign element in the context's no / unknown namespace (a fragment parsed for
            // `createElementNS(null, ..)`): inert, like the context (`dom/names.rs`)
            let uri = self.doc.ns_uri(self.adjusted_current()).map(str::to_owned);
            let n = self.doc.create_element_ns(NS_OTHER, uri.as_deref(), None, name.as_str());
            if let Some(el) = self.doc.element_mut(n) {
                for (k, v) in attrs {
                    if !el.has_attr(k) {
                        el.set_attr(k, &v);
                    }
                }
            }
            return n;
        }
        let n = self.doc.create_element(name, attrs);
        if ns != NS_HTML {
            self.doc.set_ns(n, ns);
        } else if name == a::TEMPLATE {
            self.doc.ensure_template_content(n);
        }
        n
    }

    /// Insert an element at the appropriate place and push it (unless the stack is at the
    /// cap and it is not a raw-text element the tokenizer is reading).
    fn insert_ns(&mut self, name: Atom, attrs: Vec<(Atom, String)>, ns: u8) -> NodeId {
        let (parent, before) = self.place(NO_NODE);
        let n = self.create(name, attrs, ns);
        if parent == NO_NODE {
            return n; // nowhere to put it (cannot happen with the root kept): dropped
        }
        self.doc.insert_before(parent, n, before);
        let leaf = ns == NS_HTML && self.tok.raw_element() == name;
        if self.open.len() >= MAX_DEPTH && !leaf {
            self.overflow_push(name);
        } else {
            self.push_open(n);
        }
        n
    }

    fn insert(&mut self, name: Atom, attrs: Vec<(Atom, String)>) -> NodeId {
        self.insert_ns(name, attrs, NS_HTML)
    }

    /// Insert an HTML element and switch to `mode`, but only if the element was really opened
    /// (at the depth cap it is created flat instead, and the mode must not claim otherwise).
    /// Returns whether it was opened.
    fn insert_mode(&mut self, name: Atom, attrs: Vec<(Atom, String)>, mode: Mode) -> bool {
        let n = self.insert(name, attrs);
        let opened = self.current() == n;
        if opened {
            self.mode = mode;
        }
        opened
    }

    /// Insert an element and pop it again at once (void elements, self-closing foreign tags).
    fn insert_void(&mut self, name: Atom, attrs: Vec<(Atom, String)>, ns: u8) {
        let (parent, before) = self.place(NO_NODE);
        let n = self.create(name, attrs, ns);
        if parent != NO_NODE {
            self.doc.insert_before(parent, n, before);
        }
    }

    fn insert_chars(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let (parent, before) = self.place(NO_NODE);
        if parent == DOCUMENT_NODE || parent == NO_NODE {
            return;
        }
        let prev = if before == NO_NODE { self.doc.node(parent).last_child } else { self.doc.node(before).prev };
        if prev != NO_NODE && self.doc.append_to_text(prev, s) {
            return;
        }
        let n = self.doc.create_text(s.to_owned());
        self.doc.insert_before(parent, n, before);
    }

    fn insert_comment(&mut self, text: String, parent: NodeId) {
        let n = self.doc.create_comment(text);
        let (p, before) = if parent == NO_NODE { self.place(NO_NODE) } else { (parent, NO_NODE) };
        let p = if self.is(p, a::TEMPLATE) { self.doc.content_or_self(p) } else { p };
        if p != NO_NODE {
            self.doc.insert_before(p, n, before);
        }
    }

    fn merge_attrs(&mut self, node: NodeId, attrs: Vec<(Atom, String)>) {
        if node == NO_NODE {
            return;
        }
        if let Some(el) = self.doc.element_mut(node) {
            for (name, value) in attrs {
                if !el.has_attr(name) {
                    el.set_attr(name, &value);
                }
            }
        }
    }

    // ───────────────────────────── the depth cap ─────────────────────────────

    fn overflow_push(&mut self, name: Atom) {
        while let Some(&(top, _)) = self.overflow.last() {
            let ends = match name {
                a::LI => top == a::LI || top == a::P,
                a::DD | a::DT => matches!(top, a::DD | a::DT | a::P),
                a::OPTION | a::OPTGROUP => top == a::OPTION,
                _ if block_start(name) || is_heading(name) || matches!(name, a::PRE | a::LISTING | a::TABLE | a::HR | a::FORM) => top == a::P,
                _ => false,
            };
            if !ends {
                break;
            }
            self.overflow_pop();
        }
        if self.overflow.len() < MAX_OVERFLOW {
            self.overflow.push((name, self.open.len() as u32));
            *self.overflow_tags.entry(name).or_insert(0) += 1;
        }
    }

    /// A start tag at the cap: created flat inside the element at the cap, with no mode change
    /// (raw-text elements still open, so their text stays text).
    fn cap_start(&mut self, name: Atom, attrs: Vec<(Atom, String)>, html_rules: bool) {
        let cur = self.current();
        let ns = if html_rules && (name == a::SVG || name == a::MATH) {
            foreign::ns_for_root(name)
        } else if html_rules || cur == NO_NODE {
            NS_HTML
        } else {
            self.doc.ns(cur)
        };
        let void = ns == NS_HTML
            && matches!(name, a::AREA | a::BASE | a::BR | a::COL | a::EMBED | a::HR | a::IMG | a::INPUT | a::LINK | a::META | a::PARAM | a::SOURCE | a::TRACK | a::WBR);
        if !html_rules || ns != NS_HTML {
            self.tok.cancel_raw();
        }
        if void {
            self.insert_void(name, attrs, ns);
            return;
        }
        let saved = self.foster;
        self.foster = false;
        let raw = ns == NS_HTML && self.tok.raw_element() == name;
        self.insert_ns(name, attrs, ns);
        self.foster = saved;
        if raw {
            self.orig = self.mode;
            self.mode = Mode::Text;
        }
    }

    // ───────────────────────────── formatting elements ─────────────────────────────

    fn push_marker(&mut self) {
        self.fmt.push(Fmt { node: NO_NODE });
    }

    fn clear_to_marker(&mut self) {
        while let Some(e) = self.fmt.pop() {
            if e.node == NO_NODE {
                break;
            }
        }
    }

    fn same_element(&self, x: NodeId, y: NodeId) -> bool {
        let (Some(p), Some(q)) = (self.doc.element(x), self.doc.element(y)) else { return false };
        p.tag == q.tag
            && p.ns == q.ns
            && p.attrs.len() == q.attrs.len()
            && p.attrs.iter().all(|at| q.attr(at.name) == Some(&*at.value))
    }

    fn push_fmt(&mut self, node: NodeId) {
        if self.current() != node {
            return; // not opened (past the cap)
        }
        // Noah's Ark: at most three identical entries after the last marker
        let mut same = 0;
        let mut earliest = None;
        let mut since_marker = 0;
        super::work::tick(self.fmt.len());
        for (i, e) in self.fmt.iter().enumerate().rev() {
            if e.node == NO_NODE {
                break;
            }
            since_marker += 1;
            if self.same_element(e.node, node) {
                same += 1;
                earliest = Some(i);
            }
        }
        if same >= 3 {
            if let Some(i) = earliest {
                self.fmt.remove(i);
                since_marker -= 1;
            }
        }
        if since_marker >= MAX_FMT {
            let first = self.fmt.len() - since_marker;
            self.fmt.remove(first);
        }
        self.fmt.push(Fmt { node });
    }

    fn fmt_index(&self, node: NodeId) -> Option<usize> {
        super::work::tick(self.fmt.len());
        self.fmt.iter().rposition(|e| e.node == node)
    }

    fn is_open(&self, node: NodeId) -> bool {
        self.on_stack.get(node as usize).copied().unwrap_or(false)
    }

    fn reconstruct(&mut self) {
        if self.open.len() >= MAX_DEPTH {
            return;
        }
        let Some(last) = self.fmt.last() else { return };
        super::work::tick(1);
        if last.node == NO_NODE || self.is_open(last.node) {
            return;
        }
        super::work::tick(self.fmt.len());
        let mut i = self.fmt.len() - 1;
        while i > 0 {
            let e = self.fmt[i - 1];
            if e.node == NO_NODE || self.is_open(e.node) {
                break;
            }
            i -= 1;
        }
        for j in i..self.fmt.len() {
            if self.clones_left == 0 || self.open.len() >= MAX_DEPTH {
                return;
            }
            self.clones_left -= 1;
            let old = self.fmt[j].node;
            let (tag, ns, attrs) = match self.doc.element(old) {
                Some(e) => (e.tag, e.ns, e.attrs.iter().map(|x| (x.name, x.value.to_string())).collect::<Vec<_>>()),
                None => continue,
            };
            let n = self.insert_ns(tag, attrs, ns);
            self.fmt[j].node = n;
        }
    }

    /// The adoption agency algorithm for the end tag (or implied end) `subject`. Returns false
    /// when the "any other end tag" steps should run instead.
    fn adoption(&mut self, subject: Atom) -> bool {
        let cur = self.current();
        if self.is(cur, subject) && self.fmt_index(cur).is_none() {
            self.pop();
            return true;
        }
        for _outer in 0..8 {
            super::work::tick(self.fmt.len() + 3 * self.open.len());
            // the formatting element: last entry after the last marker with this tag
            let mut fe_idx = None;
            for (i, e) in self.fmt.iter().enumerate().rev() {
                if e.node == NO_NODE {
                    break;
                }
                if self.is(e.node, subject) {
                    fe_idx = Some(i);
                    break;
                }
            }
            let Some(fe_i) = fe_idx else { return false };
            let fe = self.fmt[fe_i].node;
            let Some(fe_s) = self.open.iter().rposition(|&n| n == fe) else {
                self.fmt.remove(fe_i);
                return true;
            };
            if !self.node_in_scope(fe) {
                return true;
            }
            if self.clones_left < 4 {
                // out of copies (hostile markup): close the formatting element like any other
                self.pop_until_node(fe);
                if let Some(i) = self.fmt_index(fe) {
                    self.fmt.remove(i);
                }
                return true;
            }
            // the furthest block: the topmost special element below the formatting element
            let fb_s = (fe_s + 1..self.open.len()).find(|&i| self.special(self.open[i]));
            let Some(fb_s) = fb_s else {
                self.pop_until_node(fe);
                if let Some(i) = self.fmt_index(fe) {
                    self.fmt.remove(i);
                }
                return true;
            };
            let fb = self.open[fb_s];
            let common = self.open[fe_s - 1];
            let mut bookmark = fe_i;
            let mut node_s = fb_s;
            let mut last = fb;
            let mut inner = 0;
            loop {
                inner += 1;
                node_s -= 1;
                let node = self.open[node_s];
                if node == fe {
                    break;
                }
                let mut fi = self.fmt_index(node);
                if inner > 3 {
                    if let Some(i) = fi {
                        self.fmt.remove(i);
                        if i < bookmark {
                            bookmark -= 1;
                        }
                        fi = None;
                    }
                }
                let Some(fi) = fi else {
                    self.count(node, -1);
                    self.open.remove(node_s);
                    continue;
                };
                let (tag, ns, attrs) = {
                    let e = self.doc.element(node).unwrap();
                    (e.tag, e.ns, e.attrs.iter().map(|x| (x.name, x.value.to_string())).collect::<Vec<_>>())
                };
                let new = self.create(tag, attrs, ns);
                self.clones_left = self.clones_left.saturating_sub(1);
                self.fmt[fi].node = new;
                self.count(node, -1);
                self.open[node_s] = new;
                self.count(new, 1);
                if last == fb {
                    bookmark = fi + 1;
                }
                self.doc.append_child(new, last);
                last = new;
            }
            // insert `last` at the appropriate place with `common` as the override target
            self.doc.detach(last);
            let (p, before) = self.place(common);
            self.doc.insert_before(p, last, before);
            let (tag, ns, attrs) = {
                let e = self.doc.element(fe).unwrap();
                (e.tag, e.ns, e.attrs.iter().map(|x| (x.name, x.value.to_string())).collect::<Vec<_>>())
            };
            let new = self.create(tag, attrs, ns);
            self.clones_left = self.clones_left.saturating_sub(1);
            while let Some(c) = Some(self.doc.node(fb).first_child).filter(|&c| c != NO_NODE) {
                self.doc.append_child(new, c);
            }
            self.doc.append_child(fb, new);
            if let Some(i) = self.fmt_index(fe) {
                self.fmt.remove(i);
                if i < bookmark {
                    bookmark -= 1;
                }
            }
            let bookmark = bookmark.min(self.fmt.len());
            self.fmt.insert(bookmark, Fmt { node: new });
            self.remove_open(fe);
            let fb_now = self.open.iter().rposition(|&n| n == fb).unwrap_or(self.open.len() - 1);
            self.open.insert(fb_now + 1, new);
            self.count(new, 1);
        }
        true
    }

    /// Body's "any other end tag".
    fn any_other_end(&mut self, name: Atom) {
        if !self.tag_open(name) {
            return;
        }
        super::work::tick(self.open.len());
        for i in (0..self.open.len()).rev() {
            let n = self.open[i];
            if self.is(n, name) {
                self.generate_implied(name);
                while self.open.len() > i.max(1) {
                    self.pop();
                }
                return;
            }
            if self.special(n) {
                return;
            }
        }
    }

    // ───────────────────────────── modes ─────────────────────────────

    fn reset_mode(&mut self) {
        super::work::tick(self.open.len());
        for i in (0..self.open.len()).rev() {
            let last = i == 0;
            let node = if last && self.context != NO_NODE { self.context } else { self.open[i] };
            let Some(e) = self.doc.element(node) else { continue };
            if e.ns != NS_HTML {
                if last {
                    self.mode = Mode::InBody;
                    return;
                }
                continue;
            }
            self.mode = match e.tag {
                a::SELECT => {
                    if !last {
                        for j in (0..i).rev() {
                            let anc = self.open[j];
                            if self.is(anc, a::TEMPLATE) {
                                break;
                            }
                            if self.is(anc, a::TABLE) {
                                self.mode = Mode::InSelectInTable;
                                return;
                            }
                        }
                    }
                    Mode::InSelect
                }
                a::TD | a::TH if !last => Mode::InCell,
                a::TR => Mode::InRow,
                a::TBODY | a::THEAD | a::TFOOT => Mode::InTableBody,
                a::CAPTION => Mode::InCaption,
                a::COLGROUP => Mode::InColumnGroup,
                a::TABLE => Mode::InTable,
                a::TEMPLATE => *self.template_modes.last().unwrap_or(&Mode::InBody),
                a::HEAD if !last => Mode::InHead,
                a::BODY => Mode::InBody,
                a::FRAMESET => Mode::InFrameset,
                a::HTML => {
                    if self.head == NO_NODE {
                        Mode::BeforeHead
                    } else {
                        Mode::AfterHead
                    }
                }
                _ if last => Mode::InBody,
                _ => continue,
            };
            return;
        }
        self.mode = Mode::InBody;
    }

    fn process(&mut self, mut t: T) {
        // a hard bound on reprocessing (each mode change is finite; this only guards mistakes)
        for _ in 0..64 {
            let step = if self.use_html_rules(&t) { self.html(&mut t, self.mode) } else { self.foreign_content(&mut t) };
            if let Done = step {
                return;
            }
        }
    }

    /// The tree construction dispatcher.
    fn use_html_rules(&self, t: &T) -> bool {
        let n = self.adjusted_current();
        if n == NO_NODE || matches!(t, T::Eof) {
            return true;
        }
        let Some(e) = self.doc.element(n) else { return true };
        if e.ns == NS_HTML {
            return true;
        }
        let start = |t: &T| matches!(t, T::Start { .. });
        if foreign::is_mathml_text_ip(&self.doc, n) {
            match t {
                T::Start { name, .. } if !matches!(name.as_str(), "mglyph" | "malignmark") => return true,
                T::Chars(_) => return true,
                _ => {}
            }
        }
        if e.ns == NS_MATHML && e.tag.as_str() == "annotation-xml" {
            if let T::Start { name, .. } = t {
                if *name == a::SVG {
                    return true;
                }
            }
        }
        foreign::is_html_ip(&self.doc, n) && (start(t) || matches!(t, T::Chars(_)))
    }

    fn html(&mut self, t: &mut T, mode: Mode) -> Step {
        // the depth cap: start tags past it are created flat, end tags matching one of them end it
        if self.open.len() >= MAX_DEPTH && mode != Mode::Text {
            if let T::Start { name, attrs, .. } = t {
                if !matches!(*name, a::HTML | a::BODY | a::HEAD | a::FRAMESET) {
                    let (name, attrs) = (*name, std::mem::take(attrs));
                    self.cap_start(name, attrs, true);
                    return Done;
                }
            }
        }
        if let T::End(name) = t {
            if self.overflow_end(*name) {
                return Done;
            }
        }
        match mode {
            Mode::Initial => self.initial(t),
            Mode::BeforeHtml => self.before_html(t),
            Mode::BeforeHead => self.before_head(t),
            Mode::InHead => self.in_head(t),
            Mode::InHeadNoscript => self.in_head_noscript(t),
            Mode::AfterHead => self.after_head(t),
            Mode::InBody => self.in_body(t),
            Mode::Text => self.text(t),
            Mode::InTable => self.in_table(t),
            Mode::InTableText => self.in_table_text(t),
            Mode::InCaption => self.in_caption(t),
            Mode::InColumnGroup => self.in_column_group(t),
            Mode::InTableBody => self.in_table_body(t),
            Mode::InRow => self.in_row(t),
            Mode::InCell => self.in_cell(t),
            Mode::InSelect => self.in_select(t),
            Mode::InSelectInTable => self.in_select_in_table(t),
            Mode::InTemplate => self.in_template(t),
            Mode::AfterBody => self.after_body(t),
            Mode::InFrameset => self.in_frameset(t),
            Mode::AfterFrameset => self.after_frameset(t),
            Mode::AfterAfterBody => self.after_after_body(t),
            Mode::AfterAfterFrameset => self.after_after_frameset(t),
        }
    }

    /// Handle the leading whitespace of a character token with `f`; returns true when
    /// non-whitespace characters remain in `t` (for the mode's "anything else").
    fn leading_ws(&mut self, t: &mut T, insert: bool) -> bool {
        if let T::Chars(s) = t {
            let (ws, rest) = split_ws(s);
            if !ws.is_empty() && insert {
                let ws = ws.to_owned();
                self.insert_chars(&ws);
            }
            let rest = rest.to_owned();
            *s = rest;
            return !s.is_empty();
        }
        false
    }

    fn initial(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(_) => {
                if !self.leading_ws(t, false) {
                    return Done;
                }
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, DOCUMENT_NODE);
                return Done;
            }
            T::Doctype => {
                let d = self.doc.create_doctype();
                self.doc.append_child(DOCUMENT_NODE, d);
                self.seen_doctype = true;
                self.doc.quirks = false;
                self.mode = Mode::BeforeHtml;
                return Done;
            }
            _ => {}
        }
        self.doc.quirks = !self.seen_doctype;
        self.mode = Mode::BeforeHtml;
        Again
    }

    fn before_html(&mut self, t: &mut T) -> Step {
        match t {
            T::Doctype => return Done,
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, DOCUMENT_NODE);
                return Done;
            }
            T::Chars(_) => {
                if !self.leading_ws(t, false) {
                    return Done;
                }
            }
            T::Start { name: a::HTML, attrs, .. } => {
                let attrs = std::mem::take(attrs);
                let h = self.create(a::HTML, attrs, NS_HTML);
                self.doc.append_child(DOCUMENT_NODE, h);
                self.push_open(h);
                self.mode = Mode::BeforeHead;
                return Done;
            }
            T::End(n) if !matches!(*n, a::HEAD | a::BODY | a::HTML | a::BR) => return Done,
            _ => {}
        }
        let h = self.create(a::HTML, Vec::new(), NS_HTML);
        self.doc.append_child(DOCUMENT_NODE, h);
        self.push_open(h);
        self.mode = Mode::BeforeHead;
        Again
    }

    fn before_head(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(_) => {
                if !self.leading_ws(t, false) {
                    return Done;
                }
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, NO_NODE);
                return Done;
            }
            T::Doctype => return Done,
            T::Start { name: a::HTML, .. } => return self.in_body(t),
            T::Start { name: a::HEAD, attrs, .. } => {
                let attrs = std::mem::take(attrs);
                self.head = self.insert(a::HEAD, attrs);
                self.mode = Mode::InHead;
                return Done;
            }
            T::End(n) if !matches!(*n, a::HEAD | a::BODY | a::HTML | a::BR) => return Done,
            _ => {}
        }
        self.head = self.insert(a::HEAD, Vec::new());
        self.mode = Mode::InHead;
        Again
    }

    /// Insert a raw-text / RCDATA element (the tokenizer switched itself) and enter Text.
    fn raw_text(&mut self, name: Atom, attrs: Vec<(Atom, String)>) {
        self.insert(name, attrs);
        self.orig = self.mode;
        self.mode = Mode::Text;
    }

    fn in_head(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(_) => {
                if !self.leading_ws(t, true) {
                    return Done;
                }
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, NO_NODE);
                return Done;
            }
            T::Doctype => return Done,
            T::Start { name, attrs, .. } => {
                let name = *name;
                match name.as_str() {
                    "html" => return self.in_body(t),
                    "base" | "basefont" | "bgsound" | "link" | "meta" => {
                        let attrs = std::mem::take(attrs);
                        self.insert_void(name, attrs, NS_HTML);
                        return Done;
                    }
                    "title" => {
                        let attrs = std::mem::take(attrs);
                        self.raw_text(name, attrs);
                        return Done;
                    }
                    "noscript" if self.scripting => {
                        let attrs = std::mem::take(attrs);
                        self.raw_text(name, attrs);
                        return Done;
                    }
                    "noframes" | "style" => {
                        let attrs = std::mem::take(attrs);
                        self.raw_text(name, attrs);
                        return Done;
                    }
                    "noscript" => {
                        let attrs = std::mem::take(attrs);
                        self.insert_mode(name, attrs, Mode::InHeadNoscript);
                        return Done;
                    }
                    "script" => {
                        let attrs = std::mem::take(attrs);
                        self.raw_text(name, attrs);
                        return Done;
                    }
                    "template" => {
                        let attrs = std::mem::take(attrs);
                        self.frameset_ok = false;
                        if self.insert_mode(name, attrs, Mode::InTemplate) {
                            self.push_marker();
                            self.template_modes.push(Mode::InTemplate);
                        }
                        return Done;
                    }
                    "head" => return Done,
                    _ => {}
                }
            }
            T::End(n) => match *n {
                a::HEAD => {
                    self.pop();
                    self.mode = Mode::AfterHead;
                    return Done;
                }
                a::BODY | a::HTML | a::BR => {}
                a::TEMPLATE => {
                    if self.template_open() {
                        self.generate_implied_thorough();
                        self.pop_until(a::TEMPLATE);
                        self.clear_to_marker();
                        self.template_modes.pop();
                        self.reset_mode();
                    }
                    return Done;
                }
                _ => return Done,
            },
            T::Eof => {}
        }
        self.pop();
        self.mode = Mode::AfterHead;
        Again
    }

    fn in_head_noscript(&mut self, t: &mut T) -> Step {
        match t {
            T::Doctype => return Done,
            T::Start { name: a::HTML, .. } => return self.in_body(t),
            T::End(a::NOSCRIPT) => {
                self.pop();
                self.mode = Mode::InHead;
                return Done;
            }
            T::Chars(s) if all_ws(s) => return self.in_head(t),
            T::Chars(_) => {
                if let T::Chars(s) = t {
                    let (ws, _) = split_ws(s);
                    if !ws.is_empty() {
                        let ws = ws.to_owned();
                        self.insert_chars(&ws);
                    }
                }
                self.leading_ws(t, false);
            }
            T::Comment(_) => return self.in_head(t),
            T::Start { name, .. } => match name.as_str() {
                "basefont" | "bgsound" | "link" | "meta" | "noframes" | "style" => return self.in_head(t),
                "head" | "noscript" => return Done,
                _ => {}
            },
            T::End(n) if *n != a::BR => return Done,
            _ => {}
        }
        self.pop();
        self.mode = Mode::InHead;
        Again
    }

    fn after_head(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(_) => {
                if !self.leading_ws(t, true) {
                    return Done;
                }
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, NO_NODE);
                return Done;
            }
            T::Doctype => return Done,
            T::Start { name, attrs, .. } => match name.as_str() {
                "html" => return self.in_body(t),
                "body" => {
                    let attrs = std::mem::take(attrs);
                    self.frameset_ok = false;
                    self.insert_mode(a::BODY, attrs, Mode::InBody);
                    return Done;
                }
                "frameset" => {
                    let attrs = std::mem::take(attrs);
                    self.insert_mode(a::FRAMESET, attrs, Mode::InFrameset);
                    return Done;
                }
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template" | "title" => {
                    let head = self.head;
                    if head != NO_NODE {
                        self.push_open(head);
                    }
                    let r = self.in_head(t);
                    if head != NO_NODE {
                        self.remove_open(head);
                    }
                    return r;
                }
                "head" => return Done,
                _ => {}
            },
            T::End(n) => match *n {
                a::TEMPLATE => return self.in_head(t),
                a::BODY | a::HTML | a::BR => {}
                _ => return Done,
            },
            T::Eof => {}
        }
        self.insert(a::BODY, Vec::new());
        self.mode = Mode::InBody;
        Again
    }

    fn text(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(s) => {
                let s = std::mem::take(s);
                self.insert_chars(&s);
                Done
            }
            T::Eof => {
                self.pop();
                self.mode = self.orig;
                Again
            }
            T::End(_) => {
                self.pop();
                self.mode = self.orig;
                Done
            }
            _ => Done,
        }
    }

    fn in_body(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(s) => {
                let mut s = std::mem::take(s);
                if s.contains('\0') {
                    s.retain(|c| c != '\0');
                }
                if s.is_empty() {
                    return Done;
                }
                self.reconstruct();
                self.insert_chars(&s);
                if !all_ws(&s) {
                    self.frameset_ok = false;
                }
                Done
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, NO_NODE);
                Done
            }
            T::Doctype => Done,
            T::Eof => {
                if !self.template_modes.is_empty() {
                    return self.in_template(t);
                }
                Done
            }
            T::Start { name, attrs, self_closing } => {
                let (name, self_closing) = (*name, *self_closing);
                let attrs = std::mem::take(attrs);
                self.body_start(name, attrs, self_closing, t)
            }
            T::End(name) => {
                let name = *name;
                self.body_end(name, t)
            }
        }
    }

    fn body_start(&mut self, name: Atom, attrs: Vec<(Atom, String)>, self_closing: bool, t: &mut T) -> Step {
        match name.as_str() {
            "html" => {
                if !self.template_open() && !self.open.is_empty() {
                    let h = self.open[0];
                    self.merge_attrs(h, attrs);
                }
            }
            "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template" | "title" => {
                *t = T::Start { name, attrs, self_closing };
                return self.in_head(t);
            }
            "body" => {
                if self.open.len() > 1 && self.is(self.open[1], a::BODY) && !self.template_open() {
                    self.frameset_ok = false;
                    let b = self.open[1];
                    self.merge_attrs(b, attrs);
                }
            }
            "frameset" => {
                if self.open.len() > 1 && self.is(self.open[1], a::BODY) && self.frameset_ok {
                    let b = self.open[1];
                    self.doc.detach(b);
                    while self.open.len() > 1 {
                        self.pop();
                    }
                    self.insert_mode(name, attrs, Mode::InFrameset);
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.close_p();
                let c = self.current();
                if self.is_html(c) && is_heading(self.tag(c)) {
                    self.pop();
                }
                self.insert(name, attrs);
            }
            "pre" | "listing" => {
                self.close_p();
                self.insert(name, attrs);
                self.skip_newline = true;
                self.frameset_ok = false;
            }
            "form" => {
                if self.form != NO_NODE && !self.template_open() {
                    return Done;
                }
                self.close_p();
                let f = self.insert(name, attrs);
                if !self.template_open() {
                    self.form = f;
                }
            }
            "li" | "dd" | "dt" => {
                self.frameset_ok = false;
                let li = name == a::LI;
                super::work::tick(self.open.len());
                for i in (0..self.open.len()).rev() {
                    let n = self.open[i];
                    let hit = if li { self.is(n, a::LI) } else { self.is(n, a::DD) || self.is(n, a::DT) };
                    if hit {
                        let tag = self.tag(n);
                        self.generate_implied(tag);
                        self.pop_until(tag);
                        break;
                    }
                    if self.special(n) && !(self.is(n, a::ADDRESS) || self.is(n, a::DIV) || self.is(n, a::P)) {
                        break;
                    }
                }
                self.close_p();
                self.insert(name, attrs);
            }
            "plaintext" => {
                self.close_p();
                self.insert(name, attrs);
            }
            "button" => {
                if self.in_scope(a::BUTTON, Scope::Default) {
                    self.generate_implied(Atom::NONE);
                    self.pop_until(a::BUTTON);
                }
                self.reconstruct();
                self.insert(name, attrs);
                self.frameset_ok = false;
            }
            "a" => {
                let open_a = self.fmt.iter().rev().take_while(|e| e.node != NO_NODE).find(|e| self.is(e.node, a::A)).map(|e| e.node);
                if let Some(old) = open_a {
                    if !self.adoption(a::A) {
                        self.any_other_end(a::A);
                    }
                    if let Some(i) = self.fmt_index(old) {
                        self.fmt.remove(i);
                    }
                    self.remove_open(old);
                }
                self.reconstruct();
                let n = self.insert(name, attrs);
                self.push_fmt(n);
            }
            "b" | "big" | "code" | "em" | "font" | "i" | "s" | "small" | "strike" | "strong" | "tt" | "u" => {
                self.reconstruct();
                let n = self.insert(name, attrs);
                self.push_fmt(n);
            }
            "nobr" => {
                self.reconstruct();
                if self.in_scope(a::NOBR, Scope::Default) {
                    if !self.adoption(a::NOBR) {
                        self.any_other_end(a::NOBR);
                    }
                    self.reconstruct();
                }
                let n = self.insert(name, attrs);
                self.push_fmt(n);
            }
            "applet" | "marquee" | "object" => {
                self.reconstruct();
                let n = self.insert(name, attrs);
                if self.current() == n {
                    self.push_marker();
                }
                self.frameset_ok = false;
            }
            "table" => {
                if !self.doc.quirks {
                    self.close_p();
                }
                self.frameset_ok = false;
                self.insert_mode(name, attrs, Mode::InTable);
            }
            "area" | "br" | "embed" | "img" | "keygen" | "wbr" => {
                self.reconstruct();
                self.insert_void(name, attrs, NS_HTML);
                self.frameset_ok = false;
            }
            "input" => {
                self.reconstruct();
                let hidden = attrs.iter().any(|(n, v)| *n == a::TYPE && v.eq_ignore_ascii_case("hidden"));
                self.insert_void(name, attrs, NS_HTML);
                if !hidden {
                    self.frameset_ok = false;
                }
            }
            "param" | "source" | "track" => self.insert_void(name, attrs, NS_HTML),
            "hr" => {
                self.close_p();
                self.insert_void(name, attrs, NS_HTML);
                self.frameset_ok = false;
            }
            "image" => {
                *t = T::Start { name: a::IMG, attrs, self_closing };
                return Again;
            }
            "textarea" => {
                self.insert(name, attrs);
                self.skip_newline = true;
                self.orig = self.mode;
                self.frameset_ok = false;
                self.mode = Mode::Text;
            }
            "xmp" => {
                self.close_p();
                self.reconstruct();
                self.frameset_ok = false;
                self.raw_text(name, attrs);
            }
            "iframe" => {
                self.frameset_ok = false;
                self.raw_text(name, attrs);
            }
            "noembed" => self.raw_text(name, attrs),
            "noscript" if self.scripting => self.raw_text(name, attrs),
            "select" => {
                self.reconstruct();
                self.frameset_ok = false;
                let m = match self.mode {
                    Mode::InTable | Mode::InCaption | Mode::InTableBody | Mode::InRow | Mode::InCell => Mode::InSelectInTable,
                    _ => Mode::InSelect,
                };
                // reconstruction may have filled the stack to the cap: then the select is
                // created flat and the mode stays
                self.insert_mode(name, attrs, m);
            }
            "optgroup" | "option" => {
                if self.cur_is(a::OPTION) {
                    self.pop();
                }
                self.reconstruct();
                self.insert(name, attrs);
            }
            "rb" | "rtc" => {
                if self.in_scope(a::RUBY, Scope::Default) {
                    self.generate_implied(Atom::NONE);
                }
                self.insert(name, attrs);
            }
            "rp" | "rt" => {
                if self.in_scope(a::RUBY, Scope::Default) {
                    self.generate_implied(a::RTC);
                }
                self.insert(name, attrs);
            }
            "math" | "svg" => {
                self.reconstruct();
                let ns = foreign::ns_for_root(name);
                if self_closing {
                    self.insert_void(name, attrs, ns);
                } else {
                    self.insert_ns(name, attrs, ns);
                }
            }
            "caption" | "col" | "colgroup" | "frame" | "head" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {}
            _ if block_start(name) => {
                self.close_p();
                self.insert(name, attrs);
            }
            _ => {
                self.reconstruct();
                self.insert(name, attrs);
            }
        }
        Done
    }

    fn body_end(&mut self, name: Atom, t: &mut T) -> Step {
        match name.as_str() {
            "template" => return self.in_head(t),
            "body" | "html" => {
                if !self.in_scope(a::BODY, Scope::Default) {
                    return Done;
                }
                self.mode = Mode::AfterBody;
                return if name == a::HTML { Again } else { Done };
            }
            "form" => {
                if !self.template_open() {
                    let node = self.form;
                    self.form = NO_NODE;
                    if node == NO_NODE || !self.node_in_scope(node) {
                        return Done;
                    }
                    self.generate_implied(Atom::NONE);
                    self.remove_open(node);
                } else if self.in_scope(a::FORM, Scope::Default) {
                    self.generate_implied(Atom::NONE);
                    self.pop_until(a::FORM);
                }
            }
            "p" => {
                if !self.in_scope(a::P, Scope::Button) {
                    self.insert(a::P, Vec::new());
                }
                self.close_p();
            }
            "li" => {
                if self.in_scope(a::LI, Scope::ListItem) {
                    self.generate_implied(a::LI);
                    self.pop_until(a::LI);
                }
            }
            "dd" | "dt" => {
                if self.in_scope(name, Scope::Default) {
                    self.generate_implied(name);
                    self.pop_until(name);
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let hs = [a::H1, a::H2, a::H3, a::H4, a::H5, a::H6];
                if self.in_scope_any(&hs, Scope::Default) {
                    self.generate_implied(Atom::NONE);
                    self.pop_until_any(&hs);
                }
            }
            "a" | "b" | "big" | "code" | "em" | "font" | "i" | "nobr" | "s" | "small" | "strike" | "strong" | "tt" | "u" => {
                if !self.adoption(name) {
                    self.any_other_end(name);
                }
            }
            "applet" | "marquee" | "object" => {
                if self.in_scope(name, Scope::Default) {
                    self.generate_implied(Atom::NONE);
                    self.pop_until(name);
                    self.clear_to_marker();
                }
            }
            "br" => {
                *t = T::Start { name: a::BR, attrs: Vec::new(), self_closing: false };
                return Again;
            }
            _ if block_end(name) => {
                if self.in_scope(name, Scope::Default) {
                    self.generate_implied(Atom::NONE);
                    self.pop_until(name);
                }
            }
            _ => self.any_other_end(name),
        }
        Done
    }

    fn in_table(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(_) => {
                let c = self.current();
                if self.is_html(c) && matches!(self.tag(c), a::TABLE | a::TBODY | a::TEMPLATE | a::TFOOT | a::THEAD | a::TR) {
                    self.pending.clear();
                    self.pending_non_ws = false;
                    self.orig = self.mode;
                    self.mode = Mode::InTableText;
                    return Again;
                }
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, NO_NODE);
                return Done;
            }
            T::Doctype => return Done,
            T::Start { name, attrs, .. } => {
                let name = *name;
                match name.as_str() {
                    "caption" => {
                        self.clear_to_ctx(&[a::TABLE, a::TEMPLATE]);
                        let attrs = std::mem::take(attrs);
                        if self.insert_mode(name, attrs, Mode::InCaption) {
                            self.push_marker();
                        }
                        return Done;
                    }
                    "colgroup" => {
                        self.clear_to_ctx(&[a::TABLE, a::TEMPLATE]);
                        let attrs = std::mem::take(attrs);
                        self.insert_mode(name, attrs, Mode::InColumnGroup);
                        return Done;
                    }
                    "col" => {
                        self.clear_to_ctx(&[a::TABLE, a::TEMPLATE]);
                        self.insert_mode(a::COLGROUP, Vec::new(), Mode::InColumnGroup);
                        return Again;
                    }
                    "tbody" | "tfoot" | "thead" => {
                        self.clear_to_ctx(&[a::TABLE, a::TEMPLATE]);
                        let attrs = std::mem::take(attrs);
                        self.insert_mode(name, attrs, Mode::InTableBody);
                        return Done;
                    }
                    "td" | "th" | "tr" => {
                        self.clear_to_ctx(&[a::TABLE, a::TEMPLATE]);
                        self.insert_mode(a::TBODY, Vec::new(), Mode::InTableBody);
                        return Again;
                    }
                    "table" => {
                        if !self.in_scope(a::TABLE, Scope::Table) {
                            return Done;
                        }
                        self.pop_until(a::TABLE);
                        self.reset_mode();
                        return Again;
                    }
                    "style" | "script" | "template" => return self.in_head(t),
                    "input" => {
                        let hidden = attrs.iter().any(|(n, v)| *n == a::TYPE && v.eq_ignore_ascii_case("hidden"));
                        if hidden {
                            let attrs = std::mem::take(attrs);
                            self.insert_void(name, attrs, NS_HTML);
                            return Done;
                        }
                    }
                    "form" => {
                        if self.template_open() || self.form != NO_NODE {
                            return Done;
                        }
                        let attrs = std::mem::take(attrs);
                        let (parent, before) = self.place(NO_NODE);
                        let f = self.create(name, attrs, NS_HTML);
                        self.doc.insert_before(parent, f, before);
                        self.form = f;
                        return Done;
                    }
                    _ => {}
                }
            }
            T::End(n) => match n.as_str() {
                "table" => {
                    if self.in_scope(a::TABLE, Scope::Table) {
                        self.pop_until(a::TABLE);
                        self.reset_mode();
                    }
                    return Done;
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => return Done,
                "template" => return self.in_head(t),
                _ => {}
            },
            T::Eof => return self.in_body(t),
        }
        // anything else: process with body rules, foster parenting
        self.foster = true;
        let r = self.in_body(t);
        self.foster = false;
        r
    }

    fn in_table_text(&mut self, t: &mut T) -> Step {
        if let T::Chars(s) = t {
            for c in s.chars() {
                if c == '\0' {
                    continue;
                }
                if !is_ws(c) {
                    self.pending_non_ws = true;
                }
                self.pending.push(c);
            }
            return Done;
        }
        let pending = std::mem::take(&mut self.pending);
        if self.pending_non_ws {
            // misplaced text in a table is foster parented (with formatting reconstructed)
            self.foster = true;
            self.reconstruct();
            self.insert_chars(&pending);
            self.frameset_ok = false;
            self.foster = false;
        } else {
            self.insert_chars(&pending);
        }
        self.pending_non_ws = false;
        self.mode = self.orig;
        Again
    }

    fn close_caption(&mut self) -> bool {
        if !self.in_scope(a::CAPTION, Scope::Table) {
            return false;
        }
        self.generate_implied(Atom::NONE);
        self.pop_until(a::CAPTION);
        self.clear_to_marker();
        self.mode = Mode::InTable;
        true
    }

    fn in_caption(&mut self, t: &mut T) -> Step {
        match t {
            T::End(a::CAPTION) => {
                self.close_caption();
                Done
            }
            T::Start { name, .. } if matches!(name.as_str(), "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr") => {
                if self.close_caption() {
                    Again
                } else {
                    Done
                }
            }
            T::End(a::TABLE) => {
                if self.close_caption() {
                    Again
                } else {
                    Done
                }
            }
            T::End(n) if matches!(n.as_str(), "body" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr") => Done,
            _ => self.in_body(t),
        }
    }

    fn in_column_group(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(_) => {
                if !self.leading_ws(t, true) {
                    return Done;
                }
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, NO_NODE);
                return Done;
            }
            T::Doctype => return Done,
            T::Start { name: a::HTML, .. } => return self.in_body(t),
            T::Start { name: a::COL, attrs, .. } => {
                let attrs = std::mem::take(attrs);
                self.insert_void(a::COL, attrs, NS_HTML);
                return Done;
            }
            T::End(a::COLGROUP) => {
                if self.cur_is(a::COLGROUP) {
                    self.pop();
                    self.mode = Mode::InTable;
                }
                return Done;
            }
            T::End(a::COL) => return Done,
            T::Start { name: a::TEMPLATE, .. } | T::End(a::TEMPLATE) => return self.in_head(t),
            T::Eof => return self.in_body(t),
            _ => {}
        }
        if !self.cur_is(a::COLGROUP) {
            return Done;
        }
        self.pop();
        self.mode = Mode::InTable;
        Again
    }

    fn in_table_body(&mut self, t: &mut T) -> Step {
        let ctx = [a::TBODY, a::TFOOT, a::THEAD, a::TEMPLATE];
        match t {
            T::Start { name: a::TR, attrs, .. } => {
                self.clear_to_ctx(&ctx);
                let attrs = std::mem::take(attrs);
                self.insert_mode(a::TR, attrs, Mode::InRow);
                Done
            }
            T::Start { name: a::TH | a::TD, .. } => {
                self.clear_to_ctx(&ctx);
                self.insert_mode(a::TR, Vec::new(), Mode::InRow);
                Again
            }
            T::End(n) if table_section(*n) => {
                if self.in_scope(*n, Scope::Table) {
                    self.clear_to_ctx(&ctx);
                    self.pop();
                    self.mode = Mode::InTable;
                }
                Done
            }
            T::Start { name, .. } if matches!(name.as_str(), "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead") => self.leave_table_body(),
            T::End(a::TABLE) => self.leave_table_body(),
            T::End(n) if matches!(n.as_str(), "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" | "tr") => Done,
            _ => self.in_table(t),
        }
    }

    fn leave_table_body(&mut self) -> Step {
        if !self.in_scope_any(&[a::TBODY, a::THEAD, a::TFOOT], Scope::Table) {
            return Done;
        }
        self.clear_to_ctx(&[a::TBODY, a::TFOOT, a::THEAD, a::TEMPLATE]);
        self.pop();
        self.mode = Mode::InTable;
        Again
    }

    fn leave_row(&mut self) -> bool {
        if !self.in_scope(a::TR, Scope::Table) {
            return false;
        }
        self.clear_to_ctx(&[a::TR, a::TEMPLATE]);
        self.pop();
        self.mode = Mode::InTableBody;
        true
    }

    fn in_row(&mut self, t: &mut T) -> Step {
        match t {
            T::Start { name: name @ (a::TH | a::TD), attrs, .. } => {
                let name = *name;
                self.clear_to_ctx(&[a::TR, a::TEMPLATE]);
                let attrs = std::mem::take(attrs);
                if self.insert_mode(name, attrs, Mode::InCell) {
                    self.push_marker();
                }
                Done
            }
            T::End(a::TR) => {
                self.leave_row();
                Done
            }
            T::Start { name, .. } if matches!(name.as_str(), "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr") => {
                if self.leave_row() {
                    Again
                } else {
                    Done
                }
            }
            T::End(a::TABLE) => {
                if self.leave_row() {
                    Again
                } else {
                    Done
                }
            }
            T::End(n) if table_section(*n) => {
                if !self.in_scope(*n, Scope::Table) {
                    return Done;
                }
                if self.leave_row() {
                    Again
                } else {
                    Done
                }
            }
            T::End(n) if matches!(n.as_str(), "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th") => Done,
            _ => self.in_table(t),
        }
    }

    fn close_cell(&mut self) {
        self.generate_implied(Atom::NONE);
        self.pop_until_any(&[a::TD, a::TH]);
        self.clear_to_marker();
        self.mode = Mode::InRow;
    }

    fn in_cell(&mut self, t: &mut T) -> Step {
        match t {
            T::End(n @ (a::TD | a::TH)) => {
                let n = *n;
                if self.in_scope(n, Scope::Table) {
                    self.generate_implied(Atom::NONE);
                    self.pop_until(n);
                    self.clear_to_marker();
                    self.mode = Mode::InRow;
                }
                Done
            }
            T::Start { name, .. } if matches!(name.as_str(), "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr") => {
                if !self.in_scope_any(&[a::TD, a::TH], Scope::Table) {
                    return Done;
                }
                self.close_cell();
                Again
            }
            T::End(n) if matches!(n.as_str(), "body" | "caption" | "col" | "colgroup" | "html") => Done,
            T::End(n) if matches!(n.as_str(), "table" | "tbody" | "tfoot" | "thead" | "tr") => {
                if !self.in_scope(*n, Scope::Table) {
                    return Done;
                }
                self.close_cell();
                Again
            }
            _ => self.in_body(t),
        }
    }

    fn in_select(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(s) => {
                let mut s = std::mem::take(s);
                s.retain(|c| c != '\0');
                self.insert_chars(&s);
                Done
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, NO_NODE);
                Done
            }
            T::Doctype => Done,
            T::Start { name, attrs, .. } => {
                let name = *name;
                match name.as_str() {
                    "html" => self.in_body(t),
                    "option" => {
                        if self.cur_is(a::OPTION) {
                            self.pop();
                        }
                        let attrs = std::mem::take(attrs);
                        self.insert(name, attrs);
                        Done
                    }
                    "optgroup" | "hr" => {
                        if self.cur_is(a::OPTION) {
                            self.pop();
                        }
                        if self.cur_is(a::OPTGROUP) {
                            self.pop();
                        }
                        let attrs = std::mem::take(attrs);
                        if name == a::HR {
                            self.insert_void(name, attrs, NS_HTML);
                        } else {
                            self.insert(name, attrs);
                        }
                        Done
                    }
                    "select" => {
                        if self.in_scope(a::SELECT, Scope::Select) {
                            self.pop_until(a::SELECT);
                            self.reset_mode();
                        }
                        Done
                    }
                    "input" | "keygen" | "textarea" => {
                        if !self.in_scope(a::SELECT, Scope::Select) {
                            return Done;
                        }
                        self.pop_until(a::SELECT);
                        self.reset_mode();
                        Again
                    }
                    "script" | "template" => self.in_head(t),
                    _ => Done,
                }
            }
            T::End(n) => match n.as_str() {
                "optgroup" => {
                    if self.cur_is(a::OPTION) && self.open.len() > 1 && self.is(self.open[self.open.len() - 2], a::OPTGROUP) {
                        self.pop();
                    }
                    if self.cur_is(a::OPTGROUP) {
                        self.pop();
                    }
                    Done
                }
                "option" => {
                    if self.cur_is(a::OPTION) {
                        self.pop();
                    }
                    Done
                }
                "select" => {
                    if self.in_scope(a::SELECT, Scope::Select) {
                        self.pop_until(a::SELECT);
                        self.reset_mode();
                    }
                    Done
                }
                "template" => self.in_head(t),
                _ => Done,
            },
            T::Eof => self.in_body(t),
        }
    }

    fn in_select_in_table(&mut self, t: &mut T) -> Step {
        let table_tag = |n: Atom| matches!(n.as_str(), "caption" | "table" | "tbody" | "tfoot" | "thead" | "tr" | "td" | "th");
        match t {
            T::Start { name, .. } if table_tag(*name) => {
                self.pop_until(a::SELECT);
                self.reset_mode();
                Again
            }
            T::End(n) if table_tag(*n) => {
                if !self.in_scope(*n, Scope::Table) {
                    return Done;
                }
                self.pop_until(a::SELECT);
                self.reset_mode();
                Again
            }
            _ => self.in_select(t),
        }
    }

    fn in_template(&mut self, t: &mut T) -> Step {
        let switch = |me: &mut Self, m: Mode| {
            me.template_modes.pop();
            me.template_modes.push(m);
            me.mode = m;
            Again
        };
        match t {
            T::Chars(_) | T::Comment(_) | T::Doctype => self.in_body(t),
            T::Start { name, .. } => match name.as_str() {
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template" | "title" => self.in_head(t),
                "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => switch(self, Mode::InTable),
                "col" => switch(self, Mode::InColumnGroup),
                "tr" => switch(self, Mode::InTableBody),
                "td" | "th" => switch(self, Mode::InRow),
                _ => switch(self, Mode::InBody),
            },
            T::End(a::TEMPLATE) => self.in_head(t),
            T::End(_) => Done,
            T::Eof => {
                if !self.template_open() {
                    return Done;
                }
                self.pop_until(a::TEMPLATE);
                self.clear_to_marker();
                self.template_modes.pop();
                self.reset_mode();
                Again
            }
        }
    }

    fn after_body(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(s) if all_ws(s) => return self.in_body(t),
            T::Chars(_) => {
                if let T::Chars(s) = t {
                    let (ws, _) = split_ws(s);
                    if !ws.is_empty() {
                        let mut w = T::Chars(ws.to_owned());
                        self.in_body(&mut w);
                    }
                }
                self.leading_ws(t, false);
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                let html = self.open.first().copied().unwrap_or(DOCUMENT_NODE);
                self.insert_comment(c, html);
                return Done;
            }
            T::Doctype => return Done,
            T::Start { name: a::HTML, .. } => return self.in_body(t),
            T::End(a::HTML) => {
                if self.context == NO_NODE {
                    self.mode = Mode::AfterAfterBody;
                }
                return Done;
            }
            T::Eof => return Done,
            _ => {}
        }
        self.mode = Mode::InBody;
        Again
    }

    fn in_frameset(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(s) => {
                let ws: String = s.chars().filter(|&c| is_ws(c)).collect();
                self.insert_chars(&ws);
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, NO_NODE);
            }
            T::Start { name: a::HTML, .. } => return self.in_body(t),
            T::Start { name: a::FRAMESET, attrs, .. } => {
                let attrs = std::mem::take(attrs);
                self.insert(a::FRAMESET, attrs);
            }
            T::End(a::FRAMESET) => {
                if self.open.len() > 1 {
                    self.pop();
                    if self.context == NO_NODE && !self.cur_is(a::FRAMESET) {
                        self.mode = Mode::AfterFrameset;
                    }
                }
            }
            T::Start { name: a::FRAME, attrs, .. } => {
                let attrs = std::mem::take(attrs);
                self.insert_void(a::FRAME, attrs, NS_HTML);
            }
            T::Start { name: a::NOFRAMES, .. } => return self.in_head(t),
            _ => {}
        }
        Done
    }

    fn after_frameset(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(s) => {
                let ws: String = s.chars().filter(|&c| is_ws(c)).collect();
                self.insert_chars(&ws);
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, NO_NODE);
            }
            T::Start { name: a::HTML, .. } => return self.in_body(t),
            T::End(a::HTML) => self.mode = Mode::AfterAfterFrameset,
            T::Start { name: a::NOFRAMES, .. } => return self.in_head(t),
            _ => {}
        }
        Done
    }

    fn after_after_body(&mut self, t: &mut T) -> Step {
        match t {
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, DOCUMENT_NODE);
                Done
            }
            T::Doctype | T::Start { name: a::HTML, .. } => self.in_body(t),
            T::Chars(s) if all_ws(s) => self.in_body(t),
            T::Chars(_) => {
                if let T::Chars(s) = t {
                    let (ws, _) = split_ws(s);
                    if !ws.is_empty() {
                        let mut w = T::Chars(ws.to_owned());
                        self.in_body(&mut w);
                    }
                }
                self.leading_ws(t, false);
                self.mode = Mode::InBody;
                Again
            }
            T::Eof => Done,
            _ => {
                self.mode = Mode::InBody;
                Again
            }
        }
    }

    fn after_after_frameset(&mut self, t: &mut T) -> Step {
        match t {
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, DOCUMENT_NODE);
                Done
            }
            T::Doctype | T::Start { name: a::HTML, .. } => self.in_body(t),
            T::Chars(s) => {
                let ws: String = s.chars().filter(|&c| is_ws(c)).collect();
                let mut w = T::Chars(ws);
                self.in_body(&mut w)
            }
            T::Start { name: a::NOFRAMES, .. } => self.in_head(t),
            _ => Done,
        }
    }

    // ───────────────────────────── foreign content ─────────────────────────────

    fn foreign_content(&mut self, t: &mut T) -> Step {
        match t {
            T::Chars(s) => {
                let mut s = std::mem::take(s);
                if s.contains('\0') {
                    s = s.replace('\0', "\u{FFFD}");
                }
                if !all_ws(&s) {
                    self.frameset_ok = false;
                }
                self.insert_chars(&s);
                Done
            }
            T::Comment(c) => {
                let c = std::mem::take(c);
                self.insert_comment(c, NO_NODE);
                Done
            }
            T::Doctype => Done,
            T::Start { name, attrs, self_closing } => {
                let name = *name;
                if self.open.len() >= MAX_DEPTH {
                    let attrs = std::mem::take(attrs);
                    self.cap_start(name, attrs, false);
                    return Done;
                }
                if foreign::breaks_out(name, attrs) {
                    self.break_out();
                    let m = self.mode;
                    return self.html(t, m);
                }
                self.tok.cancel_raw();
                let ns = self.doc.ns(self.adjusted_current());
                let attrs = std::mem::take(attrs);
                if *self_closing {
                    self.insert_void(name, attrs, ns);
                } else {
                    self.insert_ns(name, attrs, ns);
                }
                Done
            }
            T::End(name) => {
                let name = *name;
                if self.overflow_end(name) {
                    return Done;
                }
                if name == a::BR || name == a::P {
                    self.break_out();
                    let m = self.mode;
                    return self.html(t, m);
                }
                if !self.tag_open(name) && self.open.len() > 1 {
                    // nothing open has this name: the loop below would end in the HTML rules
                    let m = self.mode;
                    return self.html(t, m);
                }
                super::work::tick(self.open.len());
                let mut i = self.open.len();
                while i > 0 {
                    i -= 1;
                    let n = self.open[i];
                    if i == 0 {
                        return Done;
                    }
                    let same = self.tag(n) == name
                        || (self.doc.ns(n) == NS_OTHER && self.tag(n).as_str().strip_prefix('/') == Some(name.as_str()));
                    if same && !self.is_html(n) {
                        while self.open.len() > i {
                            self.pop();
                        }
                        return Done;
                    }
                    let prev = self.open[i - 1];
                    if self.is_html(prev) {
                        let m = self.mode;
                        return self.html(t, m);
                    }
                }
                Done
            }
            T::Eof => Done,
        }
    }

    /// Pop until the current node is HTML or an integration point (HTML start tags such as
    /// `<p>` end foreign content).
    fn break_out(&mut self) {
        while self.open.len() > 1 {
            let c = self.current();
            if self.is_html(c) || foreign::is_mathml_text_ip(&self.doc, c) || foreign::is_html_ip(&self.doc, c) {
                break;
            }
            self.pop();
        }
    }
}
