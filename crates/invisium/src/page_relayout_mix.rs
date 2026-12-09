//! Partial layout on a page that mixes what real pages have (several text runs and inline
//! elements per block, images in lines, empty blocks, generated content, floats, out-of-flow
//! boxes inside out-of-flow boxes, tables, flex, grid, lists, scrolling boxes, sticky, form
//! controls), changed many times in a seeded order. Every partial layout is compared with a
//! full layout (the check panics with the first box that differs).

use super::tests::R;
use crate::layout::relayout::{full_reasons, partial_stats};
use crate::layout::reuse::layout_stats;
use crate::paint::PaintImage;

const CSS: &str = ".big{font-size:20px;padding:6px} .hide{display:none} .col{color:red;background:#eee} \
    .gen::before{content:attr(data-n) ': '} .gen::after{content:'!'} .wide{width:300px} .ib{display:inline-block} \
    .fl{float:right;width:120px} .rel{position:relative;top:3px;left:2px} .va{vertical-align:middle} .nw{white-space:nowrap;overflow:hidden;text-overflow:ellipsis} \
    .bd{border:2px solid;padding:0 4px} .up{text-transform:uppercase;letter-spacing:2px} .flt{float:left;width:50px;height:30px} .clr{clear:both} \
    .vis{visibility:hidden} .ct{display:contents}";

fn section(i: usize) -> String {
    let t = match i % 32 {
        0 => format!("<p>Run one <b>bold <i>both</i></b> plain <a href=#>link</a> <span id=t{i}>text {i}</span> tail <code>code</code>.</p>"),
        1 => format!("<p>Image <img src=im{i}.png> in a line <span id=t{i}>t</span> <img src=sized.png width=20 height=10></p>"),
        2 => format!("<div style='float:left;width:80px'>float <span id=t{i}>f</span></div><p>beside the float, with words enough to wrap around it twice over.</p>"),
        3 => format!("<div style='position:relative'><div style='position:absolute;right:0;padding:4px'>abs <span id=t{i}>a</span><div style='position:absolute'>inner</div></div>flow</div>"),
        4 => format!("<table><tr><td id=t{i}>cell</td><td rowspan=2>tall</td></tr><tr><td>row two</td></tr></table>"),
        5 => format!("<div style='display:flex;gap:4px'><div>one</div><div style='flex:1'><span id=t{i}>flex</span></div><div style='width:30%'>three</div></div>"),
        6 => format!("<div style='display:grid;grid-template-columns:1fr 2fr'><div id=t{i}>g</div><div>g two</div><div>g three</div></div>"),
        7 => format!("<ol><li>one</li><li id=t{i}>two</li></ol>"),
        8 => format!("<p class=gen data-n=label{i}>generated <span id=t{i}>x</span></p>"),
        9 => format!("<div><span></span><b></b></div><div id=t{i}></div><div> </div>"),
        10 => format!("<pre id=t{i}>pre  text\n  lines</pre>"),
        11 => format!("<div style='height:50px;overflow:auto'><div id=t{i}>scroll</div></div>"),
        12 => format!("<div style='position:sticky;top:0'>sticky <span id=t{i}>s</span></div>"),
        13 => format!("<p>before <span style='display:inline-block;padding:3px'>ib <span id=t{i}>x</span></span> after<br>second line</p>"),
        14 => format!("<div style='margin:20px 0'><p style='margin:15px 0' id=t{i}>collapse</p></div>"),
        15 => format!("<div style='height:100px'><div style='height:50%' id=t{i}>half</div></div>"),
        16 => format!("<button id=t{i}>press</button> <select><option>a</option><option>bb</option></select> <input value=v>"),
        17 => format!("<center><div style='width:100px;text-align:left' id=t{i}>c</div></center>"),
        18 => format!("<div style='position:fixed;bottom:0;left:0;padding:5px'>fixed <span id=t{i}>f</span><span style='position:absolute'>in</span></div>"),
        19 => format!("<p style='text-align:justify;width:300px'>justified words in a paragraph long enough to justify <span id=t{i}>x</span> lines.</p>"),
        21 => format!("<p>text with a <span class=bd>bordered inline that runs over the end of one line and on to the next <span id=t{i}>x</span></span> after</p>"),
        22 => format!("<p style='width:200px'>words <span class='flt'></span> float in a line <span id=t{i}>t</span> more words <span style='position:absolute'>abs in a line</span> end</p>"),
        23 => format!("<div class=nw style='width:150px'>a long line that does not wrap but is cut <span id=t{i}>x</span></div>"),
        24 => format!("<p>a <img src=sized.png width=20 height=30 class=va> b <span class=rel id=t{i}>rel</span> <sup>sup</sup><sub>sub</sub></p>"),
        25 => format!("<div style='display:flex;flex-direction:column;height:120px'><div style='flex:1'>grow</div><div id=t{i} style='min-height:10px'>c</div></div>"),
        26 => format!("<details open><summary>sum</summary><p id=t{i}>details body</p></details><hr>"),
        27 => format!("<div dir=rtl><p>right to left <span id=t{i}>x</span> text</p></div>"),
        28 => format!("<div class=ct><p id=t{i}>in contents</p><span>also</span></div>"),
        29 => format!("<div style='display:grid;grid-template-columns:repeat(3,1fr);gap:2px'><div style='grid-column:span 2' id=t{i}>wide</div><div>n</div><div>m</div></div>"),
        30 => format!("<div><div class=flt></div><div class=flt></div><p id=t{i}>between floats</p><div class=clr>cleared</div></div>"),
        _ => format!("<ul><li>a <img src=im{i}.png style='width:40%'></li><li><span id=t{i}>b</span><div class=fl>fl</div>text by the float</li></ul>"),
    };
    format!("<div id=s{i} class=sec>{t}</div>")
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize
    }
}

