//! `Path2D` (pixels of fills, strokes, clips and both fill rules, `addPath` with a transform,
//! SVG path data against the same shape built by calls, point-in-path answers) and the
//! geometry interfaces (matrix arithmetic against values computed by hand, CSS transform
//! strings, points, rectangles, quads, and the 2D context's `getTransform` / `setTransform`).

use super::tests_img::{has, ok, PX};
use crate::script::tests::T;

fn page(body: &str) -> T {
    T::new(&format!(
        r#"<body><canvas id=c width=20 height=20></canvas><script>
        var ctx = document.getElementById('c').getContext('2d'); {PX}
        function filled(x, y) {{ return ctx.getImageData(x, y, 1, 1).data[3] > 0 ? 1 : 0; }}
        {body}
        </script>"#
    ))
}

#[test]
fn path2d_fills_strokes_and_both_fill_rules() {
    let t = page(
        r#"
        var p = new Path2D(); p.rect(2, 2, 6, 6);
        ctx.fillStyle = '#f00'; ctx.fill(p);
        console.log('fill ' + px(4, 4) + ' ' + px(9, 9) + ' ' + (p instanceof Path2D) + ' ' + Object.prototype.toString.call(p));
        // two squares, one inside the other, wound the same way
        var q = new Path2D(); q.rect(10, 10, 8, 8); q.rect(12, 12, 4, 4);
        ctx.fillStyle = '#00f'; ctx.fill(q, 'evenodd');
        console.log('evenodd ' + filled(11, 11) + filled(14, 14));
        ctx.fill(q, 'nonzero');
        console.log('nonzero ' + filled(11, 11) + filled(14, 14));
        try { ctx.fill(q, 'sideways'); } catch (e) { console.log('rule ' + e.name); }
        var s = new Path2D(); s.moveTo(0, 0.5); s.lineTo(20, 0.5);
        ctx.strokeStyle = '#0f0'; ctx.lineWidth = 1; ctx.stroke(s);
        console.log('stroke ' + px(15, 0) + ' ' + filled(15, 1));
        // the context's own path is untouched by Path2D calls
        ctx.beginPath(); ctx.rect(0, 18, 2, 2); ctx.fillStyle = '#000'; ctx.fill();
        console.log('own ' + px(1, 19) + ' ' + px(4, 4));
        "#,
    );
    ok(&t);
    has(&t, "fill 255,0,0,255 0,0,0,0 true [object Path2D]");
    has(&t, "evenodd 10");
    has(&t, "nonzero 11");
    has(&t, "rule TypeError");
    has(&t, "stroke 0,255,0,255 0");
    has(&t, "own 0,0,0,255 255,0,0,255");
}

#[test]
fn a_path_takes_the_transform_current_when_it_is_used() {
    let t = page(
        r#"
        var p = new Path2D(); p.rect(0, 0, 2, 2);
        ctx.translate(5, 5); ctx.fill(p);
        console.log('moved ' + filled(1, 1) + filled(6, 6));
        ctx.setTransform(2, 0, 0, 2, 10, 0); ctx.fill(p);
        console.log('scaled ' + filled(13, 3) + filled(14, 4));
        // hit tests: the point is in canvas space, the path is transformed
        console.log('hit ' + ctx.isPointInPath(p, 11, 1) + ' ' + ctx.isPointInPath(p, 1, 1) + ' ' + ctx.isPointInStroke(p, 10, 2) + ' ' + ctx.isPointInStroke(p, 12, 2));
        ctx.resetTransform();
        console.log('plain ' + ctx.isPointInPath(p, 1, 1) + ' ' + ctx.isPointInPath(p, 5, 5));
        "#,
    );
    ok(&t);
    has(&t, "moved 01");
    has(&t, "scaled 10");
    has(&t, "hit true false true false");
    has(&t, "plain true false");
}

