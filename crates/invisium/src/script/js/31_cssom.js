
// ───────────────────────────── style sheets (CSSOM) ─────────────────────────────
// `document.styleSheets`, `element.sheet`, rules and `insertRule`. The engine side, and who may
// read what, is page_cssom.rs. Nothing is built until a script asks: a sheet's rules are fetched
// as the texts of its top-level rules the first time `cssRules` is read, and a rule object reads
// its parts from its text when asked. Changes go to the engine one rule at a time; it parses the
// sheet again once, at the next style pass.

var SHEET = Symbol('sheet');
var SHEET_KEY = {};
function illegal() { throw new TypeError('Illegal constructor'); }

function sheetError(code, what) {
  var where = "Failed to execute '" + what + "' on 'CSSStyleSheet': ";
  switch (code) {
    case -3: return new DOMException(where + 'Cannot access rules', 'SecurityError');
    case -4: return new DOMException(where + 'The index provided is outside the range.', 'IndexSizeError');
    case -5: return new DOMException(where + 'Failed to parse the rule.', 'SyntaxError');
    case -6: return new DOMException(where + 'Failed to insert the rule.', 'HierarchyRequestError');
    default: return null;
  }
}
function ruleIndex(v) { return v === undefined ? 0 : Number(v) >>> 0; }

// ── text helpers (a rule's text is one complete rule) ──
// Comments out and runs of white space made one space, outside strings; a string is kept as
// written (`content: "a  b"` stays what it was).
function squash(s) {
  if (s.indexOf('/*') < 0 && s.indexOf('"') < 0 && s.indexOf("'") < 0) return s.replace(/\s+/g, ' ').trim();
  var out = '', i = 0, c;
  while (i < s.length) {
    c = s[i];
    if (c === '/' && s[i + 1] === '*') {
      var end = s.indexOf('*/', i + 2);
      i = end < 0 ? s.length : end + 2;
      if (!/ $/.test(out)) out += ' ';
    } else if (c === '"' || c === "'") {
      var j = i + 1;
      while (j < s.length && s[j] !== c && s[j] !== '\n') j += s[j] === '\\' ? 2 : 1;
      out += s.slice(i, j + 1); i = j + 1;
    } else if (/\s/.test(c)) {
      if (!/ $/.test(out)) out += ' ';
      i++;
    } else { out += c; i++; }
  }
  return out.trim();
}
// [start of the block's contents, end] of the first `{` outside strings, or null
function blockOf(text) {
  var q = '';
  for (var i = 0; i < text.length; i++) {
    var c = text[i];
    if (q) { if (c === '\\') i++; else if (c === q) q = ''; continue; }
    if (c === '"' || c === "'") q = c;
    else if (c === '\\') i++;
    else if (c === '{') {
      var end = text.lastIndexOf('}');
      return [i + 1, end > i ? end : text.length];
    }
  }
  return null;
}
function preludeOf(text) { var b = blockOf(text); return b ? text.slice(0, b[0] - 1) : text.replace(/;\s*$/, ''); }
function bodyOf(text) { var b = blockOf(text); return b ? text.slice(b[0], b[1]) : ''; }
// "a>b,c  d" -> "a > b, c d": the selector as browsers write it back
function normSelector(s) {
  s = squash(s);
  var out = '', depth = 0, q = '';
  for (var i = 0; i < s.length; i++) {
    var c = s[i];
    if (q) { out += c; if (c === '\\') out += s[++i] || ''; else if (c === q) q = ''; continue; }
    if (c === '"' || c === "'") q = c;
    else if (c === '(' || c === '[') depth++;
    else if (c === ')' || c === ']') depth = Math.max(0, depth - 1);
    else if (c === '\\') { out += c + (s[++i] || ''); continue; }
    else if (depth === 0 && c === ',') { out = out.replace(/ $/, '') + ', '; continue; }
    else if (depth === 0 && (c === '>' || c === '+' || c === '~')) { out = out.replace(/ $/, '') + ' ' + c + ' '; continue; }
    if (c === ' ' && / $/.test(out)) continue;
    out += c;
  }
  return out.trim();
}
function atName(text) { var m = /^@(-?[A-Za-z][\w-]*)/.exec(text); return m ? m[1].toLowerCase() : null; }

