
// ───────────────────────────── shadow trees and slots ─────────────────────────────
// Shadow roots live in the engine (`dom/shadow.rs`): a host -> root link outside the ordinary
// tree. Style and layout follow the flattened tree; here are the script-facing parts.

n.setProto('#shadow', ShadowRoot.prototype);

function shadowOf(root) { return root ? n.shadowInfo(root) : null; }  // [host, closed, delegatesFocus]
// The parent in the composed tree: a shadow root's parent is its host.
function composedParent(t) {
  var p = n.parent(t);
  if (p) return p;
  var i = n.shadowInfo(t);
  return i ? i[0] : null;
}
// (walks are bounded by COMPOSED_WALK, 00_events.js)
function composedContains(anc, node) {
  var k = 0;
  for (var t = node; t && k < COMPOSED_WALK; t = composedParent(t), k++) if (t === anc) return true;
  return false;
}
function inShadowTree(node) { return !!n.shadowInfo(n.root(node)); }
// Pre-insertion check done in script for the operations that remove something first
// (`replaceChild`, `replaceWith`, `replaceChildren`): a node may not go into its own
// shadow-including descendant.
function checkInsert(parent, node) {
  if (!(node instanceof Node)) return;
  var list = n.kind(node) === 11 && !n.shadowInfo(node) ? n.children(node, false) : [node];
  for (var i = 0; i < list.length; i++) {
    if (composedContains(list[i], parent)) throw new DOMException("Failed to execute on 'Node': The new child element contains the parent.", 'HierarchyRequestError');
  }
}
// Engine errors come as `Error('Name: message')`; scripts expect DOMExceptions.
function domError(e) {
  var m = e && typeof e.message === 'string' ? /^(HierarchyRequestError|NotFoundError|InvalidCharacterError): ?(.*)$/.exec(e.message) : null;
  return m ? new DOMException(m[2], m[1]) : e;
}
// What the caller's tree sees of a hit: `el` retargeted against `scope` (a document or shadow root).
function hitFor(scope, el) { return el ? retarget(el, scope) : null; }
function hitsFor(scope, el) {
  var out = [];
  for (var e = el, k = 0; e && k < COMPOSED_WALK; e = composedParent(e), k++) {
    if (n.kind(e) !== 1) continue;
    var r = retarget(e, scope);
    if (out.indexOf(r) < 0) out.push(r);
  }
  return out;
}

methods(Element.prototype, {
  attachShadow: function (init) {
    var mode = init && init.mode;
    if (mode !== 'open' && mode !== 'closed') {
      throw new TypeError("Failed to execute 'attachShadow' on 'Element': The provided value '" + mode + "' is not a valid enum value of type ShadowRootMode.");
    }
    var root;
    try { root = n.attachShadow(this, mode === 'closed', !!init.delegatesFocus); } catch (e) {
      throw new DOMException("Failed to execute 'attachShadow' on 'Element': " + String(e && e.message || e).replace(/^NotSupportedError: /, ''), 'NotSupportedError');
    }
    SLOTS.watch = true;
    slotCheck(root);
    return root;
  }
});
getter(Element.prototype, 'shadowRoot', function () {
  var r = n.shadowRoot(this), i = shadowOf(r);
  if (r) SLOTS.watch = true;  // (declarative roots are made without attachShadow)
  return i && !i[1] ? r : null;
});
getter(Element.prototype, 'part', function () { return new DOMTokenList(this, 'part'); });

// Slottables: the slot a node is assigned to, unless that slot is in a closed tree.
function assignedSlotOf() {
  var s = n.assignedSlot(this);
  if (!s) return null;
  var i = shadowOf(n.root(s));
  return i && i[1] ? null : s;
}
getter(Element.prototype, 'assignedSlot', assignedSlotOf);
getter(Text.prototype, 'assignedSlot', assignedSlotOf);

methods(Node.prototype, {
  getRootNode: function (opts) {
    var r = n.root(this);
    if (opts && opts.composed) {
      var i, k = 0;
      while ((i = n.shadowInfo(r)) && k++ < COMPOSED_WALK) r = n.root(i[0]);
    }
    return r;
  }
});

(function () {
  var SR = ShadowRoot.prototype;
  methods(SR, { getRootNode: Node.prototype.getRootNode });
  getter(SR, 'host', function () { var i = n.shadowInfo(this); return i ? i[0] : null; });
  getter(SR, 'mode', function () { var i = n.shadowInfo(this); return i && i[1] ? 'closed' : 'open'; });
  getter(SR, 'delegatesFocus', function () { var i = n.shadowInfo(this); return !!(i && i[2]); });
  getter(SR, 'slotAssignment', function () { return 'named'; });
  getter(SR, 'clonable', function () { return false; });
  getter(SR, 'serializable', function () { return false; });
  // the focused element, retargeted into this tree
  getter(SR, 'activeElement', function () {
    for (var a = n.active(), k = 0; a && k < COMPOSED_WALK; k++) {
      var r = n.root(a);
      if (r === this) return a;
      var i = n.shadowInfo(r);
      if (!i) return null;
      a = i[0];
    }
    return null;
  });
  // hits answered as this tree sees them
  methods(SR, {
    elementFromPoint: function (x, y) { return hitFor(this, n.elementAt(+x || 0, +y || 0)); },
    elementsFromPoint: function (x, y) { return hitsFor(this, n.elementAt(+x || 0, +y || 0)); }
  });
  getter(SR, 'styleSheets', function () { return styleSheetList(this); });
  getter(SR, 'adoptedStyleSheets', function () { return adoptedOf(this); }, function (v) { adopt(this, v); });
  getter(Document.prototype, 'adoptedStyleSheets', function () { return adoptedOf(this); }, function (v) { adopt(this, v); });
})();

