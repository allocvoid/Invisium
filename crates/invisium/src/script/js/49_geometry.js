// Geometry interfaces: DOMPoint, DOMRect, DOMQuad, DOMMatrix and their read-only forms.
//
// Plain script with no document and no natives, so a worker scope can include this file as it
// is (the standard makes a DOMMatrix built from a CSS string throw TypeError in a worker).
// A matrix is 16 numbers in the order m11, m12, m13, m14, m21, ... m44 (column by column:
// a point (x, y, z, w) maps to x' = m11 x + m21 y + m31 z + m41 w, and so on), plus is2D.

var GEO = Symbol('geometry');
// Where there is no document (a worker): some members behave otherwise there.
function geoNoDocument() { return typeof document === 'undefined' || document === null; }
var IDENTITY16 = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
// a..f in the 16 numbers
var M2D = [0, 1, 4, 5, 12, 13];
var MNAMES = ['m11', 'm12', 'm13', 'm14', 'm21', 'm22', 'm23', 'm24', 'm31', 'm32', 'm33', 'm34', 'm41', 'm42', 'm43', 'm44'];

// the private slot: a non-enumerable own property (spreading or assigning a rect copies nothing)
function geoSlot(o, v) { defineProp(o, GEO, { value: v, writable: true, configurable: true }); }
function geoNum(v, d) { return v === undefined ? d : +v; }
function geoAccessors(proto, names, slot, writable) {
  names.forEach(function (name, i) {
    var at = slot ? slot[i] : i;
    defineProp(proto, name, {
      get: function () { return this[GEO][at]; },
      set: writable ? function (v) { this[GEO][at] = +v; } : undefined,
      enumerable: true, configurable: true
    });
  });
}
function geoDict(o, what) {
  if (o === undefined || o === null) return {};
  if (typeof o !== 'object' && typeof o !== 'function') throw new TypeError("Failed to convert value to '" + what + "'.");
  return o;
}

// ───────────── points ─────────────

class DOMPointReadOnly {
  constructor(x, y, z, w) { geoSlot(this, [geoNum(x, 0), geoNum(y, 0), geoNum(z, 0), geoNum(w, 1)]); }
  static fromPoint(o) { o = geoDict(o, 'DOMPointInit'); return new this(o.x, o.y, o.z, o.w); }
  matrixTransform(m) { return geoMatrixFrom(m).transformPoint(this); }
  toJSON() { var p = this[GEO]; return { x: p[0], y: p[1], z: p[2], w: p[3] }; }
}
class DOMPoint extends DOMPointReadOnly {}
geoAccessors(DOMPointReadOnly.prototype, ['x', 'y', 'z', 'w'], null, false);
geoAccessors(DOMPoint.prototype, ['x', 'y', 'z', 'w'], null, true);

// ───────────── rectangles ─────────────

class DOMRectReadOnly {
  constructor(x, y, width, height) { geoSlot(this, [geoNum(x, 0), geoNum(y, 0), geoNum(width, 0), geoNum(height, 0)]); }
  static fromRect(o) { o = geoDict(o, 'DOMRectInit'); return new this(o.x, o.y, o.width, o.height); }
  get top() { var r = this[GEO]; return Math.min(r[1], r[1] + r[3]); }
  get right() { var r = this[GEO]; return Math.max(r[0], r[0] + r[2]); }
  get bottom() { var r = this[GEO]; return Math.max(r[1], r[1] + r[3]); }
  get left() { var r = this[GEO]; return Math.min(r[0], r[0] + r[2]); }
  toJSON() {
    return { x: this.x, y: this.y, width: this.width, height: this.height, top: this.top, right: this.right, bottom: this.bottom, left: this.left };
  }
}
class DOMRect extends DOMRectReadOnly {}
geoAccessors(DOMRectReadOnly.prototype, ['x', 'y', 'width', 'height'], null, false);
geoAccessors(DOMRect.prototype, ['x', 'y', 'width', 'height'], null, true);

