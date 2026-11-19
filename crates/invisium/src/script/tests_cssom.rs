//! `getComputedStyle` for every property family: the inventory table (one element per row,
//! the value Chrome reports as the expectation), the declaration object and `element.style`.

use super::tests::T;

/// (declarations on the element, property read, expected resolved value)
const ROWS: &[(&str, &str, &str)] = &[
    // ── box and positioning ──
    ("display:flex", "display", "flex"),
    ("display:inline-grid", "display", "inline-grid"),
    ("display:inline;float:left", "display", "block"),
    ("position:absolute", "position", "absolute"),
    ("float:left", "float", "left"),
    ("clear:both", "clear", "both"),
    ("box-sizing:border-box", "box-sizing", "border-box"),
    ("visibility:hidden", "visibility", "hidden"),
    ("opacity:0.5", "opacity", "0.5"),
    ("", "opacity", "1"),
    ("position:relative;z-index:3", "z-index", "3"),
    ("", "z-index", "auto"),
    ("overflow-x:hidden", "overflow-x", "hidden"),
    ("overflow-y:scroll", "overflow-y", "scroll"),
    ("overflow:hidden auto", "overflow", "hidden auto"),
    ("overflow:hidden", "overflow", "hidden"),
    ("width:100px", "width", "100px"),
    ("width:50%", "width", "400px"),
    ("width:100px;padding:5px;border:2px solid", "width", "100px"),
    ("box-sizing:border-box;width:100px;padding:5px", "width", "100px"),
    ("height:30px", "height", "30px"),
    ("min-width:10px", "min-width", "10px"),
    ("min-height:5%", "min-height", "5%"),
    ("", "min-width", "auto"),
    ("", "max-width", "none"),
    ("max-height:20px", "max-height", "20px"),
    ("margin:1px 2px 3px 4px", "margin-top", "1px"),
    ("margin:1px 2px 3px 4px", "margin-right", "2px"),
    ("margin:1px 2px 3px 4px", "margin-bottom", "3px"),
    ("margin:1px 2px 3px 4px", "margin-left", "4px"),
    ("margin:1px 2px 3px 4px", "margin", "1px 2px 3px 4px"),
    ("margin:1px 2px", "margin", "1px 2px"),
    ("margin-inline-start:7px", "margin-left", "7px"),
    ("margin-inline-start:7px", "margin-inline-start", "7px"),
    ("width:200px;margin:0 auto", "margin-left", "300px"),
    ("padding:5px", "padding-top", "5px"),
    ("padding:5px", "padding", "5px"),
    ("padding-block-end:6px", "padding-block-end", "6px"),
    ("padding:10%", "padding-left", "80px"),
    ("position:relative;top:5px", "top", "5px"),
    ("position:absolute;left:10%", "left", "80px"),
    ("", "top", "auto"),
    ("position:absolute;inset:1px 2px 3px 4px", "inset", "1px 2px 3px 4px"),
    ("position:relative;inset-block-start:9px", "inset-block-start", "9px"),
    // ── borders and outline ──
    ("border-top:2px solid red", "border-top-width", "2px"),
    ("border-top:2px solid red", "border-top-style", "solid"),
    ("border-top:2px solid red", "border-top-color", "rgb(255, 0, 0)"),
    ("border-top:2px solid red", "border-top", "2px solid rgb(255, 0, 0)"),
    ("border-left-width:5px", "border-left-width", "0px"),
    ("border:1px dashed blue", "border", "1px dashed rgb(0, 0, 255)"),
    ("border:1px dashed blue", "border-width", "1px"),
    ("border:1px dashed blue", "border-style", "dashed"),
    ("border:1px dashed blue", "border-color", "rgb(0, 0, 255)"),
    ("border-bottom:3px dotted;color:lime", "border-bottom-color", "rgb(0, 255, 0)"),
    ("border-inline-start:4px solid", "border-inline-start-width", "4px"),
    ("border-radius:4px", "border-top-left-radius", "4px"),
    ("border-radius:4px", "border-radius", "4px"),
    ("border-radius:10%", "border-bottom-right-radius", "10%"),
    ("border-radius:1px 2px 3px 4px", "border-radius", "1px 2px 3px 4px"),
    ("outline:2px solid red", "outline-width", "2px"),
    ("outline:2px solid red", "outline-style", "solid"),
    ("outline:2px solid red", "outline-color", "rgb(255, 0, 0)"),
    ("outline:2px solid red", "outline", "rgb(255, 0, 0) solid 2px"),
    ("outline-offset:3px", "outline-offset", "3px"),
    ("border-collapse:collapse", "border-collapse", "collapse"),
    ("border-spacing:2px 3px", "border-spacing", "2px 3px"),
    ("table-layout:fixed", "table-layout", "fixed"),
    // ── colours and backgrounds ──
    ("color:#0080ff", "color", "rgb(0, 128, 255)"),
    ("background-color:rgba(255,0,0,0.5)", "background-color", "rgba(255, 0, 0, 0.5)"),
    ("", "background-color", "rgba(0, 0, 0, 0)"),
    ("background-image:url(/a.png)", "background-image", "url(\"https://example.test/a.png\")"),
    ("background-image:linear-gradient(red, blue)", "background-image", "linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255))"),
    ("", "background-image", "none"),
    ("background-image:url(/a.png);background-size:cover", "background-size", "cover"),
    ("background-image:url(/a.png);background-size:10px 20%", "background-size", "10px 20%"),
    ("", "background-size", "auto"),
    ("background-image:url(/a.png);background-position:center", "background-position", "50% 50%"),
    ("background-image:url(/a.png);background-position:10px 2em", "background-position", "10px 32px"),
    ("", "background-position", "0% 0%"),
    ("background-image:url(/a.png);background-repeat:no-repeat", "background-repeat", "no-repeat"),
    ("background-image:url(/a.png);background-repeat:repeat-x", "background-repeat", "repeat-x"),
    ("", "background-repeat", "repeat"),
    ("", "background-clip", "border-box"),
    ("background:red", "background", "rgb(255, 0, 0) none repeat scroll 0% 0% / auto padding-box border-box"),
    ("-webkit-text-fill-color:red", "-webkit-text-fill-color", "rgb(255, 0, 0)"),
    ("box-shadow:1px 2px 3px red", "box-shadow", "rgb(255, 0, 0) 1px 2px 3px 0px"),
    ("box-shadow:inset 0 0 0 1px blue", "box-shadow", "rgb(0, 0, 255) 0px 0px 0px 1px inset"),
    ("", "box-shadow", "none"),
    // ── fonts and text ──
    ("font-size:20px", "font-size", "20px"),
    ("font-size:2em", "font-size", "32px"),
    ("font-weight:bold", "font-weight", "700"),
    ("font-style:italic", "font-style", "italic"),
    ("font-family:arial, sans-serif", "font-family", "arial, sans-serif"),
    ("font-family:'times new roman', serif", "font-family", "\"times new roman\", serif"),
    ("font-size:10px;line-height:1.5", "line-height", "15px"),
    ("", "line-height", "normal"),
    ("font:italic bold 12px/2 serif", "font", "italic 700 12px / 24px serif"),
    ("text-align:center", "text-align", "center"),
    ("text-decoration-line:underline", "text-decoration-line", "underline"),
    ("text-decoration:underline", "text-decoration", "underline solid rgb(0, 0, 0)"),
    ("", "text-decoration-line", "none"),
    ("text-transform:uppercase", "text-transform", "uppercase"),
    ("text-indent:5px", "text-indent", "5px"),
    ("letter-spacing:2px", "letter-spacing", "2px"),
    ("word-spacing:3px", "word-spacing", "3px"),
    ("white-space:nowrap", "white-space", "nowrap"),
    ("vertical-align:middle", "vertical-align", "middle"),
    ("vertical-align:4px", "vertical-align", "4px"),
    ("word-break:break-all", "word-break", "break-all"),
    ("", "word-break", "normal"),
    ("overflow-wrap:anywhere", "overflow-wrap", "anywhere"),
    ("text-overflow:ellipsis", "text-overflow", "ellipsis"),
    ("", "text-overflow", "clip"),
    ("list-style-type:square", "list-style-type", "square"),
    ("list-style-type:square", "list-style", "outside none square"),
    ("cursor:pointer", "cursor", "pointer"),
    ("pointer-events:none", "pointer-events", "none"),
    ("", "pointer-events", "auto"),
    // ── flex ──
    ("flex-direction:column", "flex-direction", "column"),
    ("flex-wrap:wrap", "flex-wrap", "wrap"),
    ("flex-flow:column wrap", "flex-flow", "column wrap"),
    ("justify-content:space-between", "justify-content", "space-between"),
    ("", "justify-content", "normal"),
    ("align-items:center", "align-items", "center"),
    ("", "align-items", "normal"),
    ("align-self:stretch", "align-self", "stretch"),
    ("", "align-self", "auto"),
    ("align-content:space-around", "align-content", "space-around"),
    ("justify-items:center", "justify-items", "center"),
    ("justify-self:end", "justify-self", "end"),
    ("place-items:center", "place-items", "center"),
    ("flex-grow:2", "flex-grow", "2"),
    ("flex-shrink:0", "flex-shrink", "0"),
    ("flex-basis:10px", "flex-basis", "10px"),
    ("", "flex-basis", "auto"),
    ("flex:1", "flex", "1 1 0%"),
    ("flex:1", "flex-basis", "0%"),
    ("", "flex", "0 1 auto"),
    ("order:3", "order", "3"),
    ("", "order", "0"),
    ("row-gap:5px", "row-gap", "5px"),
    ("", "column-gap", "normal"),
    ("gap:4px 6px", "gap", "4px 6px"),
    // ── grid ──
    ("display:grid;width:300px;grid-template-columns:100px 1fr", "grid-template-columns", "100px 200px"),
    ("display:grid;width:300px;grid-template-columns:repeat(3, 1fr)", "grid-template-columns", "100px 100px 100px"),
    ("display:grid;width:300px;column-gap:10px;grid-template-columns:1fr 2fr", "grid-template-columns", "96.667px 193.333px"),
    ("grid-template-columns:100px 1fr", "grid-template-columns", "100px 1fr"),
    ("grid-template-columns:repeat(2, 10px)", "grid-template-columns", "repeat(2, 10px)"),
    ("", "grid-template-columns", "none"),
    ("display:grid;grid-template-rows:20px 30px", "grid-template-rows", "20px 30px"),
    ("grid-template-areas:'a b' 'c d'", "grid-template-areas", "\"a b\" \"c d\""),
    ("", "grid-template-areas", "none"),
    ("grid-column:1 / 3", "grid-column-start", "1"),
    ("grid-column:1 / 3", "grid-column-end", "3"),
    ("grid-column:1 / 3", "grid-column", "1 / 3"),
    ("grid-row:span 2", "grid-row-start", "span 2"),
    ("grid-row:span 2", "grid-row-end", "auto"),
    ("grid-area:2 / 1 / 3 / 4", "grid-area", "2 / 1 / 3 / 4"),
    ("grid-auto-flow:column", "grid-auto-flow", "column"),
    ("", "grid-auto-flow", "row"),
    ("grid-auto-rows:40px", "grid-auto-rows", "40px"),
    ("", "grid-auto-rows", "auto"),
    // ── transforms ──
    ("transform:translate(10px, 20px)", "transform", "matrix(1, 0, 0, 1, 10, 20)"),
    ("transform:scale(2)", "transform", "matrix(2, 0, 0, 2, 0, 0)"),
    ("width:100px;transform:translateX(50%)", "transform", "matrix(1, 0, 0, 1, 50, 0)"),
    ("transform:none", "transform", "none"),
    ("", "transform", "none"),
    ("transform-origin:0 0", "transform-origin", "0px 0px"),
    ("width:100px;height:30px", "transform-origin", "50px 15px"),
    ("translate:10px 5px", "translate", "10px 5px"),
    ("", "translate", "none"),
    ("rotate:45deg", "rotate", "45deg"),
    ("scale:2", "scale", "2"),
    ("", "scale", "none"),
    // ── transitions and animations ──
    ("transition:opacity 0.3s ease-in 1s", "transition-property", "opacity"),
    ("transition:opacity 0.3s ease-in 1s", "transition-duration", "0.3s"),
    ("transition:opacity 0.3s ease-in 1s", "transition-timing-function", "ease-in"),
    ("transition:opacity 0.3s ease-in 1s", "transition-delay", "1s"),
    ("transition:opacity 0.3s ease-in 1s", "transition", "opacity 0.3s ease-in 1s"),
    ("", "transition", "all 0s ease 0s"),
    ("", "transition-duration", "0s"),
    ("animation:spin 2s linear infinite", "animation-name", "spin"),
    ("animation:spin 2s linear infinite", "animation-duration", "2s"),
    ("animation:spin 2s linear infinite", "animation-timing-function", "linear"),
    ("animation:spin 2s linear infinite", "animation-iteration-count", "infinite"),
    ("animation:spin 2s linear infinite", "animation-direction", "normal"),
    ("animation:spin 2s linear infinite", "animation-fill-mode", "none"),
    ("animation:spin 2s linear infinite", "animation-play-state", "running"),
    ("animation:spin 2s linear infinite", "animation", "2s linear 0s infinite normal none running spin"),
    ("", "animation-name", "none"),
    // ── the rest ──
    ("aspect-ratio:2", "aspect-ratio", "2 / 1"),
    ("", "aspect-ratio", "auto"),
    ("object-fit:cover", "object-fit", "cover"),
    ("", "content", "normal"),
    ("isolation:isolate", "isolation", "isolate"),
    ("", "isolation", "auto"),
    ("", "filter", "none"),
    ("", "backdrop-filter", "none"),
    ("", "will-change", "auto"),
    ("", "mix-blend-mode", "normal"),
    ("", "mask-image", "none"),
    ("", "contain", "none"),
    ("--x: 10px", "--x", "10px"),
    ("--brand:  #fff ", "--brand", "#fff"),
];