// ── constructed style sheets adopted by a document or shadow root ──
var ADOPTED = new WeakMap();
function adoptedOf(scope) { return ADOPTED.get(scope) || []; }
function adopt(scope, list) {
  if (list === null || list === undefined || typeof list[Symbol.iterator] !== 'function') {
    throw new TypeError("Failed to set the 'adoptedStyleSheets' property: The provided value cannot be converted to a sequence.");
  }
  var sheets = Array.from(list), holders = [];
  for (var i = 0; i < sheets.length; i++) {
    var s = sheets[i];
    if (!(s instanceof CSSStyleSheet) || !s._holders) {
      throw new DOMException("Failed to set the 'adoptedStyleSheets' property: Can't adopt non-constructed stylesheets.", 'NotAllowedError');
    }
    var h = null;
    for (var j = 0; j < s._holders.length; j++) if (s._holders[j].scope === scope) h = s._holders[j].el;
    if (!h) {
      h = n.createElement('style');
      s._holders.push({ scope: scope, el: h });
    }
    // (a holder not adopted meanwhile missed the sheet's changes: it takes the text as it is now)
    n.setText(h, s._text());
    if (holders.indexOf(h) < 0) holders.push(h);
  }
  ADOPTED.set(scope, sheets);
  n.adopt(scope, holders);
  // a disabled sheet is disabled in every tree that adopts it
  for (i = 0; i < sheets.length; i++) if (sheets[i]._off) for (j = 0; j < sheets[i]._holders.length; j++) n.sheetDisabled(sheets[i]._holders[j].el, true);
}

// ── slots ──
function isSlot(node) { return n.kind(node) === 1 && n.tag(node) === 'slot' && inShadowTree(node); }
// Iterative, with a bound on how many slots it opens (nested slots form a tree of trees; a
// hostile page cannot make this recurse without end).
function flattenSlot(slot, out) {
  var stack = [[slot, 0]], opened = 0;
  while (stack.length && opened < COMPOSED_WALK) {
    var top = stack[stack.length - 1];
    if (top.length === 2) {
      opened++;
      var list = n.assigned(top[0]);
      if (!list.length) list = n.children(top[0], false).filter(function (c) { var k = n.kind(c); return k === 1 || k === 3; });
      top.push(list);
    }
    var items = top[2];
    if (top[1] >= items.length) { stack.pop(); continue; }
    var x = items[top[1]++];
    if (isSlot(x)) stack.push([x, 0]); else out.push(x);
  }
}
(function () {
  var S = HTML_CLASSES.HTMLSlotElement.prototype;
  reflectStr(S, 'name', 'name');
  methods(S, {
    assignedNodes: function (opts) {
      if (!(opts && opts.flatten)) return n.assigned(this);
      var out = [];
      if (isSlot(this)) flattenSlot(this, out);
      return out;
    },
    assignedElements: function (opts) {
      return this.assignedNodes(opts).filter(function (x) { return n.kind(x) === 1; });
    },
    // manual slot assignment is not supported: slots are always assigned by name
    assign: function () {}
  });
})();

// `slotchange`: after a change that can move nodes between slots, each slot of the trees
// concerned compares what it has now with what it had, in a microtask.
var SLOTS = { watch: false, prev: new WeakMap(), due: [], scheduled: false };
function slotCheck(root) {
  if (!root || SLOTS.due.indexOf(root) >= 0) return;
  SLOTS.due.push(root);
  if (!SLOTS.scheduled) {
    SLOTS.scheduled = true;
    Promise.resolve().then(slotFlush);
  }
}
function slotFlush() {
  SLOTS.scheduled = false;
  var roots = SLOTS.due;
  SLOTS.due = [];
  for (var r = 0; r < roots.length; r++) {
    var slots = n.byTag(roots[r], 'slot');
    for (var i = 0; i < slots.length; i++) {
      var s = slots[i], now = n.assigned(s), was = SLOTS.prev.get(s) || [];
      var same = now.length === was.length;
      for (var k = 0; same && k < now.length; k++) if (now[k] !== was[k]) same = false;
      if (same) continue;
      SLOTS.prev.set(s, now);
      dispatch(s, new Event('slotchange', { bubbles: true }));
    }
  }
}
// The trees whose slotting a change under `parent` can affect.
function slotTouch(parent) {
  if (!parent) return;
  var own = n.shadowRoot(parent);
  if (own) slotCheck(own);
  var r = n.root(parent);
  if (n.shadowInfo(r)) slotCheck(r);
}
(function () {
  var ins = n.insert, rem = n.remove, setA = n.setAttr, remA = n.removeAttr;
  n.insert = function (parent, child, before) {
    var from = SLOTS.watch && child instanceof Node ? n.parent(child) : null, r;
    try { r = ins(parent, child, before); } catch (e) { throw domError(e); }
    if (!SLOTS.watch) return r;
    slotTouch(from);
    slotTouch(parent);
    return r;
  };
  n.remove = function (c) {
    var p = SLOTS.watch && c instanceof Node ? n.parent(c) : null;
    var r = rem(c);
    slotTouch(p);
    return r;
  };
  var attr = function (el, name) {
    name = String(name).toLowerCase();
    if (name === 'slot') slotTouch(n.parent(el));
    else if (name === 'name' && n.tag(el) === 'slot') slotTouch(el);
  };
  n.setAttr = function (el, name, value) {
    var r = setA(el, name, value);
    if (SLOTS.watch) attr(el, name);
    return r;
  };
  n.removeAttr = function (el, name) {
    var r = remA(el, name);
    if (SLOTS.watch) attr(el, name);
    return r;
  };
})();
