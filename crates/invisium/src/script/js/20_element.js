
// ───────────────────────────── inline style ─────────────────────────────

// "a: b; c: d !important" -> [[name, value, important], ...]. Semicolons and colons inside
// parentheses or quotes (data: URLs) do not split.
// Declaration text over 1 MiB is cut at the last declaration boundary before the cap.
var CSS_TEXT_CAP = 1048576;
function parseDecls(text) {
  if (text.length > CSS_TEXT_CAP) {
    var cut = text.lastIndexOf(';', CSS_TEXT_CAP);
    text = text.slice(0, cut < 0 ? 0 : cut);
  }
  var out = [], depth = 0, quote = '', start = 0, colon = -1, i, c;
  function flush(end) {
    if (colon > start) {
      var name = text.slice(start, colon).trim();
      var value = text.slice(colon + 1, end).trim();
      var important = false;
      var low = value.toLowerCase();
      if (low.length >= 10 && low.slice(low.length - 10) === '!important') {
        important = true;
        value = value.slice(0, value.length - 10).trim();
      }
      if (name.slice(0, 2) !== '--') name = name.toLowerCase();
      if (name && value) out.push([name, value, important]);
    }
    start = end + 1; colon = -1;
  }
  for (i = 0; i < text.length; i++) {
    c = text[i];
    if (quote) { if (c === '\\') i++; else if (c === quote) quote = ''; continue; }
    if (c === '"' || c === "'") quote = c;
    else if (c === '(') depth++;
    else if (c === ')') { if (depth > 0) depth--; }
    else if (c === ':' && depth === 0 && colon < 0) colon = i;
    else if (c === ';' && depth === 0) flush(i);
  }
  flush(text.length);
  return out;
}
function cssName(prop) {
  // camelCase / cssFloat -> kebab-case
  if (prop === 'cssFloat') return 'float';
  if (prop.indexOf('-') >= 0) return prop.slice(0, 2) === '--' ? prop : prop.toLowerCase();
  var out = '';
  for (var i = 0; i < prop.length; i++) {
    var c = prop[i];
    if (c >= 'A' && c <= 'Z') out += '-' + c.toLowerCase(); else out += c;
  }
  if (out.slice(0, 7) === 'webkit-' || out.slice(0, 4) === 'moz-' || out.slice(0, 3) === 'ms-') out = '-' + out;
  return out;
}

// A declaration is "plain" when its own text, `name: value;`, reads back as exactly itself and
// no shorthand is involved: a block of plain declarations with distinct names is then the
// pieces joined with spaces (what `serializeDecls` writes for it). Setting one property of such
// a block changes one piece instead of reading and writing the whole block again, so a page
// that sets hundreds of custom properties one by one is not quadratic in the block's size.
var SH_MEMBER = null;
function declPiece(d) { return d[0] + ': ' + d[1] + (d[2] ? ' !important' : '') + ';'; }
function plainDecl(d) {
  if (!SH_MEMBER) {
    SH_MEMBER = Object.create(null);
    for (var i = 0; i < SH_ORDER.length; i++) {
      SH_MEMBER[SH_ORDER[i]] = true;
      var longs = shLonghands(SH_ORDER[i]);
      for (var j = 0; j < longs.length; j++) SH_MEMBER[longs[j]] = true;
    }
  }
  if (SH_MEMBER[d[0]] || shLonghands(d[0])) return false;
  var back = parseDecls(declPiece(d));
  return back.length === 1 && back[0][0] === d[0] && back[0][1] === d[1] && back[0][2] === d[2];
}

