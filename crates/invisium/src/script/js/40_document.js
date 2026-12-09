
// ───────────────────────────── document ─────────────────────────────

var readyState = 'loading';

function createEventByName(name) {
  var table = {
    event: Event, events: Event, htmlevents: Event, customevent: CustomEvent, uievent: UIEvent, uievents: UIEvent,
    mouseevent: MouseEvent, mouseevents: MouseEvent, keyboardevent: KeyboardEvent, focusevent: FocusEvent,
    messageevent: MessageEvent, hashchangeevent: HashChangeEvent, popstateevent: PopStateEvent, errorevent: ErrorEvent
  };
  var C = table[String(name).toLowerCase()];
  if (!C) throw new DOMException('Unknown event interface', 'NotSupportedError');
  return new C('');
}

// Tree walking shared by TreeWalker and NodeIterator.
function nextInTree(root, node) {
  var c = n.first(node);
  if (c) return c;
  while (node && node !== root) {
    var s = n.next(node);
    if (s) return s;
    node = n.parent(node);
  }
  return null;
}
function prevInTree(root, node) {
  if (node === root) return null;
  var s = n.prev(node);
  if (!s) return n.parent(node);
  for (var l = n.last(s); l; l = n.last(s)) s = l;
  return s;
}
// The standard's "filter a node": 1 accept, 2 reject, 3 skip (not shown by whatToShow).
function filterNode(w, node) {
  if ((((w.whatToShow >>> 0) >>> (n.kind(node) - 1)) & 1) === 0) return 3;
  var f = w.filter;
  if (!f) return 1;
  // the standard's "active" flag: a filter that walks the same walker again is an error
  if (w._active) throw new DOMException('The filter is already running', 'InvalidStateError');
  hide(w, '_active', true);
  try {
    return Number(typeof f === 'function' ? f.call(undefined, node) : f.acceptNode(node));
  } finally {
    w._active = false;
  }
}
function walkRoot(root) {
  if (!(root instanceof Node)) throw new TypeError("parameter 1 is not of type 'Node'.");
  return root;
}
class TreeWalker {
  constructor(root, what, filter) { this.root = walkRoot(root); this.whatToShow = what === undefined ? 0xFFFFFFFF : what >>> 0; this.filter = filter || null; this.currentNode = root; }
  parentNode() {
    var t = this.currentNode;
    while (t && t !== this.root) {
      t = n.parent(t);
      if (t && filterNode(this, t) === 1) { this.currentNode = t; return t; }
    }
    return null;
  }
  _children(first) {
    var node = first ? n.first(this.currentNode) : n.last(this.currentNode);
    while (node) {
      var r = filterNode(this, node);
      if (r === 1) { this.currentNode = node; return node; }
      if (r === 3) {
        var c = first ? n.first(node) : n.last(node);
        if (c) { node = c; continue; }
      }
      while (node) {
        var s = first ? n.next(node) : n.prev(node);
        if (s) { node = s; break; }
        var p = n.parent(node);
        if (!p || p === this.root || p === this.currentNode) return null;
        node = p;
      }
    }
    return null;
  }
  firstChild() { return this._children(true); }
  lastChild() { return this._children(false); }
  _siblings(next) {
    var node = this.currentNode;
    if (node === this.root) return null;
    for (;;) {
      var s = next ? n.next(node) : n.prev(node);
      while (s) {
        node = s;
        var r = filterNode(this, node);
        if (r === 1) { this.currentNode = node; return node; }
        s = next ? n.first(node) : n.last(node);
        if (r === 2 || !s) s = next ? n.next(node) : n.prev(node);
      }
      node = n.parent(node);
      if (!node || node === this.root) return null;
      if (filterNode(this, node) === 1) return null;
    }
  }
  nextSibling() { return this._siblings(true); }
  previousSibling() { return this._siblings(false); }
  previousNode() {
    var node = this.currentNode;
    while (node !== this.root) {
      var s = n.prev(node);
      while (s) {
        node = s;
        var r = filterNode(this, node);
        while (r !== 2 && n.last(node)) { node = n.last(node); r = filterNode(this, node); }
        if (r === 1) { this.currentNode = node; return node; }
        s = n.prev(node);
      }
      var p = n.parent(node);
      if (node === this.root || !p) return null;
      node = p;
      if (filterNode(this, node) === 1) { this.currentNode = node; return node; }
    }
    return null;
  }
  nextNode() {
    var node = this.currentNode, r = 1;
    for (;;) {
      while (r !== 2 && n.first(node)) {
        node = n.first(node);
        r = filterNode(this, node);
        if (r === 1) { this.currentNode = node; return node; }
      }
      var s = null;
      for (var t = node; t; t = n.parent(t)) {
        if (t === this.root) return null;
        s = n.next(t);
        if (s) break;
      }
      if (!s) return null;
      node = s;
      r = filterNode(this, node);
      if (r === 1) { this.currentNode = node; return node; }
    }
  }
}
class NodeIterator {
  constructor(root, what, filter) {
    this.root = walkRoot(root); this.whatToShow = what === undefined ? 0xFFFFFFFF : what >>> 0; this.filter = filter || null;
    this.referenceNode = root; this.pointerBeforeReferenceNode = true;
    trackIter(this);
  }
  _traverse(next) {
    var node = this.referenceNode, before = this.pointerBeforeReferenceNode;
    for (;;) {
      if (next) {
        if (!before) { node = nextInTree(this.root, node); if (!node) return null; } else before = false;
      } else if (before) {
        node = prevInTree(this.root, node); if (!node) return null;
      } else before = true;
      if (filterNode(this, node) === 1) break;
    }
    this.referenceNode = node; this.pointerBeforeReferenceNode = before;
    return node;
  }
  nextNode() { return this._traverse(true); }
  previousNode() { return this._traverse(false); }
  detach() {}
}
// The standard's NodeIterator pre-removing steps: before a node leaves the tree, every live
// iterator whose reference node is inside it moves to the next node after it (or, past the
// end, to the last node before it; `first`: the nodes before it are being removed too, in
// order, as when all children go at once). Iterators are held weakly where WeakRef exists.
// At most MAX_ITERS are tracked: past that the oldest half stop being tracked (they still
// work, but a removal no longer moves their reference node). Dead entries are dropped in one
// pass, so the cost of a removal is linear in the tracked iterators, never quadratic.
var ITERS = [], MAX_ITERS = 4096;
function iterOf(e) { return typeof WeakRef === 'function' && e instanceof WeakRef ? e.deref() : e; }
function liveIters() {
  var live = [];
  for (var i = 0; i < ITERS.length; i++) { var it = iterOf(ITERS[i]); if (it) live.push(ITERS[i]); }
  ITERS = live;
}
function trackIter(it) {
  if (ITERS.length >= MAX_ITERS) {
    liveIters();
    if (ITERS.length > MAX_ITERS / 2) ITERS = ITERS.slice(ITERS.length - MAX_ITERS / 2);
  }
  ITERS.push(typeof WeakRef === 'function' ? new WeakRef(it) : it);
}
function insideOf(a, b) { for (var t = b; t; t = n.parent(t)) if (t === a) return true; return false; }
function iterPreRemove(node, first) {
  var dead = false;
  for (var i = 0; i < ITERS.length; i++) {
    var it = iterOf(ITERS[i]);
    if (!it) { dead = true; continue; }
    if (node === it.root || !insideOf(it.root, node) || !insideOf(node, it.referenceNode)) continue;
    if (it.pointerBeforeReferenceNode) {
      var next = null;
      for (var t = node; t && t !== it.root && !next; t = n.parent(t)) next = n.next(t);
      if (next) { it.referenceNode = next; continue; }
      it.pointerBeforeReferenceNode = false;
    }
    var p = first ? null : n.prev(node);
    if (!p) { it.referenceNode = n.parent(node); continue; }
    for (var l = n.last(p); l; l = n.last(p)) p = l;
    it.referenceNode = p;
  }
  if (dead) liveIters();
}
(function () {
  var ins = n.insert, rem = n.remove, setT = n.setText;
  n.insert = function (parent, child, before) {
    if (ITERS.length && child instanceof Node) {
      if (n.kind(child) === 11) { for (var c = n.first(child); c; c = n.next(c)) iterPreRemove(c, true); }
      else if (n.parent(child)) iterPreRemove(child, false);
    }
    return ins(parent, child, before);
  };
  n.remove = function (c) {
    if (ITERS.length && c instanceof Node && n.parent(c)) iterPreRemove(c, false);
    return rem(c);
  };
  // (at, count, added: a character-data replacement, see charReplace; passed on unchanged)
  n.setText = function (node, v, at, count, added) {
    if (ITERS.length && node instanceof Node && n.kind(node) !== 3 && n.kind(node) !== 8) {
      for (var c = n.first(node); c; c = n.next(c)) iterPreRemove(c, true);
    }
    return setT(node, v, at, count, added);
  };
})();
var NodeFilter = {
  FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2,
  SHOW_TEXT: 4, SHOW_CDATA_SECTION: 8, SHOW_ENTITY_REFERENCE: 16, SHOW_ENTITY: 32, SHOW_PROCESSING_INSTRUCTION: 64,
  SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024, SHOW_NOTATION: 2048
};