// getClientRects(): a list of rects (length, item(i), index access, iterable)
class DOMRectList {
  constructor() { throw new TypeError("Failed to construct 'DOMRectList': Illegal constructor"); }
  get length() { return this[GEO].length; }
  item(i) { var r = this[GEO][i >>> 0]; return r === undefined ? null : r; }
  [Symbol.iterator]() { return this[GEO][Symbol.iterator](); }
}
function geoRectList(rects) {
  var l = Object.create(DOMRectList.prototype);
  geoSlot(l, rects);
  for (var i = 0; i < rects.length; i++) defineProp(l, i, { value: rects[i], enumerable: true, configurable: true });
  return l;
}

// ───────────── quads ─────────────

class DOMQuad {
  constructor(p1, p2, p3, p4) {
    geoSlot(this, [DOMPoint.fromPoint(p1), DOMPoint.fromPoint(p2), DOMPoint.fromPoint(p3), DOMPoint.fromPoint(p4)]);
  }
  static fromRect(r) {
    r = geoDict(r, 'DOMRectInit');
    var x = geoNum(r.x, 0), y = geoNum(r.y, 0), w = geoNum(r.width, 0), h = geoNum(r.height, 0);
    return new DOMQuad({ x: x, y: y }, { x: x + w, y: y }, { x: x + w, y: y + h }, { x: x, y: y + h });
  }
  static fromQuad(q) { q = geoDict(q, 'DOMQuadInit'); return new DOMQuad(q.p1, q.p2, q.p3, q.p4); }
  getBounds() {
    var p = this[GEO];
    var xs = [p[0].x, p[1].x, p[2].x, p[3].x], ys = [p[0].y, p[1].y, p[2].y, p[3].y];
    var x0 = Math.min.apply(null, xs), y0 = Math.min.apply(null, ys);
    return new DOMRect(x0, y0, Math.max.apply(null, xs) - x0, Math.max.apply(null, ys) - y0);
  }
  toJSON() { return { p1: this.p1, p2: this.p2, p3: this.p3, p4: this.p4 }; }
}
['p1', 'p2', 'p3', 'p4'].forEach(function (name, i) {
  defineProp(DOMQuad.prototype, name, { get: function () { return this[GEO][i]; }, enumerable: true, configurable: true });
});

// ───────────── matrices ─────────────