class CSSStyleDeclaration {
  constructor(el) {
    hide(this, '_el', el); hide(this, '_src', null); hide(this, '_decls', null);
    // when every declaration is plain: their pieces and where each name is (else null)
    hide(this, '_pieces', null); hide(this, '_at', null);
  }
  // The declarations of the `style` attribute: validated, shorthands split (see 21_style.js).
  // Parsed again only when the attribute text changed. Callers must not change the result.
  // Where the block's text lives: the `style` attribute here; a style sheet rule's own text in
  // `RuleStyle` (31_cssom.js). `_write('')` empties the block.
  _read() { return n.getAttr(this._el, 'style') || ''; }
  _write(text) { if (text) n.setAttr(this._el, 'style', text); else n.removeAttr(this._el, 'style'); }
  _list() {
    var src = this._read();
    if (src !== this._src) {
      var raw = parseDecls(src), out = [], i, j;
      for (i = 0; i < raw.length; i++) styleNormalize(raw[i][0], raw[i][1], raw[i][2], out);
      // a later declaration of the same property replaces the earlier one
      var last = {}, list = [];
      for (i = 0; i < out.length; i++) last[out[i][0]] = i;
      for (j = 0; j < out.length; j++) if (last[out[j][0]] === j) list.push(out[j]);
      this._src = src;
      this._decls = list;
      this._index(src);
      styleIndexUpTo(list.length);
    }
    return this._decls;
  }
  // Note the pieces of a block whose declarations are all plain and whose text is theirs.
  _index(src) {
    var l = this._decls, pieces = [], at = Object.create(null), i;
    this._pieces = null; this._at = null;
    for (i = 0; i < l.length; i++) {
      if (!plainDecl(l[i])) return;
      pieces.push(declPiece(l[i]));
      at[l[i][0]] = i;
    }
    if (pieces.join(' ') !== src) return;
    this._pieces = pieces; this._at = at;
  }
  // (the next read parses what was written: `list` may repeat a name or exceed the cap)
  _store(list) { this._write(list.length ? serializeDecls(list) : ''); }
  // Set one plain declaration in a plain block; false if either is not plain.
  _setPlain(d) {
    if (!this._pieces || !plainDecl(d)) return false;
    var i = this._at[d[0]], piece = declPiece(d);
    if (i === undefined) {
      i = this._decls.length;
      this._at[d[0]] = i;
      this._decls.push(d);
      this._pieces.push(piece);
      styleIndexUpTo(i + 1);
    } else {
      this._decls[i] = d;
      this._pieces[i] = piece;
    }
    var text = this._pieces.join(' ');
    this._write(text);
    // (past the cap the next read parses the text, which cuts it)
    this._src = text.length > CSS_TEXT_CAP ? null : text;
    return true;
  }
  getPropertyValue(name) {
    name = cssName(String(name));
    var l = this._list(), i;
    // (a plain block has no shorthand to compose)
    if (this._at) { i = this._at[name]; return i === undefined ? '' : l[i][1]; }
    for (i = l.length - 1; i >= 0; i--) if (l[i][0] === name) return l[i][1];
    if (shLonghands(name)) {
      var map = {};
      for (i = 0; i < l.length; i++) map[l[i][0]] = [l[i][1], l[i][2]];
      return shCompose(name, map);
    }
    return '';
  }
  getPropertyPriority(name) {
    name = cssName(String(name));
    var l = this._list(), longs = shLonghands(name), i;
    for (i = l.length - 1; i >= 0; i--) if (l[i][0] === name) return l[i][2] ? 'important' : '';
    if (longs && this.getPropertyValue(name)) {
      for (i = 0; i < l.length; i++) if (l[i][0] === longs[0]) return l[i][2] ? 'important' : '';
    }
    return '';
  }
  setProperty(name, value, priority) {
    name = cssName(String(name));
    if (value === null || value === undefined || value === '') { this.removeProperty(name); return; }
    value = String(value).trim();
    priority = String(priority === undefined || priority === null ? '' : priority).toLowerCase();
    if (priority !== '' && priority !== 'important') return;
    var add = [];
    styleNormalize(name, value, priority === 'important', add);
    if (!add.length) return;
    var l = this._list(), names = {}, i;
    if (add.length === 1 && add[0][0] === name && this._setPlain(add[0])) return;
    for (i = 0; i < add.length; i++) names[add[i][0]] = add[i];
    var longs = shLonghands(name);
    // a shorthand kept as written replaces its longhands, and the other way round
    if (longs) for (i = 0; i < longs.length; i++) if (!names[longs[i]]) names[longs[i]] = null;
    if (!(name in names)) names[name] = null;
    var kept = [];
    for (i = 0; i < l.length; i++) {
      var d = l[i];
      if (d[0] in names) {
        if (names[d[0]]) { kept.push(names[d[0]]); delete names[d[0]]; }
      } else kept.push(d);
    }
    for (i = 0; i < add.length; i++) if (names[add[i][0]]) kept.push(add[i]);
    this._store(kept);
  }
  removeProperty(name) {
    name = cssName(String(name));
    var old = this.getPropertyValue(name), longs = shLonghands(name) || [], l = this._list(), kept = [];
    for (var i = 0; i < l.length; i++) if (l[i][0] !== name && longs.indexOf(l[i][0]) < 0) kept.push(l[i]);
    if (kept.length !== l.length) this._store(kept);
    return old;
  }
  get cssText() { var l = this._list(); return this._pieces ? this._src : serializeDecls(l); }
  set cssText(v) {
    var raw = parseDecls(String(v)), out = [];
    for (var i = 0; i < raw.length; i++) styleNormalize(raw[i][0], raw[i][1], raw[i][2], out);
    // a later declaration of the same property replaces the earlier one
    var last = {}, list = [];
    for (i = 0; i < out.length; i++) last[out[i][0]] = i;
    for (i = 0; i < out.length; i++) if (last[out[i][0]] === i) list.push(out[i]);
    this._store(list);
  }
  get length() { return this._list().length; }
  item(i) { var l = this._list(); i = Number(i) >>> 0; return i < l.length ? l[i][0] : ''; }
  get parentRule() { return null; }
}