// A minimal Range: enough for libraries that build fragments or measure nodes with it.
class Range {
  constructor() { this.startContainer = document; this.endContainer = document; this.startOffset = 0; this.endOffset = 0; this.collapsed = true; hide(this, '_node', null); }
  get commonAncestorContainer() { return this._node || document; }
  setStart(node, off) { this.startContainer = node; this.startOffset = off; }
  setEnd(node, off) { this.endContainer = node; this.endOffset = off; }
  setStartBefore(node) { this._node = node; }
  setStartAfter(node) { this._node = node; }
  setEndBefore(node) { this._node = node; }
  setEndAfter(node) { this._node = node; }
  selectNode(node) { this._node = node; this.collapsed = false; }
  selectNodeContents(node) { this._node = node; this.collapsed = false; }
  collapse() { this.collapsed = true; }
  cloneRange() { var r = new Range(); r._node = this._node; return r; }
  detach() {}
  createContextualFragment(html) { return n.parse(this._node && n.kind(this._node) === 1 ? this._node : document.body || document.documentElement, String(html)); }
  getBoundingClientRect() { return this._node && n.kind(this._node) === 1 ? this._node.getBoundingClientRect() : new DOMRect(0, 0, 0, 0); }
  getClientRects() { return geoRectList([]); }
  deleteContents() { var node = this._node, c; if (node) while ((c = n.first(node))) n.remove(c); }
  toString() { return this._node ? n.text(this._node) || '' : ''; }
}
var SELECTION = {
  rangeCount: 0, isCollapsed: true, anchorNode: null, focusNode: null, anchorOffset: 0, focusOffset: 0, type: 'None',
  getRangeAt: function () { return new Range(); }, removeAllRanges: function () {}, addRange: function () {},
  collapse: function () {}, toString: function () { return ''; }, empty: function () {}, selectAllChildren: function () {}
};

