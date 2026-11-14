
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
function shows(what, node) { return (what >>> 0) === 0xFFFFFFFF || ((what >> (n.kind(node) - 1)) & 1) === 1; }
function accepts(filter, node) {
  if (!filter) return 1;
  var r = typeof filter === 'function' ? filter(node) : filter.acceptNode(node);
  return r;
}
class TreeWalker {
  constructor(root, what, filter) { this.root = root; this.whatToShow = what === undefined ? 0xFFFFFFFF : what; this.filter = filter || null; this.currentNode = root; }
  nextNode() {
    var t = this.currentNode;
    while ((t = nextInTree(this.root, t))) {
      if (shows(this.whatToShow, t) && accepts(this.filter, t) === 1) { this.currentNode = t; return t; }
    }
    return null;
  }
  firstChild() { return this.nextNode(); }
  parentNode() {
    var t = this.currentNode;
    while (t && t !== this.root) {
      t = n.parent(t);
      if (t && shows(this.whatToShow, t) && accepts(this.filter, t) === 1) { this.currentNode = t; return t; }
    }
    return null;
  }
  nextSibling() {
    for (var t = n.next(this.currentNode); t; t = n.next(t)) {
      if (shows(this.whatToShow, t) && accepts(this.filter, t) === 1) { this.currentNode = t; return t; }
    }
    return null;
  }
}
var NodeFilter = {
  FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_TEXT: 4,
  SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_FRAGMENT: 1024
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
  getClientRects() { return []; }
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
  get styleSheets() { return []; }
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
  createElementNS(ns, name) { var s = String(name), at = s.indexOf(':'); return n.createElement(at >= 0 ? s.slice(at + 1) : s); }
  createTextNode(data) { return n.createText(String(data)); }
  createComment(data) { return n.createComment(String(data)); }
  createDocumentFragment() { return n.createFragment(); }
  createEvent(name) { return createEventByName(name); }
  createRange() { return new Range(); }
  createTreeWalker(root, what, filter) { return new TreeWalker(root, what, filter); }
  createNodeIterator(root, what, filter) { return new TreeWalker(root, what, filter); }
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
  get URL() { return 'about:blank'; }
  get documentURI() { return 'about:blank'; }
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
  parseFromString(text) {
    var doc = inertDocument(null), body = doc.body;
    n.insert(body, n.parse(body, String(text)), null);
    return doc;
  }
}
class XMLSerializer {
  serializeToString(node) { return n.kind(node) === 1 ? n.html(node, true) : n.html(node, false); }
}
n.setProto('#custom', HTMLElement.prototype);

var document = n.document();