// a x b (b applies first)
function geoMul(a, b) {
  var out = new Array(16);
  for (var c = 0; c < 4; c++) {
    for (var r = 0; r < 4; r++) {
      out[c * 4 + r] = a[r] * b[c * 4] + a[4 + r] * b[c * 4 + 1] + a[8 + r] * b[c * 4 + 2] + a[12 + r] * b[c * 4 + 3];
    }
  }
  return out;
}
function geo2d(a, b, c, d, e, f) { return [a, b, 0, 0, c, d, 0, 0, 0, 0, 1, 0, e, f, 0, 1]; }
function geoTranslate(x, y, z) { return [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, y, z, 1]; }
function geoScale(x, y, z) { return [x, 0, 0, 0, 0, y, 0, 0, 0, 0, z, 0, 0, 0, 0, 1]; }
var DEG = Math.PI / 180;
// rotation by `deg` degrees about the axis (x, y, z) (CSS Transforms' rotate3d)
function geoRotate(x, y, z, deg) {
  var len = Math.sqrt(x * x + y * y + z * z);
  if (!(len > 0) || !isFinite(len)) return IDENTITY16.slice();
  x /= len; y /= len; z /= len;
  var half = deg * DEG / 2, sc = Math.sin(half) * Math.cos(half), sq = Math.sin(half) * Math.sin(half);
  // exact answers for the axis-aligned rotations by multiples of 90 degrees
  if (deg % 90 === 0) { var q = ((deg / 90) % 4 + 4) % 4; sc = [0, 0.5, 0, -0.5][q]; sq = [0, 0.5, 1, 0.5][q]; }
  return [
    1 - 2 * (y * y + z * z) * sq, 2 * (x * y * sq + z * sc), 2 * (x * z * sq - y * sc), 0,
    2 * (x * y * sq - z * sc), 1 - 2 * (x * x + z * z) * sq, 2 * (y * z * sq + x * sc), 0,
    2 * (x * z * sq + y * sc), 2 * (y * z * sq - x * sc), 1 - 2 * (x * x + y * y) * sq, 0,
    0, 0, 0, 1
  ];
}
function geoInvert(m, is2D) {
  if (is2D) {
    var a = m[0], b = m[1], c = m[4], d = m[5], e = m[12], f = m[13], det = a * d - b * c;
    if (det === 0 || !isFinite(det)) return null;
    return geo2d(d / det, -b / det, -c / det, a / det, (c * f - d * e) / det, (b * e - a * f) / det);
  }
  var inv = new Array(16);
  inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15] + m[9] * m[7] * m[14] + m[13] * m[6] * m[11] - m[13] * m[7] * m[10];
  inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15] - m[8] * m[7] * m[14] - m[12] * m[6] * m[11] + m[12] * m[7] * m[10];
  inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15] + m[8] * m[7] * m[13] + m[12] * m[5] * m[11] - m[12] * m[7] * m[9];
  inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14] - m[8] * m[6] * m[13] - m[12] * m[5] * m[10] + m[12] * m[6] * m[9];
  inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15] - m[9] * m[3] * m[14] - m[13] * m[2] * m[11] + m[13] * m[3] * m[10];
  inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15] + m[8] * m[3] * m[14] + m[12] * m[2] * m[11] - m[12] * m[3] * m[10];
  inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15] - m[8] * m[3] * m[13] - m[12] * m[1] * m[11] + m[12] * m[3] * m[9];
  inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14] + m[8] * m[2] * m[13] + m[12] * m[1] * m[10] - m[12] * m[2] * m[9];
  inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15] + m[5] * m[3] * m[14] + m[13] * m[2] * m[7] - m[13] * m[3] * m[6];
  inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15] - m[4] * m[3] * m[14] - m[12] * m[2] * m[7] + m[12] * m[3] * m[6];
  inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15] + m[4] * m[3] * m[13] + m[12] * m[1] * m[7] - m[12] * m[3] * m[5];
  inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14] - m[4] * m[2] * m[13] - m[12] * m[1] * m[6] + m[12] * m[2] * m[5];
  inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11] - m[5] * m[3] * m[10] - m[9] * m[2] * m[7] + m[9] * m[3] * m[6];
  inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11] + m[4] * m[3] * m[10] + m[8] * m[2] * m[7] - m[8] * m[3] * m[6];
  inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11] - m[4] * m[3] * m[9] - m[8] * m[1] * m[7] + m[8] * m[3] * m[5];
  inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10] + m[4] * m[2] * m[9] + m[8] * m[1] * m[6] - m[8] * m[2] * m[5];
  var det4 = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
  if (det4 === 0 || !isFinite(det4)) return null;
  for (var i = 0; i < 16; i++) inv[i] /= det4;
  return inv;
}

function geoSyntax(s) { return new DOMException("Failed to parse '" + s + "' as a transform list.", 'SyntaxError'); }

