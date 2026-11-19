// ───────────────────────────── ranges and the selection ─────────────────────────────
// Every Range is a live range of the document (natives in natives_select.rs): its boundary
// points move with the tree as the DOM standard says, whoever changes it. The selection is
// one of those ranges and a direction. Offsets in character data are UTF-16 code units.

(function () {
NO_BUBBLE.selectionchange = 1;
NO_CANCEL.selectionchange = 1;

// Each Range object holds its live range once, through a record { id, ref, freed } that is
// let go of once: when the registry hears the object was collected, or earlier, when
// rangeReclaim finds it dead (cleanup callbacks only run after the script).
var RANGE_HELD = new Set();
var RANGE_GONE = new FinalizationRegistry(function (h) { if (!h.freed) { h.freed = true; RANGE_HELD.delete(h); n.rangeFree(h.id); } });
var RANGE_SINCE_RECLAIM = 0;
// May a reclaim be tried now? Again in a later task (a timer task re-arms it: a chain of
// microtasks stays in one task), after any collection since the last try, or after 1024 more
// ranges were made; so failing `new Range()` calls force at most one collection per task, yet
// a later one finds what became garbage.
var RANGE_RECLAIM_OK = true, RANGE_GC_SEEN = -1;
function rangeRearm() { RANGE_RECLAIM_OK = true; }
function rangeTrack(r, id) {
  var h = { id: id, ref: new WeakRef(r), freed: false };
  RANGE_HELD.add(h);
  RANGE_GONE.register(r, h);
}
// A new live range; when too many are alive, collect garbage once and give back those whose
// Range objects are gone, then try again.
function rangeNewId() {
  var id = n.rangeNew();
  if (id >= 0) {
    RANGE_SINCE_RECLAIM++;
    return id;
  }
  if (RANGE_RECLAIM_OK || RANGE_SINCE_RECLAIM >= 1024 || n.rangeGcCount() !== RANGE_GC_SEEN) {
    RANGE_SINCE_RECLAIM = 0;
    if (RANGE_RECLAIM_OK) {
      RANGE_RECLAIM_OK = false;
      addTimer(rangeRearm, 0, false, []);
    }
    n.rangeCollect();
    RANGE_GC_SEEN = n.rangeGcCount();
    RANGE_HELD.forEach(function (h) {
      if (h.ref.deref() === undefined && !h.freed) { h.freed = true; RANGE_HELD.delete(h); n.rangeFree(h.id); }
    });
    id = n.rangeNew();
    if (id >= 0) return id;
  }
  throw new DOMException('Too many live ranges.', 'NotSupportedError');
}
// the Range objects that stand for live ranges the selection has used (id -> WeakRef)
var RANGE_OBJ = new Map();
var SEL_PENDING = false;

function selChanged() {
  if (SEL_PENDING) return;
  SEL_PENDING = true;
  setTimeout(function () { SEL_PENDING = false; trusted(document, 'selectionchange', { bubbles: false, cancelable: false }); }, 0);
}

function rangeErr(msg, name) { return new DOMException(msg, name); }
function rPts(r) { return n.rangeGet(r._id); }
function rSet(r, sc, so, ec, eo) { if (n.rangeSet(r._id, sc, so, ec, eo)) selChanged(); }
function rootOf(node) { var r = node, p; while ((p = n.parent(r))) r = p; return r; }
function isCD(node) { var k = n.kind(node); return k === 3 || k === 4 || k === 7 || k === 8; }
function needNode(node, what) { if (!(node instanceof Node)) throw new TypeError("Failed to execute '" + what + "': parameter 1 is not of type 'Node'."); }
function inclAncestor(a, b) { for (var x = b; x; x = n.parent(x)) if (x === a) return true; return false; }
function u32(v) { v = Number(v); if (!isFinite(v)) return 0; v = (v < 0 ? Math.ceil(v) : Math.floor(v)) % 4294967296; return v < 0 ? v + 4294967296 : v; }
function cmpP(a, ao, b, bo) { return n.cmpPoints(a, ao, b, bo); }
function commonAncestor(a, b) { for (var x = a; x; x = n.parent(x)) if (inclAncestor(x, b)) return x; return null; }
function childOfAt(parent, desc) { for (var x = desc; x; x = n.parent(x)) if (n.parent(x) === parent) return x; return null; }

// the Range object for live range `id` (made again if script let go of the last one)
function rangeFor(id) {
  var w = RANGE_OBJ.get(id), r = w && w.deref();
  if (r && r._id === id) return r;
  r = Object.create(Range.prototype);
  hide(r, '_id', id);
  n.rangeHold(id);
  rangeTrack(r, id);
  RANGE_OBJ.set(id, new WeakRef(r));
  return r;
}

function checkPoint(node, offset, what) {
  needNode(node, what);
  if (n.kind(node) === 10) throw rangeErr("Failed to execute '" + what + "': The node provided is of type 'DocumentType'.", 'InvalidNodeTypeError');
  offset = u32(offset);
  var len = n.nodeLen(node);
  if (offset > len) throw rangeErr("Failed to execute '" + what + "': The offset " + offset + " is larger than the node's length (" + len + ').', 'IndexSizeError');
  return offset;
}
function parentOf(node, what) {
  needNode(node, what);
  var p = n.parent(node);
  if (!p) throw rangeErr("Failed to execute '" + what + "': the given Node has no parent.", 'InvalidNodeTypeError');
  return p;
}

// extract (clone = false) or clone the range's contents into a fragment, as the standard says
function rangeContents(r, clone) {
  var p = rPts(r), sc = p[0], so = p[1], ec = p[2], eo = p[3];
  var frag = n.createFragment(), c, sub, k;
  if (sc === ec && so === eo) return frag;
  if (sc === ec && isCD(sc)) {
    c = sc.cloneNode(false); c.data = n.text(sc).substring(so, eo); frag.appendChild(c);
    if (!clone) sc.replaceData(so, eo - so, '');
    return frag;
  }
  var common = commonAncestor(sc, ec);
  var first = inclAncestor(sc, ec) ? null : childOfAt(common, sc);
  var last = inclAncestor(ec, sc) ? null : childOfAt(common, ec);
  var contained = [];
  for (k = n.first(common); k; k = n.next(k)) {
    if (k === first || k === last) continue;
    var i = n.nodeIndex(k);
    if (cmpP(common, i, sc, so) >= 0 && cmpP(common, i + 1, ec, eo) <= 0) contained.push(k);
  }
  for (k = 0; k < contained.length; k++) if (n.kind(contained[k]) === 10) throw rangeErr("A doctype cannot be part of a range's contents.", 'HierarchyRequestError');
  var newNode = sc, newOffset = so;
  if (!clone && !inclAncestor(sc, ec)) {
    var ref = sc;
    while (n.parent(ref) && !inclAncestor(n.parent(ref), ec)) ref = n.parent(ref);
    newNode = n.parent(ref); newOffset = n.nodeIndex(ref) + 1;
  }
  if (first) {
    if (isCD(first)) {
      c = first.cloneNode(false); c.data = n.text(sc).substring(so); frag.appendChild(c);
      if (!clone) sc.replaceData(so, n.nodeLen(sc) - so, '');
    } else {
      c = first.cloneNode(false); frag.appendChild(c);
      sub = new Range(); rSet(sub, sc, so, first, n.nodeLen(first));
      c.appendChild(rangeContents(sub, clone));
    }
  }
  for (k = 0; k < contained.length; k++) frag.appendChild(clone ? contained[k].cloneNode(true) : contained[k]);
  if (last) {
    if (isCD(last)) {
      c = last.cloneNode(false); c.data = n.text(ec).substring(0, eo); frag.appendChild(c);
      if (!clone) ec.replaceData(0, eo, '');
    } else {
      c = last.cloneNode(false); frag.appendChild(c);
      sub = new Range(); rSet(sub, last, 0, ec, eo);
      c.appendChild(rangeContents(sub, clone));
    }
  }
  if (!clone) rSet(r, newNode, newOffset, newNode, newOffset);
  return frag;
}

Range = class Range {
  constructor() {
    var id = rangeNewId();
    hide(this, '_id', id);
    rangeTrack(this, id);
  }
  get startContainer() { return rPts(this)[0]; }
  get startOffset() { return rPts(this)[1]; }
  get endContainer() { return rPts(this)[2]; }
  get endOffset() { return rPts(this)[3]; }
  get collapsed() { var p = rPts(this); return p[0] === p[2] && p[1] === p[3]; }
  get commonAncestorContainer() { var p = rPts(this); return commonAncestor(p[0], p[2]); }
  setStart(node, offset) {
    offset = checkPoint(node, offset, 'setStart');
    var p = rPts(this), c = cmpP(node, offset, p[2], p[3]);
    if (c === null || c > 0) rSet(this, node, offset, node, offset); else rSet(this, node, offset, p[2], p[3]);
  }
  setEnd(node, offset) {
    offset = checkPoint(node, offset, 'setEnd');
    var p = rPts(this), c = cmpP(node, offset, p[0], p[1]);
    if (c === null || c < 0) rSet(this, node, offset, node, offset); else rSet(this, p[0], p[1], node, offset);
  }
  setStartBefore(node) { this.setStart(parentOf(node, 'setStartBefore'), n.nodeIndex(node)); }
  setStartAfter(node) { this.setStart(parentOf(node, 'setStartAfter'), n.nodeIndex(node) + 1); }
  setEndBefore(node) { this.setEnd(parentOf(node, 'setEndBefore'), n.nodeIndex(node)); }
  setEndAfter(node) { this.setEnd(parentOf(node, 'setEndAfter'), n.nodeIndex(node) + 1); }
  collapse(toStart) {
    var p = rPts(this);
    if (toStart) rSet(this, p[0], p[1], p[0], p[1]); else rSet(this, p[2], p[3], p[2], p[3]);
  }
  selectNode(node) {
    var parent = parentOf(node, 'selectNode'), i = n.nodeIndex(node);
    rSet(this, parent, i, parent, i + 1);
  }
  selectNodeContents(node) {
    needNode(node, 'selectNodeContents');
    if (n.kind(node) === 10) throw rangeErr("Failed to execute 'selectNodeContents' on 'Range': The node provided is of type 'DocumentType'.", 'InvalidNodeTypeError');
    rSet(this, node, 0, node, n.nodeLen(node));
  }
  compareBoundaryPoints(how, source) {
    how = Number(how);
    if (how !== 0 && how !== 1 && how !== 2 && how !== 3) throw rangeErr("Failed to execute 'compareBoundaryPoints' on 'Range': The comparison method provided must be one of 'START_TO_START', 'START_TO_END', 'END_TO_END', or 'END_TO_START'.", 'NotSupportedError');
    if (!(source instanceof Range)) throw new TypeError("Failed to execute 'compareBoundaryPoints' on 'Range': parameter 2 is not of type 'Range'.");
    var p = rPts(this), q = rPts(source);
    if (rootOf(p[0]) !== rootOf(q[0])) throw rangeErr("Failed to execute 'compareBoundaryPoints' on 'Range': The source range is in a different document than this range.", 'WrongDocumentError');
    switch (how) {
      case 0: return cmpP(p[0], p[1], q[0], q[1]);
      case 1: return cmpP(p[2], p[3], q[0], q[1]);
      case 2: return cmpP(p[2], p[3], q[2], q[3]);
      default: return cmpP(p[0], p[1], q[2], q[3]);
    }
  }
  comparePoint(node, offset) {
    needNode(node, 'comparePoint');
    var p = rPts(this);
    if (rootOf(node) !== rootOf(p[0])) throw rangeErr("Failed to execute 'comparePoint' on 'Range': The node provided and the Range are not in the same tree.", 'WrongDocumentError');
    offset = checkPoint(node, offset, 'comparePoint');
    if (cmpP(node, offset, p[0], p[1]) < 0) return -1;
    if (cmpP(node, offset, p[2], p[3]) > 0) return 1;
    return 0;
  }
  isPointInRange(node, offset) {
    needNode(node, 'isPointInRange');
    var p = rPts(this);
    if (rootOf(node) !== rootOf(p[0])) return false;
    offset = checkPoint(node, offset, 'isPointInRange');
    return cmpP(node, offset, p[0], p[1]) >= 0 && cmpP(node, offset, p[2], p[3]) <= 0;
  }
  intersectsNode(node) {
    needNode(node, 'intersectsNode');
    var p = rPts(this);
    if (rootOf(node) !== rootOf(p[0])) return false;
    var parent = n.parent(node);
    if (!parent) return true;
    var i = n.nodeIndex(node);
    return cmpP(parent, i, p[2], p[3]) < 0 && cmpP(parent, i + 1, p[0], p[1]) > 0;
  }
  cloneRange() { var r = new Range(), p = rPts(this); rSet(r, p[0], p[1], p[2], p[3]); return r; }
  detach() {}
  toString() { return n.rangeText(this._id); }
  getClientRects() {
    var a = n.rangeRects(this._id), out = [];
    for (var i = 0; i + 3 < a.length; i += 4) out.push(new DOMRect(a[i], a[i + 1], a[i + 2], a[i + 3]));
    out.item = function (k) { return this[k] || null; };
    return out;
  }
  getBoundingClientRect() {
    var a = n.rangeRects(this._id);
    if (a.length < 4) return new DOMRect(0, 0, 0, 0);
    var x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (var i = 0; i + 3 < a.length; i += 4) {
      x0 = Math.min(x0, a[i]); y0 = Math.min(y0, a[i + 1]);
      x1 = Math.max(x1, a[i] + a[i + 2]); y1 = Math.max(y1, a[i + 1] + a[i + 3]);
    }
    return new DOMRect(x0, y0, x1 - x0, y1 - y0);
  }
  cloneContents() { return rangeContents(this, true); }
  extractContents() { return rangeContents(this, false); }
  deleteContents() { if (!this.collapsed) rangeContents(this, false); }
  insertNode(node) {
    needNode(node, 'insertNode');
    var p = rPts(this), sc = p[0], so = p[1], k = n.kind(sc);
    if (k === 7 || k === 8 || (k === 3 && !n.parent(sc)) || sc === node) throw rangeErr("Failed to execute 'insertNode' on 'Range': The range start is in a node that cannot hold the new node.", 'HierarchyRequestError');
    var ref = k === 3 ? sc : n.children(sc, false)[so] || null;
    var parent = ref ? n.parent(ref) : sc;
    if (k === 3) { ref = sc.splitText(so); parent = n.parent(ref); }
    if (node === ref) ref = n.next(ref);
    if (n.parent(node)) node.remove();
    var at = ref ? n.nodeIndex(ref) : n.nodeLen(parent);
    at += n.kind(node) === 11 ? n.nodeLen(node) : 1;
    var wasCollapsed = this.collapsed;
    parent.insertBefore(node, ref);
    if (wasCollapsed) { var q = rPts(this); rSet(this, q[0], q[1], parent, at); }
  }
  surroundContents(newParent) {
    needNode(newParent, 'surroundContents');
    var p = rPts(this), common = commonAncestor(p[0], p[2]), x;
    for (x = p[0]; x && x !== common; x = n.parent(x)) if (n.kind(x) !== 3 && !inclAncestor(x, p[2])) throw rangeErr("Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.", 'InvalidStateError');
    for (x = p[2]; x && x !== common; x = n.parent(x)) if (n.kind(x) !== 3 && !inclAncestor(x, p[0])) throw rangeErr("Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.", 'InvalidStateError');
    var k = n.kind(newParent);
    if (k === 9 || k === 10 || k === 11) throw rangeErr("Failed to execute 'surroundContents' on 'Range': The node provided is of an invalid type.", 'InvalidNodeTypeError');
    var frag = this.extractContents();
    while (n.first(newParent)) n.remove(n.first(newParent));
    this.insertNode(newParent);
    newParent.appendChild(frag);
    this.selectNode(newParent);
  }
  createContextualFragment(html) {
    var c = rPts(this)[0];
    var el = n.kind(c) === 1 ? c : n.parent(c);
    if (!el || n.kind(el) !== 1) el = document.body || document.documentElement;
    return n.parse(el, String(html));
  }
};
Range.START_TO_START = 0; Range.START_TO_END = 1; Range.END_TO_END = 2; Range.END_TO_START = 3;
Range.prototype.START_TO_START = 0; Range.prototype.START_TO_END = 1; Range.prototype.END_TO_END = 2; Range.prototype.END_TO_START = 3;

// splitText moves the live ranges' points past the split into the new node
Text.prototype.splitText = function (at) {
  at = u32(at);
  var d = n.text(this);
  if (at > n.nodeLen(this)) throw rangeErr("Failed to execute 'splitText' on 'Text': The offset " + at + " is larger than the Text node's length.", 'IndexSizeError');
  var rest = n.createText(d.slice(at));
  var p = n.parent(this);
  if (p) n.insert(p, rest, n.next(this));
  n.liveSplit(this, rest, at);
  n.setText(this, d.slice(0, at), at, d.length - at, 0);
  return rest;
};

// a point inside a shadow tree, as script outside it sees it: at its host
function retarget(node, off) {
  var r;
  while (node && (r = rootOf(node)) !== document && n.kind(r) === 11 && r.host) {
    off = n.nodeIndex(r.host);
    node = n.parent(r.host);
  }
  return [node, off];
}

class Selection {
  _range() { var id = n.selInfo()[0]; return id < 0 ? null : rangeFor(id); }
  _ends() {
    var info = n.selInfo();
    if (info[0] < 0) return null;
    var p = n.rangeGet(info[0]);
    var s = retarget(p[0], p[1]), e = retarget(p[2], p[3]);
    return info[1] ? [e, s] : [s, e];
  }
  _use(r, backward) { if (r) RANGE_OBJ.set(r._id, new WeakRef(r)); n.selUse(r ? r._id : -1, !!backward); selChanged(); }
  get anchorNode() { var e = this._ends(); return e ? e[0][0] : null; }
  get anchorOffset() { var e = this._ends(); return e ? e[0][1] : 0; }
  get focusNode() { var e = this._ends(); return e ? e[1][0] : null; }
  get focusOffset() { var e = this._ends(); return e ? e[1][1] : 0; }
  get isCollapsed() { var r = this._range(); return !r || r.collapsed; }
  get rangeCount() { return n.selInfo()[0] < 0 ? 0 : 1; }
  get type() { var r = this._range(); return !r ? 'None' : r.collapsed ? 'Caret' : 'Range'; }
  get direction() { var r = this._range(); return !r || r.collapsed ? 'none' : n.selInfo()[1] ? 'backward' : 'forward'; }
  getRangeAt(i) {
    var r = this._range();
    if (!r || Number(i) !== 0) throw rangeErr("Failed to execute 'getRangeAt' on 'Selection': " + i + ' is not a valid index.', 'IndexSizeError');
    return r;
  }
  addRange(r) {
    if (!(r instanceof Range)) throw new TypeError("Failed to execute 'addRange' on 'Selection': parameter 1 is not of type 'Range'.");
    if (this.rangeCount || rootOf(r.startContainer) !== document) return;
    this._use(r, false);
  }
  removeRange(r) {
    if (r !== this._range()) throw rangeErr("Failed to execute 'removeRange' on 'Selection': The given range isn't in document.", 'NotFoundError');
    this._use(null);
  }
  removeAllRanges() { if (this.rangeCount) this._use(null); }
  empty() { this.removeAllRanges(); }
  collapse(node, offset) {
    if (node === null) return this.removeAllRanges();
    offset = checkPoint(node, offset === undefined ? 0 : offset, 'collapse');
    if (rootOf(node) !== document) return;
    var r = new Range();
    rSet(r, node, offset, node, offset);
    this._use(r, false);
  }
  setPosition(node, offset) { return this.collapse(node, offset); }
  collapseToStart() {
    var r = this._range();
    if (!r) throw rangeErr("Failed to execute 'collapseToStart' on 'Selection': there is no selection.", 'InvalidStateError');
    this.collapse(r.startContainer, r.startOffset);
  }
  collapseToEnd() {
    var r = this._range();
    if (!r) throw rangeErr("Failed to execute 'collapseToEnd' on 'Selection': there is no selection.", 'InvalidStateError');
    this.collapse(r.endContainer, r.endOffset);
  }
  extend(node, offset) {
    var info = n.selInfo();
    if (info[0] < 0) throw rangeErr("Failed to execute 'extend' on 'Selection': This Selection object doesn't have any Ranges.", 'InvalidStateError');
    offset = checkPoint(node, offset === undefined ? 0 : offset, 'extend');
    if (rootOf(node) !== document) return;
    var p = n.rangeGet(info[0]), a = info[1] ? [p[2], p[3]] : [p[0], p[1]];
    var r = new Range(), c = cmpP(a[0], a[1], node, offset);
    if (c === null) { rSet(r, node, offset, node, offset); return this._use(r, false); }
    if (c <= 0) { rSet(r, a[0], a[1], node, offset); this._use(r, false); } else { rSet(r, node, offset, a[0], a[1]); this._use(r, true); }
  }
  selectAllChildren(node) {
    needNode(node, 'selectAllChildren');
    if (n.kind(node) === 10) throw rangeErr("Failed to execute 'selectAllChildren' on 'Selection': The node provided is of type 'DocumentType'.", 'InvalidNodeTypeError');
    if (rootOf(node) !== document) return;
    var r = new Range();
    rSet(r, node, 0, node, n.nodeLen(node));
    this._use(r, false);
  }
  setBaseAndExtent(an, ao, fn, fo) {
    ao = checkPoint(an, ao, 'setBaseAndExtent');
    fo = checkPoint(fn, fo, 'setBaseAndExtent');
    if (rootOf(an) !== document || rootOf(fn) !== document) return;
    var r = new Range(), c = cmpP(an, ao, fn, fo);
    if (c <= 0) { rSet(r, an, ao, fn, fo); this._use(r, false); } else { rSet(r, fn, fo, an, ao); this._use(r, true); }
  }
  containsNode(node, partial) {
    needNode(node, 'containsNode');
    var r = this._range();
    if (!r || rootOf(node) !== document) return false;
    var p = rPts(r), parent = n.parent(node), s, e;
    if (parent) { var i = n.nodeIndex(node); s = [parent, i]; e = [parent, i + 1]; } else { s = [node, 0]; e = [node, n.nodeLen(node)]; }
    if (partial) return cmpP(s[0], s[1], p[2], p[3]) < 0 && cmpP(e[0], e[1], p[0], p[1]) > 0;
    return cmpP(s[0], s[1], p[0], p[1]) >= 0 && cmpP(e[0], e[1], p[2], p[3]) <= 0;
  }
  deleteFromDocument() { var r = this._range(); if (r) r.deleteContents(); }
  modify() {}
  toString() { return n.selText(); }
}

SELECTION = new Selection();
})();