class Document extends Node {
  getAnimations() { return animationsOf(null, true); }
  get timeline() { return documentTimeline; }
  get documentElement() { return n.special(0); }
  get head() { return n.special(1); }
  get body() { return n.special(2); }
  set body(v) { var old = n.special(2), root = n.special(0); if (old) n.remove(old); if (root) n.insert(root, v, null); }
  get title() { return n.title(); }
  set title(v) { n.setTitle(String(v)); }
  get URL() { return n.url(); }
  get documentURI() { return n.url(); }
  get location() { return location; }
  set location(v) { n.navigate(String(v), false); }
  get domain() { return location.hostname; }
  set domain(v) {}
  get referrer() { return ''; }
  get cookie() { return n.cookie(); }
  set cookie(v) { n.setCookie(String(v)); }
  get readyState() { return readyState; }
  get characterSet() { return 'UTF-8'; }
  get charset() { return 'UTF-8'; }
  get inputEncoding() { return 'UTF-8'; }
  get contentType() { return 'text/html'; }
  get compatMode() { return 'CSS1Compat'; }
  get doctype() { var c = n.first(this); return c && n.kind(c) === 10 ? c : null; }
  get defaultView() { return g; }
  get hidden() { return false; }
  get visibilityState() { return 'visible'; }
  get activeElement() { var a = n.active(); return a ? retarget(a, this) : n.special(2); }
  get currentScript() { return n.currentScript(); }
  get scripts() { return nodeList(n.byTag(this, 'script')); }
  get images() { return nodeList(n.byTag(this, 'img')); }
  get forms() { return namedList(n.byTag(this, 'form')); }
  get links() { return nodeList(n.query(this, 'a[href], area[href]', 1)); }
  get styleSheets() { return styleSheetList(this); }
  get scrollingElement() { return n.special(0); }
  get fullscreenElement() { return null; }
  get pictureInPictureElement() { return null; }
  get designMode() { return 'off'; }
  get implementation() { return IMPLEMENTATION; }
  get fonts() {
    var ready = typeof Promise === 'function' ? Promise.resolve() : { then: function (f) { g.setTimeout(f, 0); } };
    return { ready: ready, status: 'loaded', check: function () { return true; }, load: function () { return ready; }, addEventListener: function () {}, removeEventListener: function () {}, forEach: function () {} };
  }

