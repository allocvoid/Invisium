//! Style-pass benchmark on generated documents (ignored; run with
//! `cargo test -p invisium --release style_bench -- --ignored --nocapture`).
//! Also the generators used by the randomised incremental-style tests.

use super::*;
use crate::css::parser::MediaQueryList;
use crate::html;
use std::fmt::Write as _;
use std::time::Instant;

/// A small seeded generator (xorshift64*), so documents are the same on every run.
pub(super) struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u32) -> u32 {
        (self.next() % n.max(1) as u64) as u32
    }
    pub fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }
}

const TAGS: [&str; 10] = ["div", "div", "div", "span", "p", "a", "li", "section", "button", "em"];
const PROPS: [&str; 12] = [
    "color: #345",
    "margin: 4px 2px",
    "padding: 0.5em",
    "display: flex",
    "font-size: 14px",
    "font-weight: 600",
    "border: 1px solid #ccc",
    "background-color: #fafafa",
    "line-height: 1.4",
    "width: 50%",
    "text-decoration: underline",
    "padding-left: var(--pad, 3px)",
];

/// A document of about `elements` elements shaped like a real page: nested containers, lists,
/// links and buttons, a vocabulary of `classes` class names, ids and data attributes.
pub(super) fn gen_html(rng: &mut Rng, elements: usize, classes: u32) -> String {
    let mut s = String::with_capacity(elements * 48);
    s.push_str("<!doctype html><html class=root><head><title>t</title></head><body class=page>");
    // components repeat on real pages: class lists come from a pool, common ones more often
    let pool: Vec<String> = (0..600)
        .map(|_| {
            let n = 1 + rng.below(3);
            (0..n).map(|_| format!("c{}", rng.below(classes))).collect::<Vec<_>>().join(" ")
        })
        .collect();
    let templates: Vec<(String, usize)> = (0..60)
        .map(|_| {
            let mut t = String::new();
            let budget = 3 + rng.below(36) as usize;
            let made = gen_subtree(rng, &pool, budget, 5, &mut t);
            (t, made)
        })
        .collect();
    let mut made = 0usize;
    let mut id = 0usize;
    while made < elements {
        // a few layout containers, then a run of component instances
        let wraps = 1 + rng.below(2);
        for _ in 0..wraps {
            let _ = write!(s, "<div class=\"{}\">", pool[rng.below(6) as usize]);
        }
        made += wraps as usize;
        for _ in 0..3 + rng.below(28) {
            let r = rng.below(templates.len() as u32) + 1;
            let (t, n) = &templates[rng.below(r) as usize];
            // the root tag ends at the first space or '>'
            let cut = t.find([' ', '>']).unwrap_or(t.len());
            s.push_str(&t[..cut]);
            if rng.chance(5) {
                id += 1;
                let _ = write!(s, " id=i{}", id);
            }
            if rng.chance(10) {
                let _ = write!(s, " data-state={}", if rng.chance(50) { "open" } else { "closed" });
            }
            s.push_str(&t[cut..]);
            made += n;
        }
        for _ in 0..wraps {
            s.push_str("</div>");
        }
    }
    s.push_str("</body></html>");
    s
}