/// Every row on one page; returns the value each row read.
fn read_rows(rows: &[(&str, &str, &str)]) -> Vec<String> {
    let mut html = String::from("<body style='margin:0'><style>@keyframes spin{to{opacity:0}}</style>");
    for (i, (decl, _, _)) in rows.iter().enumerate() {
        html.push_str(&format!("<div id=r{i} style=\"{}\">x</div>", decl.replace('"', "&quot;")));
    }
    html.push_str("<script>var props = [");
    for (_, prop, _) in rows {
        html.push_str(&format!("'{prop}',"));
    }
    html.push_str("];\nfor (var i = 0; i < props.length; i++) console.log(i + '|' + getComputedStyle(document.getElementById('r' + i)).getPropertyValue(props[i]));\n</script>");
    let t = T::new(&html);
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    let mut out = vec![String::new(); rows.len()];
    for l in t.logs() {
        if let Some((i, v)) = l.split_once('|') {
            if let Ok(i) = i.parse::<usize>() {
                out[i] = v.to_string();
            }
        }
    }
    out
}

/// The inventory: correct / wrong / empty for every row (printed; `--nocapture` to see it).
fn inventory() -> (usize, usize, usize, Vec<String>) {
    let got = read_rows(ROWS);
    let (mut ok, mut wrong, mut empty, mut bad) = (0, 0, 0, Vec::new());
    for ((decl, prop, want), g) in ROWS.iter().zip(&got) {
        if g == want {
            ok += 1;
        } else {
            if g.is_empty() {
                empty += 1;
            } else {
                wrong += 1;
            }
            bad.push(format!("{prop} [{decl}]: got {g:?}, want {want:?}"));
        }
    }
    (ok, wrong, empty, bad)
}