// What `getComputedStyle` returns: read-only, live (every read asks the engine), listing every
// longhand the engine resolves. `_ps`: 0 the element, 1 ::before, 2 ::after, -1 an unknown
// pseudo-element (an empty declaration).
var COMPUTED_NAMES = n.computedNames();
function computedReadOnly(name) {
  throw new DOMException("Failed to set the '" + name + "' property on 'CSSStyleDeclaration': These styles are computed, and therefore the '" + name + "' property is read-only.", 'NoModificationAllowedError');
}
class ComputedStyle {
  constructor(el, pseudo) { hide(this, '_el', el); hide(this, '_ps', pseudo | 0); }
  getPropertyValue(name) { return this._ps < 0 ? '' : n.computed(this._el, cssName(String(name)), this._ps); }
  getPropertyPriority() { return ''; }
  setProperty(name) { computedReadOnly(cssName(String(name))); }
  removeProperty(name) { computedReadOnly(cssName(String(name))); }
  get cssText() { return ''; }
  set cssText(v) { computedReadOnly('cssText'); }
  get length() { return this._ps < 0 ? 0 : COMPUTED_NAMES.length; }
  item(i) { i = Number(i) >>> 0; return i < this.length ? COMPUTED_NAMES[i] : ''; }
  get parentRule() { return null; }
}