  createElement(name) {
    var s = String(name), def = CE.count ? CE.defs[s.toLowerCase()] : undefined;
    if (!def) return n.createElement(s);
    // a defined custom element is constructed right away
    try {
      var el = new def.ctor();
      if (!(el instanceof Node) || n.kind(el) !== 1) throw new TypeError("The constructor of '" + def.name + "' did not return an element");
      return el;
    } catch (e) {
      reportError(e);
      var failed = n.createElement(s);
      hide(failed, CE_STATE, 'failed');
      return failed;
    }
  }
  createElementNS(ns, name) {
    var u = ns == null ? null : String(ns), s = String(name);
    // plain lower-case HTML names go through createElement (custom elements)
    if (u === 'http://www.w3.org/1999/xhtml' && s.indexOf(':') < 0 && s === s.toLowerCase()) return this.createElement(s);
    return n.createElementNS(u, s);
  }
  createTextNode(data) { return n.createText(String(data)); }
  createComment(data) { return n.createComment(String(data)); }
  createDocumentFragment() { return n.createFragment(); }
  createEvent(name) { return createEventByName(name); }
  createRange() { return new Range(); }
  createTreeWalker(root, what, filter) { return new TreeWalker(root, what, filter); }
  createNodeIterator(root, what, filter) { return new NodeIterator(root, what, filter); }
  createAttribute(name) { return { name: String(name).toLowerCase(), value: '' }; }
  importNode(node, deep) {
    var c = n.clone(node, !!deep);
    if (CE.count) ceUpgradeTree(c);
    return c;
  }
  adoptNode(node) { if (n.parent(node)) n.remove(node); return node; }

  getElementById(id) { return n.byId(String(id)); }
  getElementsByTagName(name) { return nodeList(n.byTag(this, String(name))); }
  getElementsByTagNameNS(ns, name) { return nodeList(n.byTag(this, String(name))); }
  getElementsByClassName(names) { return nodeList(n.byClass(this, String(names))); }
  getElementsByName(name) {
    var all = n.byTag(this, '*'), out = [];
    name = String(name);
    for (var i = 0; i < all.length; i++) if (n.getAttr(all[i], 'name') === name) out.push(all[i]);
    return nodeList(out);
  }
  // (elements in shadow trees are answered as their outermost host, 43_shadow.js)
  elementFromPoint(x, y) { return hitFor(this, n.elementAt(+x || 0, +y || 0)); }
  elementsFromPoint(x, y) { return hitsFor(this, n.elementAt(+x || 0, +y || 0)); }
  getSelection() { return SELECTION; }
  hasFocus() { return true; }
  execCommand() { return false; }
  queryCommandSupported() { return false; }
  write() { n.log(2, 'document.write is not supported; the call was ignored'); }
  writeln() { n.log(2, 'document.write is not supported; the call was ignored'); }
  open() { return this; }
  close() {}
  exitFullscreen() {}
}
methods(Document.prototype, parentNode);
mixGetters(Document.prototype, parentGetters);
handlerProps(Document.prototype);
n.setProto('#document', Document.prototype);