#[test]
fn point_in_path_with_both_rules_and_clip_with_a_path() {
    let t = page(
        r#"
        var q = new Path2D(); q.rect(0, 0, 10, 10); q.rect(3, 3, 4, 4);
        console.log('rules ' + ctx.isPointInPath(q, 5, 5) + ' ' + ctx.isPointInPath(q, 5, 5, 'evenodd') + ' ' + ctx.isPointInPath(q, 1, 1, 'evenodd'));
        ctx.save();
        ctx.clip(q, 'evenodd');
        ctx.fillStyle = '#f00'; ctx.fillRect(0, 0, 20, 20);
        ctx.restore();
        console.log('clip ' + filled(1, 1) + filled(5, 5) + filled(15, 15));
        var c = new Path2D(); c.arc(15, 15, 3, 0, Math.PI * 2);
        ctx.save(); ctx.clip(c); ctx.fillStyle = '#00f'; ctx.fillRect(0, 0, 20, 20); ctx.restore();
        console.log('circle ' + px(15, 15) + ' ' + filled(19, 19) + ' ' + px(5, 5));
        "#,
    );
    ok(&t);
    has(&t, "rules true false true");
    has(&t, "clip 100");
    has(&t, "circle 0,0,255,255 0 0,0,0,0");
}

#[test]
fn add_path_with_a_transform_and_the_copy_constructor() {
    let t = page(
        r#"
        var unit = new Path2D(); unit.rect(0, 0, 2, 2);
        var all = new Path2D();
        all.addPath(unit);
        all.addPath(unit, new DOMMatrix().translate(10, 0));
        all.addPath(unit, { a: 2, d: 2, e: 0, f: 10 });
        ctx.fill(all);
        console.log('add ' + filled(1, 1) + filled(11, 1) + filled(3, 13) + filled(5, 5) + filled(5, 13));
        // a copy does not follow later changes of its source
        var copy = new Path2D(unit); unit.rect(16, 16, 2, 2);
        ctx.clearRect(0, 0, 20, 20); ctx.fill(copy);
        console.log('copy ' + filled(1, 1) + filled(17, 17));
        // adding a path to itself doubles it once
        var twice = new Path2D(); twice.rect(0, 0, 1, 1); twice.addPath(twice, { e: 5 });
        console.log('self ' + ctx.isPointInPath(twice, 5.5, 0.5) + ' ' + ctx.isPointInPath(twice, 10.5, 0.5));
        try { all.addPath({}); } catch (e) { console.log('bad ' + e.name); }
        try { all.addPath(unit, { a: 1, m11: 2 }); } catch (e) { console.log('mismatch ' + e.name); }
        // a non-finite transform adds nothing
        var none = new Path2D(); none.addPath(unit, { e: NaN });
        console.log('nan ' + ctx.isPointInPath(none, 1, 1));
        "#,
    );
    ok(&t);
    has(&t, "add 11100");
    has(&t, "copy 10");
    has(&t, "self true false");
    has(&t, "bad TypeError");
    has(&t, "mismatch TypeError");
    has(&t, "nan false");
}

#[test]
fn svg_path_data_draws_the_same_pixels_as_the_calls() {
    let t = page(
        r#"
        function pixels(draw) { ctx.clearRect(0, 0, 20, 20); ctx.fillStyle = '#000'; draw(); return Array.from(ctx.getImageData(0, 0, 20, 20).data).join(); }
        var cases = [
            ['M2 2 L10 2 L10 10 Z', function (p) { p.moveTo(2, 2); p.lineTo(10, 2); p.lineTo(10, 10); p.closePath(); }],
            ['m 2,2 h 8 v 8 h -8 z', function (p) { p.rect(2, 2, 8, 8); }],
            ['M2 18 Q 10 0 18 18 Z', function (p) { p.moveTo(2, 18); p.quadraticCurveTo(10, 0, 18, 18); p.closePath(); }],
            ['M1 1C5 19 15 -5 19 19z', function (p) { p.moveTo(1, 1); p.bezierCurveTo(5, 19, 15, -5, 19, 19); p.closePath(); }],
            ['M2 10 A 8 8 0 0 1 18 10 Z', function (p) { p.moveTo(2, 10); p.arc(10, 10, 8, Math.PI, 0); p.closePath(); }]
        ];
        cases.forEach(function (c, i) {
            var a = pixels(function () { ctx.fill(new Path2D(c[0])); });
            var b = pixels(function () { var p = new Path2D(); c[1](p); ctx.fill(p); });
            var some = a.split(',').some(function (v, k) { return k % 4 === 3 && v !== '0'; });
            console.log('svg ' + i + ' ' + (a === b) + ' ' + some);
        });
        // parsing stops at the first error and keeps what came before
        var half = new Path2D('M0 0 L10 0 L10 10 Z M 12 12 L oops');
        console.log('partial ' + ctx.isPointInPath(half, 8, 2) + ' ' + ctx.isPointInPath(new Path2D('nonsense'), 0, 0) + ' ' + ctx.isPointInPath(new Path2D(''), 0, 0));
        "#,
    );
    ok(&t);
    for i in 0..5 {
        has(&t, &format!("svg {i} true true"));
    }
    has(&t, "partial true false false");
}