var CSS_PROPS = ('align-content align-items align-self animation animation-delay animation-direction animation-duration ' +
  'animation-fill-mode animation-iteration-count animation-name animation-play-state animation-timing-function appearance ' +
  'aspect-ratio backdrop-filter backface-visibility background background-attachment background-clip background-color ' +
  'background-image background-origin background-position background-repeat background-size border border-bottom ' +
  'border-bottom-color border-bottom-left-radius border-bottom-right-radius border-bottom-style border-bottom-width ' +
  'border-collapse border-color border-image border-left border-left-color border-left-style border-left-width ' +
  'border-radius border-right border-right-color border-right-style border-right-width border-spacing border-style ' +
  'border-top border-top-color border-top-left-radius border-top-right-radius border-top-style border-top-width ' +
  'border-width bottom box-shadow box-sizing caret-color clear clip clip-path color column-count column-gap columns ' +
  'contain content cursor direction display fill filter flex flex-basis flex-direction flex-flow flex-grow flex-shrink ' +
  'flex-wrap float font font-family font-size font-style font-variant font-weight gap grid grid-area grid-auto-columns ' +
  'grid-auto-flow grid-auto-rows grid-column grid-column-end grid-column-start grid-gap grid-row grid-row-end ' +
  'grid-row-start grid-template grid-template-areas grid-template-columns grid-template-rows height inset isolation ' +
  'justify-content justify-items justify-self left letter-spacing line-height list-style list-style-image ' +
  'list-style-position list-style-type margin margin-bottom margin-left margin-right margin-top mask mask-image ' +
  'max-height max-width min-height min-width mix-blend-mode object-fit object-position opacity order outline ' +
  'outline-color outline-offset outline-style outline-width overflow overflow-wrap overflow-x overflow-y ' +
  'overscroll-behavior padding padding-bottom padding-left padding-right padding-top perspective place-content ' +
  'place-items place-self pointer-events position resize right rotate row-gap scale scroll-behavior stroke ' +
  'stroke-width tab-size table-layout text-align text-decoration text-decoration-color text-decoration-line ' +
  'text-indent text-overflow text-shadow text-transform top touch-action transform transform-origin transform-style ' +
  'transition transition-delay transition-duration transition-property transition-timing-function translate ' +
  'user-select vertical-align visibility white-space width will-change word-break word-spacing word-wrap ' +
  'writing-mode z-index zoom -webkit-transform -webkit-transition -webkit-user-select -webkit-appearance ' +
  '-webkit-line-clamp -webkit-box-orient -webkit-overflow-scrolling -webkit-tap-highlight-color').split(' ');
var CSS_LOGICAL = ('margin-inline margin-block margin-inline-start margin-inline-end margin-block-start ' +
  'margin-block-end padding-inline padding-block padding-inline-start padding-inline-end padding-block-start ' +
  'padding-block-end inset-inline inset-block inset-inline-start inset-inline-end inset-block-start inset-block-end ' +
  'inline-size block-size min-inline-size min-block-size max-inline-size max-block-size border-inline ' +
  'border-block border-inline-start border-inline-end border-block-start border-block-end ' +
  'border-inline-start-width border-inline-end-width border-block-start-width border-block-end-width ' +
  'border-inline-start-color border-inline-end-color border-block-start-color border-block-end-color ' +
  'border-inline-start-style border-inline-end-style border-block-start-style border-block-end-style ' +
  'border-start-start-radius border-start-end-radius border-end-start-radius border-end-end-radius ' +
  'grid-row-gap grid-column-gap overflow-inline overflow-block text-decoration-style caret-color accent-color ' +
  'list-style-position list-style-image object-position text-shadow background-origin background-attachment ' +
  'font-stretch font-variant-numeric direction unicode-bidi columns column-rule').split(' ');

function camel(name) {
  var out = '', up = false;
  for (var i = 0; i < name.length; i++) {
    var c = name[i];
    if (c === '-') { if (i > 0) up = true; continue; }
    out += up ? c.toUpperCase() : c;
    up = false;
  }
  return out;
}
(function () {
  function install(proto, name) {
    var get = function () { return this.getPropertyValue(name); };
    var set = function (v) { this.setProperty(name, v); };
    var c = camel(name);
    getter(proto, c, get, set);
    if (c !== name) getter(proto, name, get, set);
  }
  var all = CSS_PROPS.concat(COMPUTED_NAMES, CSS_LOGICAL), i;
  for (i = 0; i < all.length; i++) {
    install(CSSStyleDeclaration.prototype, all[i]);
    install(ComputedStyle.prototype, all[i]);
  }
  getter(CSSStyleDeclaration.prototype, 'cssFloat', function () { return this.getPropertyValue('float'); }, function (v) { this.setProperty('float', v); });
  getter(ComputedStyle.prototype, 'cssFloat', function () { return this.getPropertyValue('float'); }, function () { computedReadOnly('float'); });
  for (i = 0; i < COMPUTED_NAMES.length; i++) {
    (function (k) { getter(ComputedStyle.prototype, String(k), function () { return k < this.length ? COMPUTED_NAMES[k] : undefined; }); })(i);
  }
})();