// ── lists ──
class CSSRuleList {
  constructor() { illegal(); }
  item(i) { i = Number(i) >>> 0; return i < this.length ? this[i] : null; }
}
// A rule list is an array (it changes in place, so it stays live) with CSSRuleList's methods.
function ruleList(items) {
  Object.setPrototypeOf(items, CSSRuleList.prototype);
  hide(items, 'item', CSSRuleList.prototype.item);
  hide(items, Symbol.iterator, Array.prototype[Symbol.iterator]);
  return items;
}
function listSplice(list, at, del, add) {
  return add === undefined ? Array.prototype.splice.call(list, at, del) : Array.prototype.splice.call(list, at, del, add);
}

class MediaList {
  constructor() { illegal(); }
  get mediaText() { return this._get(); }
  set mediaText(v) { this._set(v === null ? '' : String(v)); }
  get length() { return this._items().length; }
  item(i) { var l = this._items(); i = Number(i) >>> 0; return i < l.length ? l[i] : null; }
  appendMedium(m) { var l = this._items(); m = squash(String(m)); if (m && l.indexOf(m) < 0) { l.push(m); this._set(l.join(', ')); } }
  deleteMedium(m) { var l = this._items(), i = l.indexOf(squash(String(m))); if (i < 0) throw new DOMException('The medium is not in the list.', 'NotFoundError'); l.splice(i, 1); this._set(l.join(', ')); }
  _items() { var t = this._get(); return t ? t.split(',').map(squash).filter(Boolean) : []; }
  toString() { return this.mediaText; }
}
function mediaList(get, set) {
  var m = Object.create(MediaList.prototype);
  hide(m, '_get', function () { return squash(get() || ''); });
  hide(m, '_set', set || function () {});
  return m;
}

// ── rules ──
class CSSRule {
  constructor() { illegal(); }
  get type() { return 0; }
  get cssText() { return this._text; }
  set cssText(v) {}
  get parentStyleSheet() { return this._sheet; }
  get parentRule() { return this._parent; }
  // this rule's text changed: tell whoever holds it
  _commit() {
    if (this._parent) this._parent._childChanged();
    else if (this._sheet) this._sheet._ruleChanged(this);
  }
}
var RULE_TYPES = { STYLE_RULE: 1, CHARSET_RULE: 2, IMPORT_RULE: 3, MEDIA_RULE: 4, FONT_FACE_RULE: 5, PAGE_RULE: 6,
  KEYFRAMES_RULE: 7, KEYFRAME_RULE: 8, NAMESPACE_RULE: 10, SUPPORTS_RULE: 12 };
for (var rk in RULE_TYPES) { CSSRule[rk] = RULE_TYPES[rk]; CSSRule.prototype[rk] = RULE_TYPES[rk]; }

// The declarations of a rule: the inline style machinery, reading and writing the rule's text.
class RuleStyle extends CSSStyleDeclaration {
  _read() { return squash(bodyOf(this._rule._text)); }
  _write(text) { this._rule._setBody(text); }
  get parentRule() { return this._rule; }
}
function ruleStyle(rule) {
  var s = Object.create(RuleStyle.prototype);
  hide(s, '_el', null); hide(s, '_src', null); hide(s, '_decls', null); hide(s, '_pieces', null); hide(s, '_at', null);
  hide(s, '_rule', rule);
  return s;
}

class CSSStyleRule extends CSSRule {
  get type() { return 1; }
  get selectorText() { return normSelector(preludeOf(this._text)); }
  set selectorText(v) {
    var t = String(v) + ' {' + bodyOf(this._text) + '}';
    if (this._parent || n.cssCheck(t) === t.trim()) { this._text = t; this._commit(); }
  }
  get style() { if (!this._style) hide(this, '_style', ruleStyle(this)); return this._style; }
  set style(v) { this.style.cssText = v; }
  get cssText() { var d = this.style.cssText; return this.selectorText + ' { ' + (d ? d + ' ' : '') + '}'; }
  _setBody(decls) { this._text = preludeOf(this._text) + '{ ' + decls + ' }'; this._commit(); }
}