const WORDS: [&str; 8] = ["alpha", "be", "gamma delta", "wordy", "x", "a much longer phrase here", "ok", "line"];

fn words(rng: &mut Rng) -> String {
    let n = rng.next() % 14;
    (0..n).map(|_| WORDS[rng.next() % WORDS.len()]).collect::<Vec<_>>().join(" ")
}

fn run(seed: u64, steps: usize) -> (u64, u64) {
    const N: usize = 42;
    let body: String = (0..N).map(section).collect();
    let mut r = R::new(CSS, &body);
    let mut rng = Rng(seed);
    let ((r0, _, _), (p0, _, _, _)) = (layout_stats(), partial_stats());
    let mut img = 10;
    for _ in 0..steps {
        let i = rng.next() % N;
        let js = match rng.next() % 18 {
            0 | 1 => format!("var e=g('t{i}'); if(e) e.textContent='{}'", words(&mut rng)),
            2 => format!("g('s{i}').classList.toggle('big')"),
            3 => format!("g('s{i}').classList.toggle('hide')"),
            4 => format!("g('s{i}').classList.toggle('col')"),
            5 => format!("var e=document.createElement(['span','div','img','b'][{}]); e.textContent='{}'; e.src='im{i}.png'; g('s{i}').appendChild(e)", rng.next() % 4, words(&mut rng)),
            6 => format!("var s=g('s{i}'); if(s.lastChild) s.removeChild(s.lastChild)"),
            7 => format!("g('s{i}').classList.toggle('wide')"),
            8 => format!("var p=g('s{i}').querySelector('.gen'); if(p) p.setAttribute('data-n','{}')", words(&mut rng)),
            9 => {
                // an image size arrives
                img += 1;
                r.p.image_ready(&format!("https://example.test/im{i}.png"), PaintImage { id: img, width: 10.0 + (rng.next() % 200) as f32, height: 10.0 + (rng.next() % 90) as f32 });
                String::new()
            }
            10 => format!("var d=document.createElement('div'); d.innerHTML='<p>built <b>off</b> the document</p>'; d.firstChild.appendChild(document.createTextNode('{}')); g('s{i}').insertBefore(d, g('s{i}').firstChild)", words(&mut rng)),
            11 => format!("var e=g('t{i}'); if(e) e.style.width='{}px'", 20 + rng.next() % 300),
            12 => format!("var e=g('t{i}'); if(e) e.classList.toggle(['rel','va','nw','bd','up','vis','big','hide','ct'][{}])", rng.next() % 9),
            13 => format!("var e=g('t{i}'); if(e) e.style.cssText='{}'", ["", "float:left", "position:absolute", "display:block", "display:inline-block;width:40px", "margin:9px", "padding-left:20px", "font-weight:bold", "color:blue"][rng.next() % 9]),
            14 => format!("var d=g('s{i}').querySelector('details'); if(d) d.open=!d.open; var c=g('s{i}').querySelector('td'); if(c) c.colSpan=1+{}", rng.next() % 2),
            15 => format!("var e=g('t{i}'); if(e) e.innerHTML='{} <b>{}</b> <img src=im{i}.png> <br>{}'", words(&mut rng), words(&mut rng), words(&mut rng)),
            16 => format!("var e=g('t{i}'); if(e) e.hidden=!e.hidden"),
            _ => format!("g('s{i}').classList.toggle('ib')"),
        };
        if !js.is_empty() {
            r.p.eval(&js);
        }
        r.update();
    }
    let ((r1, _, _), (p1, _, _, _)) = (layout_stats(), partial_stats());
    ((r1 - r0) - (p1 - p0), p1 - p0)
}

#[test]
fn a_mixed_page_changed_many_times() {
    let (mut full, mut part) = (0, 0);
    for seed in [0x9e3779b97f4a7c15, 0x2545f4914f6cdd1d, 12345, 777, 31337, 4242] {
        let (f, p) = run(seed, 120);
        full += f;
        part += p;
    }
    eprintln!("mixed page: {full} full, {part} partial layouts; full because {:?}", full_reasons());
    // every partial layout was compared with a full one; most steps must have been partial
    assert!(part > 4 * full, "{full} full and {part} partial layouts ({:?})", full_reasons());
}