#[test]
fn path_methods_ignore_non_finite_numbers_and_throw_where_the_standard_says() {
    let t = page(
        r#"
        var p = new Path2D();
        p.moveTo(NaN, 0); p.lineTo(Infinity, 1); p.rect(0, 0, -Infinity, 3); p.arc(1, 1, NaN, 0, 1);
        p.moveTo(1, 1); p.lineTo(1e300, 1); p.lineTo(1e300, 1e300); p.closePath();
        p.ellipse(5, 5, 1e308, 1e308, 0, 0, 7); p.roundRect(0, 0, 1e308, 1e308, [1e308]);
        ctx.fill(p); ctx.stroke(p);
        console.log('huge ' + ctx.isPointInPath(p, 3, 2) + ' ' + ctx.isPointInStroke(p, NaN, 1));
        try { p.arc(0, 0, -1, 0, 1); } catch (e) { console.log('arc ' + e.name); }
        try { p.ellipse(0, 0, 1, -1, 0, 0, 1); } catch (e) { console.log('ellipse ' + e.name); }
        try { p.arcTo(0, 0, 1, 1, -2); } catch (e) { console.log('arcTo ' + e.name); }
        try { p.roundRect(0, 0, 5, 5, [1, 2, 3, 4, 5]); } catch (e) { console.log('radii ' + e.name); }
        try { p.roundRect(0, 0, 5, 5, -1); } catch (e) { console.log('negative ' + e.name); }
        var r = new Path2D(); r.roundRect(2, 2, 10, 10, [4]);
        var more = new Path2D(); more.moveTo(2, 2); more.arcTo(15, 2, 15, 10, 3); more.ellipse(15, 15, 3, 2, 0.5, 0, Math.PI); ctx.fill(more);
        console.log('round ' + ctx.isPointInPath(r, 7, 7) + ' ' + ctx.isPointInPath(r, 2.2, 2.2));
        // a path object of something else, or a stale one, draws nothing
        ctx.clearRect(0, 0, 20, 20);
        ctx.fill({ _path: 999999 });
        console.log('stale ' + px(10, 10));
        "#,
    );
    ok(&t);
    has(&t, "huge true false");
    has(&t, "arc IndexSizeError");
    has(&t, "ellipse IndexSizeError");
    has(&t, "arcTo IndexSizeError");
    has(&t, "radii RangeError");
    has(&t, "negative RangeError");
    has(&t, "round true false");
    has(&t, "stale 0,0,0,0");
}