/// A random subtree of about `budget` elements, at most `max_depth` levels deep; returns the
/// number of elements written.
pub(super) fn gen_subtree(rng: &mut Rng, pool: &[String], budget: usize, max_depth: usize, s: &mut String) -> usize {
    let mut made = 0usize;
    // a stack of open tags; children are added until the budget is used
    let mut open: Vec<&str> = Vec::new();
    while made < budget {
        let depth = open.len();
        // close some levels now and then so the tree has breadth as well as depth
        if depth > 0 && (depth >= max_depth || rng.chance(30)) {
            let t = open.pop().unwrap();
            let _ = write!(s, "</{}>", t);
            continue;
        }
        let tag = if open.last() == Some(&"ul") {
            "li"
        } else if rng.chance(6) {
            "ul"
        } else if depth == 0 {
            "div"
        } else {
            TAGS[rng.below(TAGS.len() as u32) as usize]
        };
        let _ = write!(s, "<{}", tag);
        if rng.chance(85) {
            let r = rng.below(pool.len() as u32) + 1;
            let k = rng.below(r) as usize;
            let _ = write!(s, " class=\"{}\"", pool[k]);
        }
        if depth > 0 && rng.chance(5) {
            let _ = write!(s, " data-state={}", if rng.chance(50) { "open" } else { "closed" });
        }
        if tag == "a" {
            let _ = write!(s, " href=\"/x/{}\"", rng.below(50));
        }
        if tag == "button" && rng.chance(50) {
            s.push_str(" aria-expanded=true");
        }
        s.push('>');
        made += 1;
        if matches!(tag, "span" | "a" | "em" | "button") || rng.chance(25) || (depth == 0 && made == budget) {
            let _ = write!(s, "t{}</{}>", made, tag);
        } else {
            open.push(tag);
        }
        if open.is_empty() {
            break; // one root per subtree
        }
    }
    while let Some(t) = open.pop() {
        let _ = write!(s, "</{}>", t);
    }
    made
}

/// About `rules` rules shaped like real stylesheets: mostly single classes, descendant and child
/// combinators, attribute selectors, `:hover`, `:not()`, `:is()`, `:nth-child()`, sibling
/// combinators, a few `:has()`, custom properties and media queries.
pub(super) fn gen_css(rng: &mut Rng, rules: usize, classes: u32) -> String {
    let mut s = String::with_capacity(rules * 40);
    s.push_str("*, ::before, ::after { box-sizing: border-box }\n:root { --pad: 6px }\n");
    let c = |rng: &mut Rng| format!("c{}", rng.below(classes));
    for i in 0..rules {
        let p = PROPS[rng.below(PROPS.len() as u32) as usize];
        let sel = match rng.below(100) {
            0..=44 => format!(".{}", c(rng)),
            45..=56 => format!(".{} .{}", c(rng), c(rng)),
            57..=62 => format!(".{} > .{}", c(rng), c(rng)),
            63..=65 => format!(".{} .{} .{}", c(rng), c(rng), c(rng)),
            66..=69 => format!("{}.{}", TAGS[rng.below(10) as usize], c(rng)),
            70..=71 => format!("li.{} a", c(rng)),
            72..=74 => format!("[data-state=open] .{}", c(rng)),
            75 => format!(".{}[aria-expanded=true]", c(rng)),
            76 => "a[href^=\"/x/1\"]".to_string(),
            77..=79 => format!(".{}:hover", c(rng)),
            80 => format!(".{}:hover .{}", c(rng), c(rng)),
            81..=82 => format!(".{}:not(.{})", c(rng), c(rng)),
            83 => "li:not(:last-child)".to_string(),
            84..=86 => format!(":is(.{}, .{}) .{}", c(rng), c(rng), c(rng)),
            87..=88 => format!(".{}:nth-child(2n+1)", c(rng)),
            89 => format!("li:nth-child({})", 1 + rng.below(5)),
            90 => format!(".{} + .{}", c(rng), c(rng)),
            91 => format!(".{} ~ .{}", c(rng), c(rng)),
            92 if i % 7 == 0 => format!(".{}:has(> .{})", c(rng), c(rng)),
            93..=94 => format!(".{}::before", c(rng)),
            _ => format!("#i{} .{}", rng.below(3000), c(rng)),
        };
        let wrap = rng.chance(4);
        if wrap {
            let w = if rng.chance(50) { "(min-width: 600px)" } else { "(max-width: 400px)" };
            let _ = writeln!(s, "@media {} {{ {} {{ {} }} }}", w, sel, p);
        } else if sel.ends_with("::before") {
            let _ = writeln!(s, "{} {{ content: ''; {} }}", sel, p);
        } else {
            let _ = writeln!(s, "{} {{ {} }}", sel, p);
        }
    }
    s
}