// A CSS <transform-list> (absolute lengths in px only, as the standard asks) → { m, d2 }.
function geoParse(text) {
  var s = String(text).trim(), m = IDENTITY16.slice(), d2 = true;
  if (s === '' || s.toLowerCase() === 'none') return { m: m, d2: true };
  var fn = /^([a-zA-Z0-9]+)\(([^()]*)\)\s*/, num = /^([+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?)([a-zA-Z%]*)$/;
  var rest = s;
  // a value: kind 'n' (number), 'l' (length) or 'a' (angle)
  var value = function (txt, kind) {
    var g = num.exec(txt.trim());
    if (!g) throw geoSyntax(s);
    var v = +g[1], unit = g[2].toLowerCase();
    if (kind === 'n') { if (unit) throw geoSyntax(s); return v; }
    if (unit === '') { if (v !== 0) throw geoSyntax(s); return 0; }
    if (kind === 'l') { if (unit !== 'px') throw geoSyntax(s); return v; }
    if (unit === 'deg') return v;
    if (unit === 'rad') return v / DEG;
    if (unit === 'grad') return v * 0.9;
    if (unit === 'turn') return v * 360;
    throw geoSyntax(s);
  };
  var steps = 0;
  while (rest.length) {
    var g = fn.exec(rest);
    if (!g || ++steps > 1000) throw geoSyntax(s);
    rest = rest.slice(g[0].length);
    var name = g[1].toLowerCase(), args = g[2].trim() === '' ? [] : g[2].split(',');
    var nargs = function (lo, hi) { if (args.length < lo || args.length > hi) throw geoSyntax(s); };
    var t;
    switch (name) {
      case 'matrix': nargs(6, 6); t = args.map(function (a) { return value(a, 'n'); }); t = geo2d(t[0], t[1], t[2], t[3], t[4], t[5]); break;
      case 'matrix3d': nargs(16, 16); t = args.map(function (a) { return value(a, 'n'); }); d2 = false; break;
      case 'translate': nargs(1, 2); t = geoTranslate(value(args[0], 'l'), args.length > 1 ? value(args[1], 'l') : 0, 0); break;
      case 'translatex': nargs(1, 1); t = geoTranslate(value(args[0], 'l'), 0, 0); break;
      case 'translatey': nargs(1, 1); t = geoTranslate(0, value(args[0], 'l'), 0); break;
      case 'translatez': nargs(1, 1); t = geoTranslate(0, 0, value(args[0], 'l')); d2 = false; break;
      case 'translate3d': nargs(3, 3); t = geoTranslate(value(args[0], 'l'), value(args[1], 'l'), value(args[2], 'l')); d2 = false; break;
      case 'scale': nargs(1, 2); var sx = value(args[0], 'n'); t = geoScale(sx, args.length > 1 ? value(args[1], 'n') : sx, 1); break;
      case 'scalex': nargs(1, 1); t = geoScale(value(args[0], 'n'), 1, 1); break;
      case 'scaley': nargs(1, 1); t = geoScale(1, value(args[0], 'n'), 1); break;
      case 'scalez': nargs(1, 1); t = geoScale(1, 1, value(args[0], 'n')); d2 = false; break;
      case 'scale3d': nargs(3, 3); t = geoScale(value(args[0], 'n'), value(args[1], 'n'), value(args[2], 'n')); d2 = false; break;
      case 'rotate': case 'rotatez': nargs(1, 1); t = geoRotate(0, 0, 1, value(args[0], 'a')); if (name === 'rotatez') d2 = false; break;
      case 'rotatex': nargs(1, 1); t = geoRotate(1, 0, 0, value(args[0], 'a')); d2 = false; break;
      case 'rotatey': nargs(1, 1); t = geoRotate(0, 1, 0, value(args[0], 'a')); d2 = false; break;
      case 'rotate3d': nargs(4, 4); t = geoRotate(value(args[0], 'n'), value(args[1], 'n'), value(args[2], 'n'), value(args[3], 'a')); d2 = false; break;
      case 'skew': nargs(1, 2); t = geo2d(1, args.length > 1 ? Math.tan(value(args[1], 'a') * DEG) : 0, Math.tan(value(args[0], 'a') * DEG), 1, 0, 0); break;
      case 'skewx': nargs(1, 1); t = geo2d(1, 0, Math.tan(value(args[0], 'a') * DEG), 1, 0, 0); break;
      case 'skewy': nargs(1, 1); t = geo2d(1, Math.tan(value(args[0], 'a') * DEG), 0, 1, 0, 0); break;
      case 'perspective':
        nargs(1, 1); t = IDENTITY16.slice(); d2 = false;
        if (args[0].trim().toLowerCase() !== 'none') { var dist = Math.max(value(args[0], 'l'), 1); t[11] = -1 / dist; }
        break;
      default: throw geoSyntax(s);
    }
    m = geoMul(m, t);
  }
  return { m: m, d2: d2 };
}

function geoSame(a, b) { return a === b || (a !== a && b !== b); }

// The 16 numbers and is2D of a DOMMatrixInit (validate and fix up, as the standard says).
function geoInit(o, only2D) {
  o = geoDict(o, only2D ? 'DOMMatrix2DInit' : 'DOMMatrixInit');
  var pairs = [['a', 'm11', 1], ['b', 'm12', 0], ['c', 'm21', 0], ['d', 'm22', 1], ['e', 'm41', 0], ['f', 'm42', 0]];
  var m = IDENTITY16.slice();
  pairs.forEach(function (p, i) {
    var short = o[p[0]], long = o[p[1]];
    if (short !== undefined && long !== undefined && !geoSame(+short, +long)) {
      throw new TypeError("Failed to execute: the '" + p[0] + "' and '" + p[1] + "' members must be equal.");
    }
    m[M2D[i]] = long !== undefined ? +long : short !== undefined ? +short : p[2];
  });
  if (only2D) return { m: m, d2: true };
  var flat = true;
  [[2, 'm13', 0], [3, 'm14', 0], [6, 'm23', 0], [7, 'm24', 0], [8, 'm31', 0], [9, 'm32', 0], [10, 'm33', 1], [11, 'm34', 0], [14, 'm43', 0], [15, 'm44', 1]].forEach(function (q) {
    var v = o[q[1]];
    m[q[0]] = v === undefined ? q[2] : +v;
    if (m[q[0]] !== q[2]) flat = false;
  });
  var is2D = o.is2D;
  if (is2D !== undefined) {
    is2D = !!is2D;
    if (is2D && !flat) throw new TypeError("Failed to execute: is2D is true but the matrix has 3D components.");
  } else {
    is2D = flat;
  }
  return { m: m, d2: is2D };
}

// A DOMMatrix from whatever an argument gives: a matrix, or a DOMMatrixInit dictionary.
function geoMatrixFrom(o) {
  if (o && o[GEO] && o instanceof DOMMatrixReadOnly) return o;
  var r = geoInit(o, false);
  return geoMake(DOMMatrix, r.m, r.d2);
}

function geoMake(C, m, d2) {
  var x = Object.create(C.prototype);
  geoSlot(x, { m: m, d2: d2 });
  return x;
}

// [a, b, c, d, e, f] of a DOMMatrix2DInit (canvas setTransform, pattern setTransform, addPath)
function matrix2D(o) {
  if (o && o[GEO] && o instanceof DOMMatrixReadOnly) {
    var m = o[GEO].m;
    return M2D.map(function (i) { return m[i]; });
  }
  var r = geoInit(o, true);
  return M2D.map(function (i) { return r.m[i]; });
}

function geoFromList(list, what) {
  var v = Array.prototype.slice.call(list).map(Number);
  if (v.length === 6) return { m: geo2d(v[0], v[1], v[2], v[3], v[4], v[5]), d2: true };
  if (v.length === 16) return { m: v, d2: false };
  throw new TypeError("Failed to construct '" + what + "': the sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.");
}

class DOMMatrixReadOnly {
  constructor(init) {
    var r, name = this instanceof DOMMatrix ? 'DOMMatrix' : 'DOMMatrixReadOnly';
    if (init === undefined) r = { m: IDENTITY16.slice(), d2: true };
    else if (init && typeof init === 'object' && init[GEO] && init instanceof DOMMatrixReadOnly) r = { m: init[GEO].m.slice(), d2: init[GEO].d2 };
    else if (init && typeof init === 'object' && (typeof init.length === 'number' || typeof init[Symbol.iterator] === 'function')) r = geoFromList(Array.from(init), name);
    else if (geoNoDocument()) throw new TypeError("Failed to construct '" + name + "': a string cannot be parsed as a transform list in a worker.");
    else r = geoParse(init);
    geoSlot(this, r);
  }
  static fromMatrix(o) { var r = geoInit(o, false); return geoMake(this, r.m, r.d2); }
  static fromFloat32Array(a) {
    if (!(a instanceof Float32Array)) throw new TypeError("Failed to execute 'fromFloat32Array': parameter 1 is not of type 'Float32Array'.");
    var r = geoFromList(a, 'DOMMatrix'); return geoMake(this, r.m, r.d2);
  }
  static fromFloat64Array(a) {
    if (!(a instanceof Float64Array)) throw new TypeError("Failed to execute 'fromFloat64Array': parameter 1 is not of type 'Float64Array'.");
    var r = geoFromList(a, 'DOMMatrix'); return geoMake(this, r.m, r.d2);
  }
  get is2D() { return this[GEO].d2; }
  get isIdentity() {
    var m = this[GEO].m;
    for (var i = 0; i < 16; i++) if (m[i] !== IDENTITY16[i]) return false;
    return true;
  }
  translate(tx, ty, tz) { return geoCopy(this).translateSelf(tx, ty, tz); }
  scale(sx, sy, sz, ox, oy, oz) { return geoCopy(this).scaleSelf(sx, sy, sz, ox, oy, oz); }
  scaleNonUniform(sx, sy) { return geoCopy(this).scaleSelf(geoNum(sx, 1), geoNum(sy, 1), 1, 0, 0, 0); }
  scale3d(s, ox, oy, oz) { return geoCopy(this).scale3dSelf(s, ox, oy, oz); }
  rotate(rx, ry, rz) { return geoCopy(this).rotateSelf(rx, ry, rz); }
  rotateFromVector(x, y) { return geoCopy(this).rotateFromVectorSelf(x, y); }
  rotateAxisAngle(x, y, z, angle) { return geoCopy(this).rotateAxisAngleSelf(x, y, z, angle); }
  skewX(sx) { return geoCopy(this).skewXSelf(sx); }
  skewY(sy) { return geoCopy(this).skewYSelf(sy); }
  multiply(other) { return geoCopy(this).multiplySelf(other); }
  flipX() { return geoCopy(this).multiplySelf(geoMake(DOMMatrix, geo2d(-1, 0, 0, 1, 0, 0), true)); }
  flipY() { return geoCopy(this).multiplySelf(geoMake(DOMMatrix, geo2d(1, 0, 0, -1, 0, 0), true)); }
  inverse() { return geoCopy(this).invertSelf(); }
  transformPoint(p) {
    p = geoDict(p, 'DOMPointInit');
    var x = geoNum(p.x, 0), y = geoNum(p.y, 0), z = geoNum(p.z, 0), w = geoNum(p.w, 1), m = this[GEO].m;
    return new DOMPoint(
      m[0] * x + m[4] * y + m[8] * z + m[12] * w,
      m[1] * x + m[5] * y + m[9] * z + m[13] * w,
      m[2] * x + m[6] * y + m[10] * z + m[14] * w,
      m[3] * x + m[7] * y + m[11] * z + m[15] * w);
  }
  toFloat32Array() { return new Float32Array(this[GEO].m); }
  toFloat64Array() { return new Float64Array(this[GEO].m); }
  toJSON() {
    var o = {}, self = this;
    ['a', 'b', 'c', 'd', 'e', 'f'].concat(MNAMES).forEach(function (k) { o[k] = self[k]; });
    o.is2D = this.is2D; o.isIdentity = this.isIdentity;
    return o;
  }
  toString() {
    var g = this[GEO], m = g.m;
    if (!m.every(isFinite)) throw new DOMException('Cannot be serialized with NaN or Infinity values.', 'InvalidStateError');
    if (g.d2) return 'matrix(' + M2D.map(function (i) { return String(m[i]); }).join(', ') + ')';
    return 'matrix3d(' + m.map(String).join(', ') + ')';
  }
}

function geoCopy(x) { var g = x[GEO]; return geoMake(DOMMatrix, g.m.slice(), g.d2); }

class DOMMatrix extends DOMMatrixReadOnly {
  multiplySelf(other) {
    var o = geoMatrixFrom(other)[GEO], g = this[GEO];
    g.m = geoMul(g.m, o.m);
    if (!o.d2) g.d2 = false;
    return this;
  }
  preMultiplySelf(other) {
    var o = geoMatrixFrom(other)[GEO], g = this[GEO];
    g.m = geoMul(o.m, g.m);
    if (!o.d2) g.d2 = false;
    return this;
  }
  translateSelf(tx, ty, tz) {
    var g = this[GEO], z = geoNum(tz, 0);
    g.m = geoMul(g.m, geoTranslate(geoNum(tx, 0), geoNum(ty, 0), z));
    if (z !== 0) g.d2 = false;
    return this;
  }
  scaleSelf(sx, sy, sz, ox, oy, oz) {
    var g = this[GEO];
    sx = geoNum(sx, 1); sy = sy === undefined ? sx : +sy; sz = geoNum(sz, 1);
    ox = geoNum(ox, 0); oy = geoNum(oy, 0); oz = geoNum(oz, 0);
    this.translateSelf(ox, oy, oz);
    g.m = geoMul(g.m, geoScale(sx, sy, sz));
    this.translateSelf(-ox, -oy, -oz);
    if (sz !== 1 || oz !== 0) g.d2 = false;
    return this;
  }
  scale3dSelf(s, ox, oy, oz) {
    s = geoNum(s, 1);
    this.scaleSelf(s, s, s, ox, oy, oz);
    if (s !== 1) this[GEO].d2 = false;
    return this;
  }
  rotateSelf(rx, ry, rz) {
    var g = this[GEO];
    if (ry === undefined && rz === undefined) { rz = geoNum(rx, 0); rx = 0; ry = 0; }
    rx = geoNum(rx, 0); ry = geoNum(ry, 0); rz = geoNum(rz, 0);
    if (rz !== 0) g.m = geoMul(g.m, geoRotate(0, 0, 1, rz));
    if (ry !== 0) g.m = geoMul(g.m, geoRotate(0, 1, 0, ry));
    if (rx !== 0) g.m = geoMul(g.m, geoRotate(1, 0, 0, rx));
    if (rx !== 0 || ry !== 0) g.d2 = false;
    return this;
  }
  rotateFromVectorSelf(x, y) {
    x = geoNum(x, 0); y = geoNum(y, 0);
    var g = this[GEO];
    if (x !== 0 || y !== 0) g.m = geoMul(g.m, geoRotate(0, 0, 1, Math.atan2(y, x) / DEG));
    return this;
  }
  rotateAxisAngleSelf(x, y, z, angle) {
    x = geoNum(x, 0); y = geoNum(y, 0); z = geoNum(z, 0); angle = geoNum(angle, 0);
    var g = this[GEO];
    g.m = geoMul(g.m, geoRotate(x, y, z, angle));
    if (x !== 0 || y !== 0) g.d2 = false;
    return this;
  }
  skewXSelf(sx) { var g = this[GEO]; g.m = geoMul(g.m, geo2d(1, 0, Math.tan(geoNum(sx, 0) * DEG), 1, 0, 0)); return this; }
  skewYSelf(sy) { var g = this[GEO]; g.m = geoMul(g.m, geo2d(1, Math.tan(geoNum(sy, 0) * DEG), 0, 1, 0, 0)); return this; }
  invertSelf() {
    var g = this[GEO], inv = geoInvert(g.m, g.d2);
    if (inv) { g.m = inv; } else { g.m = IDENTITY16.map(function () { return NaN; }); g.d2 = false; }
    return this;
  }
  setMatrixValue(text) {
    if (geoNoDocument()) throw new TypeError("Failed to execute 'setMatrixValue': not available in a worker.");
    var r = geoParse(text); this[GEO] = r; return this; }
}

// a..f and m11..m44; on a DOMMatrix, writing a 3D member something other than its 2D value
// makes the matrix 3D
(function () {
  var readOnly = DOMMatrixReadOnly.prototype, writable = DOMMatrix.prototype;
  var names = ['a', 'b', 'c', 'd', 'e', 'f'].concat(MNAMES);
  var slots = M2D.concat(IDENTITY16.map(function (_, i) { return i; }));
  names.forEach(function (name, k) {
    var at = slots[k], flatValue = IDENTITY16[at], is3D = M2D.indexOf(at) < 0;
    var get = function () { return this[GEO].m[at]; };
    defineProp(readOnly, name, { get: get, enumerable: true, configurable: true });
    defineProp(writable, name, {
      get: get,
      set: function (v) {
        var g = this[GEO];
        g.m[at] = +v;
        if (is3D && !(g.m[at] === flatValue)) g.d2 = false;
      },
      enumerable: true, configurable: true
    });
  });
})();