class CSSImportRule extends CSSRule {
  get type() { return 3; }
  get href() {
    var p = squash(preludeOf(this._text)).replace(/^@import\s*/i, '');
    var m = /^url\(\s*(['"]?)(.*?)\1\s*\)/i.exec(p) || /^(['"])(.*?)\1/.exec(p);
    return m ? m[2] : '';
  }
  get media() {
    var self = this;
    return mediaList(function () {
      var p = squash(preludeOf(self._text)).replace(/^@import\s*/i, '');
      return p.replace(/^url\([^)]*\)\s*|^(['"]).*?\1\s*/i, '').replace(/^layer(\([^)]*\))?\s*/i, '').replace(/^supports\([^)]*\)\s*/i, '');
    });
  }
  get layerName() { return null; }
  get styleSheet() {
    if (!this._sheet || !this._sheet._owner) return null;
    if (!this._child) {
      var nth = 0, list = this._sheet._rulesOrNull() || [];
      for (var i = 0; i < list.length && list[i] !== this; i++) if (list[i] instanceof CSSImportRule) nth++;
      hide(this, '_child', importSheet(this._sheet, this, nth));
    }
    return this._child;
  }
}

class CSSFontFaceRule extends CSSRule {
  get type() { return 5; }
  get style() { if (!this._style) hide(this, '_style', ruleStyle(this)); return this._style; }
  _setBody(decls) { this._text = '@font-face { ' + decls + ' }'; this._commit(); }
}

// Rules that hold rules: their `cssRules` are cut from their block when first asked for.
class CSSGroupingRule extends CSSRule {
  get cssRules() {
    if (!this._list) {
      var self = this;
      hide(this, '_list', ruleList(n.cssSplit(bodyOf(this._text)).map(function (t) { return makeRule(t, self._sheet, self); })));
    }
    return this._list;
  }
  insertRule(rule, index) {
    var list = this.cssRules, t = this._check(String(rule));
    index = ruleIndex(index);
    if (index > list.length) throw sheetError(-4, 'insertRule');
    if (typeof t === 'number') throw sheetError(t, 'insertRule');
    listSplice(list, index, 0, makeRule(t, this._sheet, this));
    this._childChanged();
    return index;
  }
  deleteRule(index) {
    var list = this.cssRules;
    index = ruleIndex(index);
    if (index >= list.length) throw sheetError(-4, 'deleteRule');
    listSplice(list, index, 1);
    this._childChanged();
  }
  // (`@import` belongs at the top of a sheet, never in a block)
  _check(t) { return atName(t.trim()) === 'import' ? -5 : n.cssCheck(t); }
  _prelude() { return squash(preludeOf(this._text)); }
  get cssText() {
    var inner = Array.prototype.map.call(this.cssRules, function (r) { return '  ' + r.cssText; }).join('\n');
    return this._prelude() + ' {\n' + inner + (inner ? '\n' : '') + '}';
  }
  _childChanged() {
    var texts = Array.prototype.map.call(this.cssRules, function (r) { return r._text; });
    this._text = this._prelude() + ' {\n' + texts.join('\n') + '\n}';
    this._commit();
  }
}
class CSSConditionRule extends CSSGroupingRule {
  get conditionText() { return this._prelude().replace(/^@[\w-]+\s*/, ''); }
}
class CSSMediaRule extends CSSConditionRule {
  get type() { return 4; }
  get media() {
    var self = this;
    return mediaList(function () { return self.conditionText; }, function (v) {
      self._text = '@media ' + v + ' {' + bodyOf(self._text) + '}';
      self._commit();
    });
  }
}
class CSSSupportsRule extends CSSConditionRule { get type() { return 12; } }
class CSSContainerRule extends CSSConditionRule {}
class CSSLayerBlockRule extends CSSGroupingRule { get name() { return this._prelude().replace(/^@layer\s*/i, ''); } }

class CSSKeyframeRule extends CSSRule {
  get type() { return 8; }
  get keyText() { return squash(preludeOf(this._text)); }
  set keyText(v) { this._text = String(v) + ' {' + bodyOf(this._text) + '}'; this._commit(); }
  get style() { if (!this._style) hide(this, '_style', ruleStyle(this)); return this._style; }
  _setBody(decls) { this._text = preludeOf(this._text) + '{ ' + decls + ' }'; this._commit(); }
}
class CSSKeyframesRule extends CSSGroupingRule {
  get type() { return 7; }
  get name() { return this._prelude().replace(/^@(-webkit-)?keyframes\s*/i, ''); }
  set name(v) { this._text = '@keyframes ' + String(v) + ' {' + bodyOf(this._text) + '}'; this._commit(); }
  get length() { return this.cssRules.length; }
  // (keyframe selectors are no style rules: one block is all that is asked of them)
  _check(t) { t = t.trim(); return n.cssSplit(t).length === 1 && blockOf(t) ? t : -5; }
  appendRule(rule) { this.insertRule(rule, this.cssRules.length); }
  findRule(key) {
    key = squash(String(key));
    for (var i = this.cssRules.length - 1; i >= 0; i--) if (this.cssRules[i].keyText === key) return this.cssRules[i];
    return null;
  }
}

function makeRule(text, sheet, parent) {
  var name = atName(text), C = CSSRule;
  if (name === null) C = parent instanceof CSSKeyframesRule ? CSSKeyframeRule : CSSStyleRule;
  else if (name === 'media') C = CSSMediaRule;
  else if (name === 'supports') C = CSSSupportsRule;
  else if (name === 'container') C = CSSContainerRule;
  else if (name === 'layer' && blockOf(text)) C = CSSLayerBlockRule;
  else if (name === 'import') C = CSSImportRule;
  else if (name === 'font-face') C = CSSFontFaceRule;
  else if (name === 'keyframes' || name === '-webkit-keyframes') C = CSSKeyframesRule;
  var r = Object.create(C.prototype);
  hide(r, '_text', text); hide(r, '_sheet', sheet); hide(r, '_parent', parent || null);
  return r;
}

// ── sheets ──
class StyleSheet {
  get type() { return 'text/css'; }
}
class CSSStyleSheet extends StyleSheet {
  // `new CSSStyleSheet()`: a constructed sheet, its rules kept here; the trees that adopted
  // it hold it in detached `<style>` holders (`adoptedStyleSheets`, 43_shadow.js)
  constructor(options) {
    super();
    var media = options && options.media !== undefined ? String(options.media) : '';
    initSheet(this, null, null, [], null, null);
    hide(this, '_texts', []); hide(this, '_holders', []);
    hide(this, '_mediaText', media); hide(this, '_off', !!(options && options.disabled));
  }
  get ownerNode() { return this._dead || this._path.length ? null : this._owner; }
  get href() {
    if (this._ownerRule) { var h = this._ownerRule.href; return h ? (n.resolve(h) || h) : null; }
    return this._owner && n.tag(this._owner) === 'link' ? this._owner.href : null;
  }
  get title() { return this._owner && !this._path.length ? n.getAttr(this._owner, 'title') : null; }
  get media() {
    var self = this;
    if (this._ownerRule) return this._ownerRule.media;
    if (!this._owner) return mediaList(function () { return self._mediaText; }, function (v) { self._mediaText = v; });
    return mediaList(function () { return n.getAttr(self._owner, 'media'); }, function (v) { n.setAttr(self._owner, 'media', v); });
  }
  get disabled() {
    if (!this._owner) return this._off;
    return this._dead || this._path.length ? false : n.sheetDisabled(this._owner);
  }
  set disabled(v) {
    v = !!v;
    if (!this._owner) {
      this._off = v;
      for (var i = 0; i < this._holders.length; i++) n.sheetDisabled(this._holders[i].el, v);
    } else if (!this._dead && !this._path.length) n.sheetDisabled(this._owner, v);
  }
  get parentStyleSheet() { return this._parentSheet; }
  get ownerRule() { return this._ownerRule; }
  get cssRules() { return this._rules('cssRules'); }
  get rules() { return this._rules('rules'); }
  insertRule(rule, index) {
    if (arguments.length < 1) throw new TypeError("Failed to execute 'insertRule' on 'CSSStyleSheet': 1 argument required, but only 0 present.");
    index = ruleIndex(index);
    // (the engine checks the rule: one parse, not two)
    var t = String(rule).trim();
    this._edit(0, index, t, 'insertRule');
    if (this._list) listSplice(this._list, index, 0, makeRule(t, this, null));
    return index;
  }
  deleteRule(index) {
    index = ruleIndex(index);
    this._edit(1, index, '', 'deleteRule');
    if (this._list) { var gone = listSplice(this._list, index, 1)[0]; if (gone) gone._sheet = null; }
  }
  addRule(selector, style, index) {
    var list = this._rules('addRule');
    this.insertRule(String(selector) + ' { ' + String(style === undefined ? '' : style) + ' }', index === undefined ? list.length : index);
    return -1;
  }
  removeRule(index) { this.deleteRule(index === undefined ? 0 : index); }
  replace(text) {
    try { this.replaceSync(text); } catch (e) { return Promise.reject(e); }
    return Promise.resolve(this);
  }
  replaceSync(text) {
    if (this._owner) throw new DOMException("Failed to execute 'replaceSync' on 'CSSStyleSheet': Can't call replaceSync on non-constructed CSSStyleSheets.", 'NotAllowedError');
    // (`@import` is not allowed in a constructed sheet: it is left out)
    this._texts = n.cssSplit(String(text)).filter(function (t) { return atName(t) !== 'import'; });
    this._list = null;
    for (var i = 0; i < this._holders.length; i++) { n.setText(this._holders[i].el, this._text()); n.adoptedChanged(this._holders[i].el); }
  }
  // the text of a constructed sheet (what its holders hold)
  _text() { return this._texts.join('\n'); }
  _rulesOrNull() { try { return this._rules('cssRules'); } catch (e) { return null; } }
  _rules(what) {
    if (this._list) return this._list;
    var texts;
    if (!this._owner) texts = this._texts;
    else if (this._dead) texts = [];
    else {
      texts = n.sheetRules(this._owner, this._path);
      if (texts === -3) throw new DOMException("Failed to read the '" + what + "' property from 'CSSStyleSheet': Cannot access rules", 'SecurityError');
      // (not loaded yet: empty for now, asked again next time)
      if (typeof texts === 'number') return ruleList([]);
    }
    var self = this;
    hide(this, '_list', ruleList(texts.map(function (t) { return makeRule(t, self, null); })));
    return this._list;
  }
  // Change the sheet: 0 insert, 1 delete, 2 replace (`text`: the rule's text). Throws what
  // the engine refused; a sheet that was replaced meanwhile changes only itself.
  _edit(op, index, text, what) {
    if (!this._owner) return this._editConstructed(op, index, text, what);
    if (this._path.length) throw new DOMException("Failed to execute '" + what + "' on 'CSSStyleSheet': Imported style sheets cannot be changed.", 'NotAllowedError');
    var code = this._dead ? -2 : n.sheetEdit(this._owner, this._base, op, index, text);
    if (code === -1 || code === -2) {
      // (no longer the element's sheet: check the change against this object's own rules)
      var len = this._rules(what).length;
      code = op === 0 ? (index > len ? -4 : 0) : (index >= len ? -4 : 0);
      if (code === 0 && op !== 1 && typeof n.cssCheck(text) === 'number') code = -5;
    }
    if (code < 0) throw sheetError(code, what);
  }
  _editConstructed(op, index, text, what) {
    var t = this._texts;
    if (op === 0 ? index > t.length : index >= t.length) throw sheetError(-4, what);
    if (op !== 1) {
      // (`@import` is not allowed in a constructed sheet)
      var c = atName(text.trim()) === 'import' ? -5 : n.cssCheck(text);
      if (typeof c === 'number') throw sheetError(c, what);
    }
    if (op === 0) t.splice(index, 0, text); else if (op === 1) t.splice(index, 1); else t[index] = text;
    for (var i = 0; i < this._holders.length; i++) {
      var h = this._holders[i].el, b = n.sheetBase(h);
      // (a holder whose tree still adopts the sheet takes the one change; others the text)
      if (b === null || n.sheetEdit(h, b, op, index, text) !== 0) { n.setText(h, this._text()); n.adoptedChanged(h); }
    }
  }
  _ruleChanged(rule) {
    var list = this._list, i = list ? Array.prototype.indexOf.call(list, rule) : -1;
    if (i < 0) return;
    try { this._edit(2, i, rule._text, 'cssText'); } catch (e) {}
  }
}

function initSheet(s, owner, base, path, parentSheet, ownerRule) {
  hide(s, '_owner', owner); hide(s, '_base', base); hide(s, '_path', path);
  hide(s, '_parentSheet', parentSheet); hide(s, '_ownerRule', ownerRule);
  hide(s, '_list', null); hide(s, '_dead', false);
}
function elementSheet(el, base) {
  var s = Object.create(CSSStyleSheet.prototype);
  initSheet(s, el, base, [], null, null);
  return s;
}
function importSheet(parent, rule, nth) {
  var s = Object.create(CSSStyleSheet.prototype);
  initSheet(s, parent._owner, parent._base, parent._path.concat([nth]), parent, rule);
  return s;
}

// The sheet of a `<style>` or `<link>` element: the same object until the element's text,
// address or media changes (then a new one), null while it has none.
function sheetOf(el) {
  var c = el[SHEET], e = n.sheetEpoch();
  if (c && c.e === e) return c.s;
  var b = n.sheetBase(el), s = c ? c.s : null;
  if (b === null || (s && s._base !== b)) { if (s) s._dead = true; s = null; }
  if (b !== null && !s) s = elementSheet(el, b);
  hide(el, SHEET, { e: n.sheetEpoch(), s: s });
  return s;
}
getter(HTMLStyleElement.prototype, 'sheet', function () { return sheetOf(this); });
getter(HTMLLinkElement.prototype, 'sheet', function () { return sheetOf(this); });

class StyleSheetList {
  constructor() { illegal(); }
  item(i) { i = Number(i) >>> 0; return i < this.length ? this[i] : null; }
  [Symbol.iterator]() { return Array.prototype[Symbol.iterator].call(this); }
}
var SHEET_LISTS = new WeakMap();
function isIndex(k) { return typeof k === 'string' && /^(0|[1-9][0-9]*)$/.test(k); }
// `document.styleSheets` / a shadow root's: one object, live (each read looks at the sheets as
// they are now; asking the engine again only when sheets came, went or were replaced)
function styleSheetList(root) {
  var L = SHEET_LISTS.get(root);
  if (L) return L;
  var t = Object.create(StyleSheetList.prototype), items = [], seen = -1;
  function now() {
    var e = n.sheetEpoch();
    if (e !== seen) {
      var owners = n.sheetOwners(root);
      items = [];
      for (var i = 0; i < owners.length; i++) { var s = sheetOf(owners[i]); if (s) items.push(s); }
      seen = n.sheetEpoch();
    }
    return items;
  }
  L = new Proxy(t, {
    get: function (target, k, recv) {
      if (k === 'length') return now().length;
      if (isIndex(k)) return now()[+k];
      return Reflect.get(target, k, recv);
    },
    has: function (target, k) { return isIndex(k) ? +k < now().length : k === 'length' || Reflect.has(target, k); },
    ownKeys: function () { return now().map(function (x, i) { return String(i); }); },
    getOwnPropertyDescriptor: function (target, k) {
      return isIndex(k) && +k < now().length ? { value: now()[+k], enumerable: true, configurable: true, writable: false } : undefined;
    },
    set: function () { return true; },
    defineProperty: function () { return false; },
    deleteProperty: function () { return false; }
  });
  SHEET_LISTS.set(root, L);
  return L;
}