// Index access on inline declarations: style[i] is item(i). Getters on the prototype, added as
// longer declaration blocks show up (a block never has more than its text allows).
var STYLE_INDEXED = 0;
function styleIndexUpTo(count) {
  for (; STYLE_INDEXED < count; STYLE_INDEXED++) {
    (function (k) {
      getter(CSSStyleDeclaration.prototype, String(k), function () { var l = this._list(); return k < l.length ? l[k][0] : undefined; });
    })(STYLE_INDEXED);
  }
}
styleIndexUpTo(64);

// ───────────────────────────── elements ─────────────────────────────

// (DOMRect and the other geometry interfaces: 49_geometry.js)

var SVG_TAGS = { svg: 1, path: 1, g: 1, rect: 1, circle: 1, ellipse: 1, line: 1, polygon: 1, polyline: 1, use: 1, defs: 1, symbol: 1, text: 1, tspan: 1, lineargradient: 1, radialgradient: 1, stop: 1, clippath: 1, mask: 1, pattern: 1, image: 1, foreignobject: 1 };
var STYLE = Symbol('style'), CLASSES = Symbol('classList'), DATA = Symbol('dataset');
// Attribute namespaces. Attributes are stored by qualified name; their namespace comes from the
// standard's "adjust foreign attributes" table on SVG / MathML elements, or from what
// setAttributeNS recorded on the element (NSATTRS: qualified name -> [namespace, prefix, local]).
var XLINK_NS = 'http://www.w3.org/1999/xlink', XML_NS = 'http://www.w3.org/XML/1998/namespace', XMLNS_NS = 'http://www.w3.org/2000/xmlns/';
var NSATTRS = Symbol('nsAttrs');
var FOREIGN_ATTRS = {
  'xlink:actuate': [XLINK_NS, 'xlink', 'actuate'], 'xlink:arcrole': [XLINK_NS, 'xlink', 'arcrole'],
  'xlink:href': [XLINK_NS, 'xlink', 'href'], 'xlink:role': [XLINK_NS, 'xlink', 'role'],
  'xlink:show': [XLINK_NS, 'xlink', 'show'], 'xlink:title': [XLINK_NS, 'xlink', 'title'],
  'xlink:type': [XLINK_NS, 'xlink', 'type'], 'xml:lang': [XML_NS, 'xml', 'lang'],
  'xml:space': [XML_NS, 'xml', 'space'], 'xmlns': [XMLNS_NS, null, 'xmlns'], 'xmlns:xlink': [XMLNS_NS, 'xmlns', 'xlink']
};
function attrInfo(el, q) {
  var lq = q.toLowerCase(), rec = el[NSATTRS];
  if (rec && rec[lq]) return rec[lq];
  var f = n.ns(el) === 1 || n.ns(el) === 2 ? FOREIGN_ATTRS[lq] : undefined;
  return f || [null, null, q];
}
function nsArg(ns) { return ns === null || ns === undefined || ns === '' ? null : String(ns); }
// The qualified name of the attribute with namespace `ns` and local name `local`, or null.
function findAttrNS(el, ns, local) {
  ns = nsArg(ns); local = String(local).toLowerCase();
  var names = n.attrNames(el);
  for (var i = 0; i < names.length; i++) {
    var info = attrInfo(el, names[i]);
    if (info[0] === ns && String(info[2]).toLowerCase() === local) return names[i];
  }
  return null;
}
function attrNode(el, q, v) {
  var info = attrInfo(el, q);
  return { name: q, localName: info[2], prefix: info[1], namespaceURI: info[0], nodeName: q, value: v, nodeValue: v, specified: true, ownerElement: el };
}

