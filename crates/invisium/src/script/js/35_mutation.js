
// ───────────────────────────── mutation observers ─────────────────────────────
// Every change script makes to the tree goes through a few natives (`n.insert`, `n.remove`,
// `n.setAttr`, `n.removeAttr`, `n.setText`). While any observer is registered they are wrapped
// to queue records; observers hear about them in a microtask, as the DOM standard says.
// (Changes the parser makes are not reported.)

var MO = { regs: new WeakMap(), active: 0, pending: [], scheduled: false };

class MutationRecord {
  constructor(type, target, f, old) {
    this.type = type;
    this.target = target;
    this.addedNodes = nodeList(f.added || []);
    this.removedNodes = nodeList(f.removed || []);
    this.previousSibling = f.prev || null;
    this.nextSibling = f.next || null;
    this.attributeName = f.name === undefined ? null : f.name;
    this.attributeNamespace = null;
    this.oldValue = old && f.old !== undefined ? f.old : null;
  }
}

// The observers that want a record of `type` at `target`: observer -> whether it wants the old value.
function moInterested(target, type, name) {
  var out = null;
  for (var t = target; t; t = n.parent(t)) {
    var list = MO.regs.get(t);
    if (!list) continue;
    for (var i = 0; i < list.length; i++) {
      var o = list[i].opts, obs = list[i].obs;
      if (t !== target && !o.subtree) continue;
      var want = false;
      if (type === 'attributes') {
        if (!o.attributes || (o.attributeFilter && o.attributeFilter.indexOf(name) < 0)) continue;
        want = o.attributeOldValue;
      } else if (type === 'characterData') {
        if (!o.characterData) continue;
        want = o.characterDataOldValue;
      } else if (!o.childList) continue;
      if (!out) out = new Map();
      out.set(obs, !!(out.get(obs) || want));
    }
  }
  return out;
}

// At most this many records wait for one observer; past it new records are dropped (and the
// page told once), so a page that mutates in a loop cannot grow memory without bound.
var MO_CAP = 100000;
// `who`: what moInterested answered before the change (asked now when not given).
function moQueue(type, target, f, who) {
  if (who === undefined) who = moInterested(target, type, f.name);
  if (!who) return;
  who.forEach(function (old, obs) {
    if (obs._records.length >= MO_CAP) {
      if (!obs._dropped) { obs._dropped = true; n.log(2, 'MutationObserver: more than ' + MO_CAP + ' records are waiting; later records are dropped'); }
      return;
    }
    obs._records.push(new MutationRecord(type, target, f, old));
    if (MO.pending.indexOf(obs) < 0) MO.pending.push(obs);
  });
  if (!MO.scheduled) {
    MO.scheduled = true;
    Promise.resolve().then(moNotify);
  }
}

function moNotify() {
  MO.scheduled = false;
  var list = MO.pending;
  MO.pending = [];
  for (var i = 0; i < list.length; i++) {
    var obs = list[i], recs = obs._records;
    obs._records = [];
    obs._dropped = false;
    if (!recs.length) continue;
    try { obs._cb.call(obs, recs, obs); } catch (e) { reportError(e); }
  }
}