#[test]
fn matrix_arithmetic_matches_values_computed_by_hand() {
    let t = page(
        r#"
        var A = new DOMMatrix([1, 2, 3, 4, 5, 6]), B = new DOMMatrix([7, 8, 9, 10, 11, 12]);
        console.log('mul ' + A.multiply(B) + ' ' + B.multiply(A) + ' ' + A);
        console.log('pre ' + new DOMMatrix([1, 2, 3, 4, 5, 6]).preMultiplySelf(B));
        var m = new DOMMatrix().translate(10, 20).scale(2);
        var p = m.transformPoint({ x: 1, y: 1 });
        console.log('ts ' + m + ' ' + p.x + ',' + p.y + ',' + p.z + ',' + p.w + ' ' + (p instanceof DOMPoint));
        console.log('rot ' + new DOMMatrix().rotate(90) + ' ' + new DOMMatrix().rotate(180) + ' ' + new DOMMatrix().rotateFromVector(0, 1));
        console.log('skew ' + new DOMMatrix().skewX(45).toFloat64Array().slice(4, 6).join() + ' ' + new DOMMatrix().skewY(45).toFloat64Array().slice(0, 2).join());
        console.log('origin ' + new DOMMatrix().scale(2, 3, 1, 5, 5));
        var inv = new DOMMatrix([2, 0, 0, 4, 6, 8]).inverse();
        console.log('inv ' + inv + ' ' + new DOMMatrix([2, 0, 0, 4, 6, 8]).multiply(inv).isIdentity);
        var bad = new DOMMatrix([1, 2, 2, 4, 0, 0]).inverse();
        console.log('singular ' + isNaN(bad.a) + ' ' + bad.is2D);
        var r = new DOMMatrix().rotateAxisAngle(1, 0, 0, 90);
        console.log('3d ' + r.is2D + ' ' + Array.from(r.toFloat32Array()).join() + ' ' + new DOMMatrix().translate(0, 0, 5).is2D);
        var q = r.transformPoint(new DOMPoint(0, 1, 0));
        console.log('3dpt ' + q.x + ',' + q.y + ',' + q.z);
        var t3 = new DOMMatrix().translate(1, 2, 3).scale3d(2);
        var back = t3.multiply(t3.inverse());
        console.log('inv3d ' + back.isIdentity + ' ' + t3);
        console.log('flip ' + new DOMMatrix([1, 2, 3, 4, 5, 6]).flipX() + ' ' + new DOMMatrix([1, 2, 3, 4, 5, 6]).flipY());
        console.log('ident ' + new DOMMatrix().isIdentity + ' ' + new DOMMatrixReadOnly().is2D + ' ' + new DOMMatrix([1, 0, 0, 1, 0, 0]).isIdentity);
        var w = new DOMMatrix(); w.m13 = 0; var was = w.is2D; w.m33 = 2;
        console.log('set ' + was + ' ' + w.is2D + ' ' + w.m33);
        w = new DOMMatrix(); w.a = 3; w.f = 4;
        console.log('alias ' + w.m11 + ' ' + w.m42 + ' ' + w);
        var ro = new DOMMatrixReadOnly([1, 2, 3, 4, 5, 6]);
        ro.a = 9;
        console.log('readonly ' + ro.a + ' ' + (ro.translate(1, 1) instanceof DOMMatrix) + ' ' + (typeof ro.translateSelf));
        "#,
    );
    ok(&t);
    has(&t, "mul matrix(31, 46, 39, 58, 52, 76) matrix(25, 28, 57, 64, 100, 112) matrix(1, 2, 3, 4, 5, 6)");
    has(&t, "pre matrix(25, 28, 57, 64, 100, 112)");
    has(&t, "ts matrix(2, 0, 0, 2, 10, 20) 12,22,0,1 true");
    has(&t, "rot matrix(0, 1, -1, 0, 0, 0) matrix(-1, 0, 0, -1, 0, 0) matrix(0, 1, -1, 0, 0, 0)");
    has(&t, "skew 0.9999999999999999,1 1,0.9999999999999999");
    has(&t, "origin matrix(2, 0, 0, 3, -5, -10)");
    has(&t, "inv matrix(0.5, 0, 0, 0.25, -3, -2) true");
    has(&t, "singular true false");
    has(&t, "3d false 1,0,0,0,0,0,1,0,0,-1,0,0,0,0,0,1 false");
    has(&t, "3dpt 0,0,1");
    has(&t, "inv3d true matrix3d(2, 0, 0, 0, 0, 2, 0, 0, 0, 0, 2, 0, 1, 2, 3, 1)");
    has(&t, "flip matrix(-1, -2, 3, 4, 5, 6) matrix(1, 2, -3, -4, 5, 6)");
    has(&t, "ident true true true");
    has(&t, "set true false 2");
    has(&t, "alias 3 4 matrix(3, 0, 0, 1, 0, 4)");
    has(&t, "readonly 1 true undefined");
}