pub(super) fn stylist_for(css: &str) -> Stylist {
    let mut stylist = Stylist::new();
    let resolve = |u: &str| Some(u.to_string());
    stylist.add_sheet(Rc::new(parse_stylesheet(css, Origin::Author, &resolve)), MediaQueryList::default());
    stylist
}

pub(super) fn input<'a>(doc: &'a Document, resolve: UrlResolver<'a>, hover: &'a [NodeId]) -> StyleInput<'a> {
    StyleInput {
        doc,
        env: MediaEnv { width: 1000.0, height: 800.0, dark: false },
        hover,
        active: &[],
        focus: NO_NODE,
        target: NO_NODE,
        resolve,
        scripting: true,
        animated: None,
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// The pass after a change: (store, elements restyled; `usize::MAX` when unknown).
fn after_change(stylist: &mut Stylist, doc: &mut Document, prev: &StyleStore, resolve: UrlResolver) -> (StyleStore, usize) {
    let changes = doc.take_changes();
    let s = stylist.restyle(&input(doc, resolve, &[]), prev, changes);
    (s, stylist.last_pass().1)
}

/// (KB held for incremental passes, KB of custom-property maps reachable from the store).
fn extra_memory(stylist: &Stylist, store: &StyleStore) -> (usize, usize) {
    let mut seen = std::collections::HashSet::new();
    let mut bytes = 0usize;
    for s in &store.styles {
        let mut m = s.vars.as_ref();
        while let Some(v) = m {
            if !seen.insert(Rc::as_ptr(v) as usize) {
                break;
            }
            bytes += 48 + v.own.capacity() * 24;
            m = v.parent.as_ref();
        }
    }
    (stylist.incremental_memory_bytes() / 1024, bytes / 1024)
}

#[test]
#[ignore]
fn style_bench() {
    let resolve = |u: &str| Some(u.to_string());
    println!("elements | rules | full pass ms | one-class-change pass ms (restyled) | styles | store KB | incremental state KB | var maps KB");
    for &n in &[5_000usize, 20_000, 50_000] {
        let mut rng = Rng::new(42);
        let classes = 400;
        let html_src = gen_html(&mut rng, n, classes);
        let css = gen_css(&mut rng, 3000, classes);
        let mut doc = html::parse(&html_src, false);
        let mut stylist = stylist_for(&css);
        // warm-up (builds the rule index)
        let mut store = stylist.compute(&input(&doc, &resolve, &[]));
        // best of several runs (the machine is shared with other builds)
        let runs = 5;
        let mut full = f64::MAX;
        for _ in 0..runs {
            let t = Instant::now();
            store = stylist.compute(&input(&doc, &resolve, &[]));
            full = full.min(ms(t));
        }
        let _ = doc.take_changes();
        // one class changed on one element in the middle of the document, then a pass
        let elems: Vec<NodeId> = (0..doc.nodes.len() as NodeId).filter(|&i| doc.is_element(i)).collect();
        let mut one = f64::MAX;
        let mut restyled = Vec::new();
        for k in 0..runs {
            let target = elems[elems.len() / 2 + k * 7];
            let cls = format!("c{} c{}", rng.below(classes), rng.below(classes));
            doc.element_mut(target).unwrap().set_attr(crate::atom::a::CLASS, &cls);
            let t = Instant::now();
            let (s, n) = after_change(&mut stylist, &mut doc, &store, &resolve);
            store = s;
            one = one.min(ms(t));
            restyled.push(n);
        }
        let (inc_kb, vars_kb) = extra_memory(&stylist, &store);
        println!(
            "{:>8} | {:>5} | {:>12.2} | {:>10.3} {:?} | {:>6} | {:>8} | {:>6} | {:>6}",
            elems.len(),
            stylist.rule_count(),
            full,
            one,
            restyled,
            store.styles.len(),
            store.memory_bytes() / 1024,
            inc_kb,
            vars_kb
        );
    }
}