function dataName(prop) {
  var out = 'data-';
  for (var i = 0; i < prop.length; i++) {
    var c = prop[i];
    if (c >= 'A' && c <= 'Z') out += '-' + c.toLowerCase(); else out += c;
  }
  return out;
}
function makeDataset(el) {
  if (typeof Proxy === 'function') {
    return new Proxy({}, {
      get: function (t, k) { if (typeof k !== 'string') return undefined; var v = n.getAttr(el, dataName(k)); return v === null ? undefined : v; },
      set: function (t, k, v) { n.setAttr(el, dataName(String(k)), String(v)); return true; },
      has: function (t, k) { return typeof k === 'string' && n.hasAttr(el, dataName(k)); },
      deleteProperty: function (t, k) { n.removeAttr(el, dataName(String(k))); return true; },
      ownKeys: function () {
        var names = n.attrNames(el), out = [];
        for (var i = 0; i < names.length; i++) if (names[i].slice(0, 5) === 'data-') out.push(camel(names[i].slice(5)));
        return out;
      },
      getOwnPropertyDescriptor: function (t, k) {
        var v = typeof k === 'string' ? n.getAttr(el, dataName(k)) : null;
        return v === null ? undefined : { value: v, writable: true, enumerable: true, configurable: true };
      }
    });
  }
  // without Proxy: a snapshot (writes through it are not reflected)
  var names = n.attrNames(el), snap = {};
  for (var i = 0; i < names.length; i++) if (names[i].slice(0, 5) === 'data-') snap[camel(names[i].slice(5))] = n.getAttr(el, names[i]);
  return snap;
}

function adjacent(el, where, node) {
  var p;
  switch (String(where).toLowerCase()) {
    case 'beforebegin': p = n.parent(el); if (p) n.insert(p, node, el); break;
    case 'afterbegin': n.insert(el, node, n.first(el)); break;
    case 'beforeend': n.insert(el, node, null); break;
    case 'afterend': p = n.parent(el); if (p) n.insert(p, node, n.next(el)); break;
    default: throw new DOMException('Invalid position', 'SyntaxError');
  }
}
function isRootScroller(el) { var t = n.tag(el); return t === 'html' || (t === 'body' && !n.scrollPos(el)[2]); }
// scrollIntoView's alignments and every scrolling call's `behavior`
function scrollAlign(v, dflt) { var i = ['start', 'center', 'end', 'nearest'].indexOf(v); return i < 0 ? dflt : i; }
function scrollBehavior(v) { return v === 'smooth' ? 2 : v === 'instant' ? 1 : 0; }
// element.scrollTo / scrollBy: two numbers or { left, top, behavior }
function elementScroll(el, x, y, by) {
  var p = n.scrollPos(el), l = x, t = y, b = 0;
  if (x !== null && typeof x === 'object') { l = x.left; t = x.top; b = scrollBehavior(x.behavior); }
  l = l === undefined ? (by ? 0 : p[0]) : (+l || 0);
  t = t === undefined ? (by ? 0 : p[1]) : (+t || 0);
  if (by) { l += p[0]; t += p[1]; }
  n.scrollSet(el, l, t, b);
}

class Element extends Node {
  get tagName() { return n.tagName(this); }
  get localName() { return n.localName(this); }
  get prefix() { return n.prefix(this); }
  get namespaceURI() { return n.nsUri(this); }
  get id() { return n.getAttr(this, 'id') || ''; }
  set id(v) { n.setAttr(this, 'id', String(v)); }
  get className() { return n.getAttr(this, 'class') || ''; }
  set className(v) { n.setAttr(this, 'class', String(v)); }
  get classList() { return this[CLASSES] || (hide(this, CLASSES, new DOMTokenList(this, 'class')), this[CLASSES]); }
  set classList(v) { n.setAttr(this, 'class', String(v)); }
  get slot() { return n.getAttr(this, 'slot') || ''; }
  animate(keyframes, options) { return elementAnimate(this, keyframes, options); }
  getAnimations(options) { return animationsOf(this, !!(options && options.subtree)); }
  // (shadowRoot, attachShadow, assignedSlot and part are in 43_shadow.js)