#[test]
fn matrices_from_css_strings_dictionaries_and_arrays() {
    let t = page(
        r#"
        console.log('css ' + new DOMMatrix('translate(10px, 20px) rotate(90deg) scale(2)') + ' ' + new DOMMatrix('none') + ' ' + new DOMMatrix(''));
        console.log('units ' + new DOMMatrix('rotate(0.25turn)') + ' ' + new DOMMatrix('rotate(100grad)') + ' ' + new DOMMatrix('translateX(5px) translateY(-1.5e1px)'));
        var m3 = new DOMMatrix('matrix3d(1,0,0,0, 0,1,0,0, 0,0,1,0, 4,5,6,1)');
        console.log('m3d ' + m3.is2D + ' ' + m3.m43 + ' ' + new DOMMatrix('translateZ(0px)').is2D + ' ' + new DOMMatrix('perspective(100px)').m34);
        console.log('skew ' + new DOMMatrix('skew(45deg, 0)').c.toFixed(6) + ' ' + new DOMMatrix('matrix(1, 2, 3, 4, 5, 6)'));
        ['translate(1em)', 'rotate(45)', 'scale(1px)', 'frobnicate(1)', 'translate(1px', 'matrix(1,2,3)', 'translate(10%)'].forEach(function (s) {
            try { new DOMMatrix(s); console.log('no error ' + s); } catch (e) { console.log('bad ' + s + ' ' + e.name); }
        });
        try { new DOMMatrix([1, 2, 3]); } catch (e) { console.log('len ' + e.name); }
        var s = new DOMMatrix(); s.setMatrixValue('translate(3px, 4px)');
        console.log('setval ' + s + ' ' + new DOMMatrix(new DOMMatrix([1, 2, 3, 4, 5, 6])));
        console.log('from ' + DOMMatrix.fromMatrix({ a: 2, m22: 3, e: 4 }) + ' ' + DOMMatrix.fromMatrix({ m33: 2 }).is2D + ' ' + (DOMMatrixReadOnly.fromMatrix() instanceof DOMMatrix));
        try { DOMMatrix.fromMatrix({ a: 1, m11: 2 }); } catch (e) { console.log('fromMatrix ' + e.name); }
        try { DOMMatrix.fromMatrix({ m13: 1, is2D: true }); } catch (e) { console.log('is2D ' + e.name); }
        console.log('f32 ' + DOMMatrix.fromFloat32Array(new Float32Array([1, 0, 0, 1, 7, 8])) + ' ' + DOMMatrix.fromFloat64Array(new Float64Array(16)).is2D);
        var j = new DOMMatrix([1, 2, 3, 4, 5, 6]).toJSON();
        console.log('json ' + j.a + j.m41 + j.m44 + ' ' + j.is2D + ' ' + j.isIdentity);
        try { String(new DOMMatrix([NaN, 0, 0, 1, 0, 0])); } catch (e) { console.log('nan ' + e.name); }
        console.log('webkit ' + (WebKitCSSMatrix === DOMMatrix) + ' ' + Object.prototype.toString.call(new DOMMatrix()));
        "#,
    );
    ok(&t);
    has(&t, "css matrix(0, 2, -2, 0, 10, 20) matrix(1, 0, 0, 1, 0, 0) matrix(1, 0, 0, 1, 0, 0)");
    has(&t, "units matrix(0, 1, -1, 0, 0, 0) matrix(0, 1, -1, 0, 0, 0) matrix(1, 0, 0, 1, 5, -15)");
    has(&t, "m3d false 6 false -0.01");
    has(&t, "skew 1.000000 matrix(1, 2, 3, 4, 5, 6)");
    for s in ["translate(1em)", "rotate(45)", "scale(1px)", "frobnicate(1)", "translate(1px", "matrix(1,2,3)", "translate(10%)"] {
        has(&t, &format!("bad {s} SyntaxError"));
    }
    has(&t, "len TypeError");
    has(&t, "setval matrix(1, 0, 0, 1, 3, 4) matrix(1, 2, 3, 4, 5, 6)");
    has(&t, "from matrix(2, 0, 0, 3, 4, 0) false false");
    has(&t, "fromMatrix TypeError");
    has(&t, "is2D TypeError");
    has(&t, "f32 matrix(1, 0, 0, 1, 7, 8) false");
    has(&t, "json 151 true false");
    has(&t, "nan InvalidStateError");
    has(&t, "webkit true [object DOMMatrix]");
}