class MutationObserver {
  constructor(cb) {
    if (typeof cb !== 'function') throw new TypeError("Failed to construct 'MutationObserver': parameter 1 is not of type 'Function'.");
    hide(this, '_cb', cb);
    hide(this, '_records', []);
    hide(this, '_nodes', []);
    hide(this, '_dropped', false);
  }
  observe(target, opts) {
    if (!(target instanceof Node)) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.");
    opts = opts || {};
    var o = {
      childList: !!opts.childList, subtree: !!opts.subtree,
      attributes: opts.attributes, characterData: opts.characterData,
      attributeOldValue: !!opts.attributeOldValue, characterDataOldValue: !!opts.characterDataOldValue,
      attributeFilter: opts.attributeFilter ? Array.from(opts.attributeFilter, function (x) { return String(x).toLowerCase(); }) : null
    };
    if ((o.attributeOldValue || o.attributeFilter) && o.attributes === undefined) o.attributes = true;
    if (o.characterDataOldValue && o.characterData === undefined) o.characterData = true;
    o.attributes = !!o.attributes;
    o.characterData = !!o.characterData;
    if (!o.childList && !o.attributes && !o.characterData) {
      throw new TypeError("Failed to execute 'observe' on 'MutationObserver': The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.");
    }
    if ((o.attributeOldValue || o.attributeFilter) && !o.attributes) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': attribute options need 'attributes'.");
    if (o.characterDataOldValue && !o.characterData) throw new TypeError("Failed to execute 'observe' on 'MutationObserver': 'characterDataOldValue' needs 'characterData'.");
    var list = MO.regs.get(target);
    if (!list) { list = []; MO.regs.set(target, list); }
    for (var i = 0; i < list.length; i++) {
      if (list[i].obs === this) { list[i].opts = o; return; }
    }
    list.push({ obs: this, opts: o });
    this._nodes.push(target);
    MO.active++;
  }
  disconnect() {
    for (var i = 0; i < this._nodes.length; i++) {
      var list = MO.regs.get(this._nodes[i]);
      if (!list) continue;
      for (var j = list.length - 1; j >= 0; j--) {
        if (list[j].obs === this) { list.splice(j, 1); MO.active--; }
      }
    }
    this._nodes = [];
    this._records = [];
  }
  takeRecords() { var r = this._records; this._records = []; this._dropped = false; return r; }
}

(function () {
  var ins = n.insert, rem = n.remove, setA = n.setAttr, remA = n.removeAttr, setT = n.setText;
  n.insert = function (parent, child, before) {
    if (!MO.active || !(child instanceof Node)) return ins(parent, child, before);
    var frag = n.kind(child) === 11;
    var from = frag ? null : n.parent(child), fprev = null, fnext = null;
    // who listens is decided before the change; node lists are gathered only for them
    var whoTo = moInterested(parent, 'childList'), whoFrom = from ? moInterested(from, 'childList') : null;
    if (!whoTo && !whoFrom) return ins(parent, child, before);
    var added = whoTo ? (frag ? n.children(child, false) : [child]) : null;
    if (whoFrom) { fprev = n.prev(child); fnext = n.next(child); }
    var r = ins(parent, child, before);
    if (whoFrom) moQueue('childList', from, { removed: [child], prev: fprev === child ? null : fprev, next: fnext === child ? null : fnext }, whoFrom);
    if (added && added.length) moQueue('childList', parent, { added: added, prev: n.prev(added[0]), next: n.next(added[added.length - 1]) }, whoTo);
    return r;
  };
  n.remove = function (c) {
    var p = MO.active && c instanceof Node ? n.parent(c) : null;
    var who = p ? moInterested(p, 'childList') : null;
    if (!who) return rem(c);
    var prev = n.prev(c), next = n.next(c);
    var r = rem(c);
    moQueue('childList', p, { removed: [c], prev: prev, next: next }, who);
    return r;
  };
  n.setAttr = function (el, name, value) {
    if (!MO.active) return setA(el, name, value);
    var old = n.getAttr(el, name);
    var r = setA(el, name, value);
    moQueue('attributes', el, { name: String(name).toLowerCase(), old: old });
    return r;
  };
  n.removeAttr = function (el, name) {
    if (!MO.active || !n.hasAttr(el, name)) return remA(el, name);
    var old = n.getAttr(el, name);
    var r = remA(el, name);
    moQueue('attributes', el, { name: String(name).toLowerCase(), old: old });
    return r;
  };
  // (at, count, added: a character-data replacement, see charReplace)
  n.setText = function (node, v, at, count, added) {
    if (!MO.active || !(node instanceof Node)) return setT(node, v, at, count, added);
    var k = n.kind(node);
    if (k === 3 || k === 8) {
      var old = n.text(node);
      var r = setT(node, v, at, count, added);
      moQueue('characterData', node, { old: old });
      return r;
    }
    var who = moInterested(node, 'childList');
    if (!who) return setT(node, v);
    var removed = n.children(node, false);
    var r2 = setT(node, v);
    var added = n.children(node, false);
    if (removed.length || added.length) moQueue('childList', node, { added: added, removed: removed }, who);
    return r2;
  };
})();