  getAttribute(name) { return n.getAttr(this, String(name)); }
  setAttribute(name, value) { n.setAttr(this, String(name), String(value)); }
  removeAttribute(name) { if (this[NSATTRS]) delete this[NSATTRS][String(name).toLowerCase()]; n.removeAttr(this, String(name)); }
  hasAttribute(name) { return n.hasAttr(this, String(name)); }
  toggleAttribute(name, force) {
    name = String(name);
    if (n.hasAttr(this, name)) { if (force === true) return true; n.removeAttr(this, name); return false; }
    if (force === false) return false;
    n.setAttr(this, name, '');
    return true;
  }
  getAttributeNames() { return n.attrNames(this); }
  hasAttributes() { return n.attrNames(this).length > 0; }
  getAttributeNS(ns, local) { var q = findAttrNS(this, ns, local); return q === null ? null : n.getAttr(this, q); }
  hasAttributeNS(ns, local) { return findAttrNS(this, ns, local) !== null; }
  removeAttributeNS(ns, local) {
    var q = findAttrNS(this, ns, local);
    if (q === null) return;
    if (this[NSATTRS]) delete this[NSATTRS][q.toLowerCase()];
    n.removeAttr(this, q);
  }
  setAttributeNS(ns, qname, value) {
    ns = nsArg(ns); qname = String(qname);
    var c = qname.indexOf(':'), prefix = c >= 0 ? qname.slice(0, c) : null, local = c >= 0 ? qname.slice(c + 1) : qname;
    if ((prefix !== null && ns === null) || (prefix === 'xml' && ns !== XML_NS) ||
        ((prefix === 'xmlns' || qname === 'xmlns') !== (ns === XMLNS_NS)))
      throw new DOMException('The namespace is not valid for this name', 'NamespaceError');
    // an attribute with this namespace and local name keeps its qualified name
    var q = findAttrNS(this, ns, local);
    if (q === null) {
      q = qname;
      if (ns !== null) {
        if (!this[NSATTRS]) hide(this, NSATTRS, {});
        this[NSATTRS][q.toLowerCase()] = [ns, prefix, local];
      }
    }
    n.setAttr(this, q, String(value));
  }
  getAttributeNode(name) {
    var v = n.getAttr(this, String(name));
    return v === null ? null : attrNode(this, String(name).toLowerCase(), v);
  }
  setAttributeNode(attr) {
    var old = this.getAttributeNode(attr.name);
    n.setAttr(this, String(attr.name), String(attr.value));
    return old;
  }
  removeAttributeNode(attr) {
    var old = this.getAttributeNode(attr.name);
    if (old === null) throw new DOMException('The attribute is not on this element', 'NotFoundError');
    n.removeAttr(this, String(attr.name));
    return old;
  }
  get attributes() {
    var names = n.attrNames(this), out = [], self = this;
    for (var i = 0; i < names.length; i++) {
      var v = n.getAttr(this, names[i]);
      out.push(attrNode(this, names[i], v));
    }
    for (var j = 0; j < out.length; j++) if (!(out[j].name in out)) hide(out, out[j].name, out[j]);
    hide(out, 'item', function (i) { return this[i] || null; });
    hide(out, 'getNamedItem', function (name) { return self.getAttributeNode(name); });
    hide(out, 'setNamedItem', function (attr) { self.setAttribute(attr.name, attr.value); return null; });
    hide(out, 'removeNamedItem', function (name) { self.removeAttribute(name); });
    return out;
  }

  get innerHTML() { return n.html(this, false); }
  set innerHTML(v) {
    var f = n.parse(this, v === null ? '' : String(v)), c;
    while ((c = n.first(this))) n.remove(c);
    n.insert(this, f, null);
  }
  get outerHTML() { return n.html(this, true); }
  set outerHTML(v) {
    var p = n.parent(this);
    if (!p) return;
    var f = n.parse(n.kind(p) === 1 ? p : this, String(v)), next = n.next(this);
    n.remove(this);
    n.insert(p, f, next);
  }
  insertAdjacentHTML(where, html) {
    var w = String(where).toLowerCase();
    var ctx = (w === 'beforebegin' || w === 'afterend') ? (this.parentElement || this) : this;
    adjacent(this, where, n.parse(ctx, String(html)));
  }
  insertAdjacentElement(where, el) { adjacent(this, where, el); return el; }
  insertAdjacentText(where, text) { adjacent(this, where, n.createText(String(text))); }