// A document that is not the page: what `createHTMLDocument` and `DOMParser` return. It is a
// detached subtree, so nothing in it is rendered, loaded or run, and writing to it can never
// touch the page.
class InertDocument extends DocumentFragment {
  get nodeType() { return 9; }
  get nodeName() { return '#document'; }
  get documentElement() { return n.children(this, true)[0] || null; }
  get head() { return n.query(this, 'head', 0); }
  get body() { return n.query(this, 'body', 0); }
  get title() { var t = n.query(this, 'title', 0); return t ? n.text(t) : ''; }
  set title(v) {
    var t = n.query(this, 'title', 0), h = this.head;
    if (!t && h) { t = n.createElement('title'); n.insert(h, t, null); }
    if (t) n.setText(t, String(v));
  }
  get defaultView() { return null; }
  get location() { return null; }
  get URL() { return this._url || 'about:blank'; }
  get documentURI() { return this._url || 'about:blank'; }
  get readyState() { return 'complete'; }
  get cookie() { return ''; }
  set cookie(v) {}
  get compatMode() { return 'CSS1Compat'; }
  get contentType() { return 'text/html'; }
  get characterSet() { return 'UTF-8'; }
  get implementation() { return IMPLEMENTATION; }
  get ownerDocument() { return null; }
  get activeElement() { return this.body; }
  get scripts() { return nodeList(n.byTag(this, 'script')); }
  get images() { return nodeList(n.byTag(this, 'img')); }
  get forms() { return nodeList(n.byTag(this, 'form')); }
  get links() { return nodeList(n.query(this, 'a[href], area[href]', 1)); }
  get styleSheets() { return []; }
  getElementsByTagName(name) { return nodeList(n.byTag(this, String(name))); }
  getElementsByClassName(names) { return nodeList(n.byClass(this, String(names))); }
  write() {}
  writeln() {}
  open() { return this; }
  close() {}
}
(function () {
  // creating nodes does not depend on which document asks
  var shared = ['createElement', 'createElementNS', 'createTextNode', 'createComment', 'createDocumentFragment',
    'createEvent', 'createRange', 'createTreeWalker', 'createNodeIterator', 'createAttribute', 'importNode',
    'adoptNode', 'getElementsByName', 'getSelection', 'hasFocus', 'execCommand', 'elementFromPoint'];
  for (var i = 0; i < shared.length; i++) hide(InertDocument.prototype, shared[i], Document.prototype[shared[i]]);
})();
function inertDocument(title) {
  var doc = n.createFragment();
  Object.setPrototypeOf(doc, InertDocument.prototype);
  var root = n.createElement('html'), head = n.createElement('head'), body = n.createElement('body');
  n.insert(doc, root, null);
  n.insert(root, head, null);
  n.insert(root, body, null);
  if (title !== undefined && title !== null) doc.title = title;
  return doc;
}
var IMPLEMENTATION = {
  hasFeature: function () { return true; },
  createHTMLDocument: function (title) { return inertDocument(title === undefined ? '' : title); },
  createDocument: function () { return inertDocument(null); },
  createDocumentType: function () { return null; }
};
class DOMParser {
  parseFromString(text, type) {
    type = String(type);
    // This engine has no XML parser: the XML types are parsed as HTML too (inline SVG and
    // MathML follow the foreign-content rules), and never give a <parsererror> document.
    if (['text/html', 'text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml'].indexOf(type) < 0) {
      throw new TypeError("Failed to execute 'parseFromString' on 'DOMParser': The provided value '" + type + "' is not a valid enum value of type DOMParserSupportedType.");
    }
    // parsed as a whole document: the doctype, comments around <html>, and <head> content keep
    // their places; scripts never run and nothing in it loads (it is not connected)
    var doc = n.parseDoc(String(text));
    Object.setPrototypeOf(doc, InertDocument.prototype);
    hide(doc, '_url', n.url());
    return doc;
  }
}
class XMLSerializer {
  serializeToString(node) { var k = n.kind(node); return k === 9 || k === 11 ? n.html(node, false) : n.html(node, true); }
}
n.setProto('#custom', HTMLElement.prototype);

var document = n.document();