#[test]
fn every_property_family_resolves_like_other_browsers() {
    let (ok, wrong, empty, bad) = inventory();
    println!("inventory: {} rows, {ok} correct, {wrong} wrong, {empty} empty", ROWS.len());
    for b in &bad {
        println!("  {b}");
    }
    assert!(bad.is_empty(), "{} rows differ:\n{}", bad.len(), bad.join("\n"));
}

fn run(html: &str) -> Vec<String> {
    let t = T::new(html);
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    t.logs().into_iter().map(String::from).collect()
}

#[test]
fn the_computed_declaration_lists_reads_and_refuses_writes() {
    let logs = run("<body><div id=d style='grid-template-columns:1px'>x</div><script>
        var cs = getComputedStyle(document.getElementById('d'));
        var n = cs.length, names = [];
        for (var i = 0; i < n; i++) names.push(cs[i]);
        console.log(n > 120, names.indexOf('grid-template-columns') >= 0, names.indexOf('transform') >= 0, cs.item(0) === cs[0], cs[n] === undefined, cs.item(n));
        console.log(cs.gridTemplateColumns, cs['grid-template-columns'], cs.getPropertyValue('GRID-TEMPLATE-COLUMNS'), cs.cssText === '', cs.getPropertyPriority('color'));
        var errs = [];
        try { cs.color = 'red'; } catch (e) { errs.push(e.name); }
        try { cs.setProperty('color', 'red'); } catch (e) { errs.push(e.name); }
        try { cs.removeProperty('color'); } catch (e) { errs.push(e.name); }
        try { cs.cssText = 'color: red'; } catch (e) { errs.push(e.name); }
        console.log(errs.join(' '));
        try { getComputedStyle({}); } catch (e) { console.log(e instanceof TypeError); }
        console.log(getComputedStyle(document.body, '::nonsense').length, getComputedStyle(document.body, '::nonsense').color === '');
        </script>");
    assert_eq!(logs[0], "true true true true true ");
    assert_eq!(logs[1], "1px 1px 1px true ");
    assert_eq!(logs[2], "NoModificationAllowedError NoModificationAllowedError NoModificationAllowedError NoModificationAllowedError");
    assert_eq!(logs[3], "true");
    assert_eq!(logs[4], "0 true");
}

#[test]
fn a_computed_declaration_is_live() {
    let logs = run("<body style='margin:0'><div id=d style='width:10px'>x</div><script>
        var d = document.getElementById('d'), cs = getComputedStyle(d);
        var a = cs.width + ' ' + cs.display;
        d.style.width = '20px';
        d.style.display = 'flex';
        var b = cs.width + ' ' + cs.display;
        d.style.display = 'none';
        var c = cs.width + ' ' + cs.display + ' ' + cs.marginLeft;
        console.log(a, '|', b, '|', c);
        </script>");
    // without a box: computed values (`width` as specified, margins as computed)
    assert_eq!(logs, vec!["10px block | 20px flex | 20px none 0px"]);
}

#[test]
fn elements_without_a_box_report_computed_values() {
    let logs = run("<body><div id=h style='display:none;color:red'><p id=p style='width:50%;margin-left:2em'>x</p></div><script>
        var p = getComputedStyle(document.getElementById('p'));
        console.log(p.color, p.fontSize);
        var lone = document.createElement('div');
        lone.style.width = '5px';
        console.log(JSON.stringify(getComputedStyle(lone).width));
        var c = document.createElement('div');
        c.style.cssText = 'display:contents;width:7px;padding:3%';
        document.body.appendChild(c);
        var cc = getComputedStyle(c);
        console.log(cc.display, cc.width, cc.paddingTop);
        </script>");
    // under display:none the cascade keeps no style: inherited values from the hidden ancestor
    assert_eq!(logs[0], "rgb(255, 0, 0) 16px");
    // not in the document: empty, as in Chrome
    assert_eq!(logs[1], "\"\"");
    assert_eq!(logs[2], "contents 7px 3%");
}

#[test]
fn pseudo_elements_have_their_own_computed_style() {
    let logs = run("<style>#d::before{content:'a\"b';color:blue;width:4px;display:inline-block} #d::after{content:attr(title) ' x';}</style>
        <body><div id=d title=t>y</div><script>
        var d = document.getElementById('d');
        var b = getComputedStyle(d, '::before'), a = getComputedStyle(d, ':after'), e = getComputedStyle(d);
        console.log(b.content, b.color, b.display, b.width);
        console.log(a.content, e.content, e.color);
        </script>");
    assert_eq!(logs[0], "\"a\\\"b\" rgb(0, 0, 255) inline-block 4px");
    assert_eq!(logs[1], "attr(title) \" x\" normal rgb(0, 0, 0)");
}

#[test]
fn layout_values_follow_the_box_and_grid_items() {
    let logs = run("<body style='margin:0'>
        <div id=g style='display:grid;width:300px;grid-template-columns:auto 1fr auto;column-gap:10px'>
          <span style='width:40px;display:block'>a</span><span>b</span><span style='width:60px;display:block'>c</span></div>
        <div id=r style='display:grid;grid-auto-rows:25px'><i>1</i><i>2</i></div>
        <div style='position:relative;width:200px;height:100px'><div id=a style='position:absolute;right:10%;bottom:50%;width:5px;height:5px'></div></div>
        <span id=s style='width:50px;margin:0 3px'>inline</span>
        <script>
        var cs = function (id) { return getComputedStyle(document.getElementById(id)); };
        console.log(cs('g').gridTemplateColumns);
        console.log(cs('r').gridTemplateRows);
        console.log(cs('a').right, cs('a').bottom);
        console.log(cs('s').width, cs('s').marginLeft);
        </script>");
    assert_eq!(logs[0], "40px 180px 60px");
    assert_eq!(logs[1], "25px 25px");
    assert_eq!(logs[2], "20px 50px");
    assert_eq!(logs[3], "auto 3px");
}

#[test]
fn transforms_and_timing_lists_serialise_like_browsers() {
    let logs = run("<style>@keyframes a{} @keyframes b{}</style><body>
        <div id=t style='width:200px;height:100px;transform:rotate(90deg) translate(10%, 10px)'>x</div>
        <div id=m style='transition:opacity 1s, transform 250ms cubic-bezier(0.1, 0.2, 0.3, 0.4) 2s;animation:a 1s steps(4) 3 alternate both, b 2s paused'>x</div>
        <script>
        var t = getComputedStyle(document.getElementById('t')), m = getComputedStyle(document.getElementById('m'));
        console.log(t.transform, t.transformOrigin);
        console.log(m.transition);
        console.log(m.animation);
        console.log(m.animationName, m.animationIterationCount, m.animationPlayState);
        </script>");
    assert_eq!(logs[0], "matrix(6.12323e-17, 1, -1, 6.12323e-17, -10, 20) 100px 50px");
    assert_eq!(logs[1], "opacity 1s ease 0s, transform 0.25s cubic-bezier(0.1, 0.2, 0.3, 0.4) 2s");
    assert_eq!(logs[2], "1s steps(4) 0s 3 alternate both running a, 2s ease 0s 1 normal none paused b");
    assert_eq!(logs[3], "a, b 3, 1 running, paused");
}

#[test]
fn element_style_round_trips_longhands_and_shorthands() {
    let logs = run("<body><div id=d style='margin: 1px 2px; color: red !important; width: bogus'>x</div><script>
        var s = document.getElementById('d').style;
        console.log(s.length, s.marginTop, s.marginLeft, s.margin, s.width === '', s.getPropertyPriority('color'), s.cssText);
        s.marginLeft = '5px';
        console.log(s.margin, s.cssText);
        s.width = '10px'; s.width = 'NaNpx'; s.width = 'garbage';
        s['grid-template-columns'] = 'repeat(2, 1fr)';
        s.setProperty('padding', '3px', 'important');
        console.log(s.width, s.gridTemplateColumns, s.paddingTop, s.getPropertyPriority('padding-bottom'), s.getPropertyPriority('padding'));
        s.border = '1px solid blue';
        console.log(s.borderTopWidth, s.borderLeftStyle, s.borderBottomColor, s.border);
        console.log(s.removeProperty('border'), s.borderTopWidth === '', s.removeProperty('margin'), s.marginTop === '');
        s.flex = '1'; s.inset = '0';
        console.log(s.flexGrow, s.flexShrink, s.flexBasis, s.flex, s.top, s.inset);
        s.cssText = 'gap: 4px; overflow: hidden; --Brand: x; user-select: none';
        console.log(s.length, s.rowGap, s.overflowY, s.getPropertyValue('--Brand'), s.userSelect, s.cssText);
        for (var i = 0, names = []; i < s.length; i++) names.push(s[i]);
        console.log(names.join(','));
        s.marginInlineStart = '9px'; s.setProperty('transform', 'translateX(2px)');
        console.log(s.marginInlineStart, s.getPropertyValue('margin-inline-start'), s.transform);
        </script>");
    assert_eq!(logs[0], "5 1px 2px 1px 2px true important margin: 1px 2px; color: red !important;");
    assert_eq!(logs[1], "1px 2px 1px 5px margin: 1px 2px 1px 5px; color: red !important;");
    assert_eq!(logs[2], "10px repeat(2, 1fr) 3px important important");
    assert_eq!(logs[3], "1px solid blue 1px solid blue");
    assert_eq!(logs[4], "1px solid blue true 1px 2px 1px 5px true");
    assert_eq!(logs[5], "1 1 0% 1 1 0% 0 0");
    assert_eq!(logs[6], "6 4px hidden x none gap: 4px; overflow: hidden; --Brand: x; user-select: none;");
    assert_eq!(logs[7], "row-gap,column-gap,overflow-x,overflow-y,--Brand,user-select");
    assert_eq!(logs[8], "9px 9px translateX(2px)");
}

#[test]
fn system_colours_and_fonts_resolve_to_fixed_values() {
    let logs = run("<body><div id=d style='color:CanvasText;background-color:ButtonFace;font-family:system-ui'>x</div><script>
        var cs = getComputedStyle(document.getElementById('d'));
        console.log(cs.color, cs.backgroundColor, cs.fontFamily);
        </script>");
    assert_eq!(logs, vec!["rgb(0, 0, 0) rgb(240, 240, 240) system-ui"]);
}

/// `cargo test -p invisium reading_all_properties_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn reading_all_properties_cost() {
    let mut t = T::new("<body><div id=d style='display:grid;grid-template-columns:1fr 2fr;transition:opacity 1s'><b>a</b><b>b</b></div></body>");
    t.p.eval(
        "var cs = getComputedStyle(document.getElementById('d')), t0 = Date.now(), out = 0;
         for (var r = 0; r < 200; r++) for (var i = 0; i < cs.length; i++) out += cs[cs[i]] === undefined ? 0 : 1;
         console.log('200 x ' + cs.length + ' properties: ' + (Date.now() - t0) + ' ms');",
    );
    t.step(1.0);
    println!("{:?}", t.logs());
}

#[test]
fn reading_every_property_forces_layout_once() {
    let mut t = T::new("<body><div id=d style='display:grid;grid-template-columns:1fr 1fr'><b>a</b><b>b</b></div></body>");
    t.p.eval("document.getElementById('d').style.color = 'red';");
    let before = t.p.forced_layouts();
    t.p.eval(
        "var cs = getComputedStyle(document.getElementById('d')), out = 0;
         for (var r = 0; r < 20; r++) for (var i = 0; i < cs.length; i++) out += cs.getPropertyValue(cs[i]).length;
         console.log(out > 0);",
    );
    t.step(1.0);
    assert_eq!(t.p.forced_layouts() - before, 1);
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}