#[test]
fn points_rects_quads_and_the_context_transform() {
    let t = page(
        r#"
        var pt = new DOMPoint(1, 2);
        var moved = pt.matrixTransform(new DOMMatrix().translate(10, 10));
        pt.x = 5;
        console.log('point ' + pt.x + ',' + pt.y + ',' + pt.z + ',' + pt.w + ' ' + moved.x + ',' + moved.y + ' ' + JSON.stringify(DOMPointReadOnly.fromPoint({ y: 3 })));
        var ro = new DOMPointReadOnly(1, 1); ro.x = 7;
        console.log('ropoint ' + ro.x + ' ' + (pt instanceof DOMPointReadOnly));
        var r = new DOMRect(10, 20, -4, 6);
        console.log('rect ' + r.left + ' ' + r.right + ' ' + r.top + ' ' + r.bottom + ' ' + JSON.stringify(r));
        r.width = 4;
        console.log('rect2 ' + r.right + ' ' + (r instanceof DOMRectReadOnly) + ' ' + DOMRect.fromRect({ width: 2 }).width + ' ' + new DOMRectReadOnly().height);
        var quad = DOMQuad.fromRect({ x: 1, y: 2, width: 3, height: 4 });
        var b = quad.getBounds();
        console.log('quad ' + quad.p3.x + ',' + quad.p3.y + ' ' + b.x + ',' + b.y + ',' + b.width + ',' + b.height + ' ' + (quad.p1 === quad.p1));
        var bounds = new DOMQuad({ x: 0, y: 5 }, { x: 5, y: 0 }, { x: 10, y: 5 }, { x: 5, y: 10 }).getBounds();
        console.log('diamond ' + bounds.width + 'x' + bounds.height);
        // the 2D context's transform as a DOMMatrix
        ctx.translate(3, 4); ctx.scale(2, 2);
        var tm = ctx.getTransform();
        console.log('get ' + (tm instanceof DOMMatrix) + ' ' + tm + ' ' + tm.is2D);
        tm.e = 100;
        console.log('copy ' + ctx.getTransform().e);
        ctx.setTransform(new DOMMatrix([2, 0, 0, 2, 1, 1]));
        console.log('set ' + ctx.getTransform());
        ctx.setTransform({ m11: 3, m22: 3 });
        console.log('dict ' + ctx.getTransform());
        try { ctx.setTransform({ a: 1, m11: 2 }); } catch (e) { console.log('mismatch ' + e.name + ' ' + ctx.getTransform()); }
        ctx.setTransform({ a: NaN });
        console.log('nan ' + ctx.getTransform());
        ctx.setTransform();
        console.log('reset ' + ctx.getTransform().isIdentity);
        // a pattern's transform takes a matrix too
        var src = document.createElement('canvas'); src.width = 2; src.height = 1;
        var sc = src.getContext('2d'); sc.fillStyle = '#f00'; sc.fillRect(0, 0, 1, 1); sc.fillStyle = '#0f0'; sc.fillRect(1, 0, 1, 1);
        var pat = ctx.createPattern(src, 'repeat');
        pat.setTransform(new DOMMatrix().translate(1, 0));
        ctx.fillStyle = pat; ctx.fillRect(0, 0, 2, 1);
        console.log('pattern ' + px(0, 0) + ' ' + px(1, 0));
        // an element's box is a DOMRect with the fields it always had
        var box = document.getElementById('c').getBoundingClientRect();
        console.log('box ' + (box instanceof DOMRect) + ' ' + box.width + 'x' + box.height + ' ' + (box.right - box.left) + ' ' + Object.keys(box.toJSON()).sort().join());
        "#,
    );
    ok(&t);
    has(&t, r#"point 5,2,0,1 11,12 {"x":0,"y":3,"z":0,"w":1}"#);
    has(&t, "ropoint 1 true");
    has(&t, r#"rect 6 10 20 26 {"x":10,"y":20,"width":-4,"height":6,"top":20,"right":10,"bottom":26,"left":6}"#);
    has(&t, "rect2 14 true 2 0");
    has(&t, "quad 4,6 1,2,3,4 true");
    has(&t, "diamond 10x10");
    has(&t, "get true matrix(2, 0, 0, 2, 3, 4) true");
    has(&t, "copy 3");
    has(&t, "set matrix(2, 0, 0, 2, 1, 1)");
    has(&t, "dict matrix(3, 0, 0, 3, 0, 0)");
    has(&t, "mismatch TypeError matrix(3, 0, 0, 3, 0, 0)");
    has(&t, "nan matrix(3, 0, 0, 3, 0, 0)");
    has(&t, "reset true");
    has(&t, "pattern 0,255,0,255 255,0,0,255");
    has(&t, "box true 20x20 20 bottom,height,left,right,top,width,x,y");
}