  matches(s) { return n.query(this, String(s), 2); }
  webkitMatchesSelector(s) { return n.query(this, String(s), 2); }
  closest(s) { return n.query(this, String(s), 3); }
  getElementsByTagName(name) { return nodeList(n.byTag(this, String(name))); }
  getElementsByTagNameNS(ns, name) { return nodeList(n.byTag(this, String(name))); }
  getElementsByClassName(names) { return nodeList(n.byClass(this, String(names))); }

  getBoundingClientRect() { var r = n.rect(this); return new DOMRect(r[0], r[1], r[2], r[3]); }
  getClientRects() { var r = n.rect(this); return geoRectList(r[2] || r[3] ? [new DOMRect(r[0], r[1], r[2], r[3])] : []); }
  get offsetParent() { return n.offsetParent(this); }
  get offsetLeft() { return Math.round(n.metrics(this)[0]); }
  get offsetTop() { return Math.round(n.metrics(this)[1]); }
  get offsetWidth() { return Math.round(n.metrics(this)[2]); }
  get offsetHeight() { return Math.round(n.metrics(this)[3]); }
  get clientLeft() { return Math.round(n.metrics(this)[4]); }
  get clientTop() { return Math.round(n.metrics(this)[5]); }
  get clientWidth() { return Math.round(n.metrics(this)[6]); }
  get clientHeight() { return Math.round(n.metrics(this)[7]); }
  get scrollWidth() { return Math.round(n.metrics(this)[8]); }
  get scrollHeight() { return Math.round(n.metrics(this)[9]); }
  // the root (and a body that is not a scroll container of its own) answer for the viewport;
  // other elements for themselves if they are scroll containers (natives_scroll.rs)
  get scrollTop() { return isRootScroller(this) ? n.viewport()[3] : n.scrollPos(this)[1]; }
  set scrollTop(v) { if (isRootScroller(this)) n.scrollTo(n.viewport()[2], +v || 0); else n.scrollSet(this, n.scrollPos(this)[0], +v || 0, 0); }
  get scrollLeft() { return isRootScroller(this) ? n.viewport()[2] : n.scrollPos(this)[0]; }
  set scrollLeft(v) { if (isRootScroller(this)) n.scrollTo(+v || 0, n.viewport()[3]); else n.scrollSet(this, +v || 0, n.scrollPos(this)[1], 0); }
  scrollIntoView(arg) {
    var o = arg === false ? { block: 'end' } : (arg !== null && typeof arg === 'object' ? arg : {});
    n.scrollInto(this, scrollAlign(o.block, 0), scrollAlign(o.inline, 3), scrollBehavior(o.behavior));
  }
  scrollTo(x, y) { if (isRootScroller(this)) g.scrollTo(x, y); else elementScroll(this, x, y, false); }
  scrollBy(x, y) { if (isRootScroller(this)) g.scrollBy(x, y); else elementScroll(this, x, y, true); }
  scroll(x, y) { this.scrollTo(x, y); }
  // pointer events go to this element until the buttons are up (only while one is down)
  setPointerCapture() {
    if (!PTR.buttons || !this.isConnected || PTR.capture === this) return;
    PTR.capture = this;
    trusted(this, 'gotpointercapture', { clientX: PTR.x, clientY: PTR.y, buttons: PTR.buttons });
  }
  releasePointerCapture() {
    if (PTR.capture !== this) return;
    PTR.capture = null;
    trusted(this, 'lostpointercapture', { clientX: PTR.x, clientY: PTR.y, buttons: PTR.buttons });
  }
  hasPointerCapture() { return PTR.capture === this; }
  requestFullscreen() {}
}
methods(Element.prototype, childNode);
methods(Element.prototype, parentNode);
mixGetters(Element.prototype, siblingElements);
mixGetters(Element.prototype, parentGetters);
