(function (n, g) {
'use strict';
// The DOM that page scripts see, built on the native primitives in `n`.
// This file and the ones after it are concatenated into one function body.

var defineProp = Object.defineProperty;
var L = Symbol('listeners');
var H = Symbol('handlers');
var hasOwn = function (o, k) { return Object.prototype.hasOwnProperty.call(o, k); };

function hide(obj, name, value) {
  defineProp(obj, name, { value: value, writable: true, configurable: true, enumerable: false });
}
function getter(obj, name, get, set) {
  defineProp(obj, name, { get: get, set: set, configurable: true, enumerable: true });
}
function methods(proto, table) {
  for (var k in table) if (hasOwn(table, k)) hide(proto, k, table[k]);
}

var DOM_CODES = {
  IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5,
  NoModificationAllowedError: 7, NotFoundError: 8, NotSupportedError: 9, InvalidStateError: 11,
  SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15,
  SecurityError: 18, NetworkError: 19, AbortError: 20, QuotaExceededError: 22, TimeoutError: 23,
  DataCloneError: 25
};
function DOMException(message, name) {
  var e = new Error(message === undefined ? '' : String(message));
  e.name = name === undefined ? 'Error' : String(name);
  e.code = DOM_CODES[e.name] || 0;
  Object.setPrototypeOf(e, DOMException.prototype);
  return e;
}
DOMException.prototype = Object.create(Error.prototype);
hide(DOMException.prototype, 'constructor', DOMException);

function describe(e) {
  try {
    if (e && typeof e === 'object' && (e.message !== undefined || e.name !== undefined)) {
      return (e.name || 'Error') + ': ' + e.message;
    }
    return String(e);
  } catch (x) {
    return 'unprintable error';
  }
}
// The innermost frames of an error's stack, for the console: where it was thrown. The engine's
// own frames (`invisium:`) do not count towards the three, so an error the engine throws still
// says which page code called it.
function whereThrown(e) {
  try {
    if (!e || typeof e.stack !== 'string') return '';
    var lines = e.stack.split(String.fromCharCode(10)), out = [], page = 0;
    for (var i = 0; i < lines.length && page < 3 && out.length < 8; i++) {
      var l = lines[i].trim();
      if (l.slice(0, 3) !== 'at ') continue;
      out.push(l.slice(3));
      if (l.indexOf('invisium:') < 0) page++;
    }
    return out.length ? ' [at ' + out.join(' < ') + ']' : '';
  } catch (x) {
    return '';
  }
}
// A worker's global reports its errors its own way (to the worker's owner); a page has none.
var errorHook = null;
function reportError(e) {
  if (errorHook) { errorHook(e); return; }
  n.log(3, 'Uncaught ' + describe(e) + whereThrown(e));
  try {
    if (typeof g.onerror === 'function') g.onerror(describe(e), '', 0, 0, e);
  } catch (x) {}
}

// ───────────────────────────── events ─────────────────────────────

class Event {
  constructor(type, init) {
    init = init || {};
    this.type = String(type);
    this.bubbles = !!init.bubbles;
    this.cancelable = !!init.cancelable;
    this.composed = !!init.composed;
    this.target = null;
    this.currentTarget = null;
    this.eventPhase = 0;
    this.defaultPrevented = false;
    this.isTrusted = false;
    this.timeStamp = n.now();
    hide(this, '_stop', false);
    hide(this, '_stopNow', false);
    hide(this, '_passive', false);
    hide(this, '_path', null);
  }
  preventDefault() { if (this.cancelable && !this._passive) this.defaultPrevented = true; }
  stopPropagation() { this._stop = true; }
  stopImmediatePropagation() { this._stop = true; this._stopNow = true; }
  // during dispatch: the path, without nodes of closed shadow trees the current target is not in
  composedPath() {
    if (!this._path || this.eventPhase === 0) return [];
    var cur = this.currentTarget;
    return this._path.filter(function (x) { return !closedFrom(x, cur); });
  }
  initEvent(type, bubbles, cancelable) {
    this.type = String(type); this.bubbles = !!bubbles; this.cancelable = !!cancelable;
  }
  get srcElement() { return this.target; }
  get returnValue() { return !this.defaultPrevented; }
  set returnValue(v) { if (v === false) this.preventDefault(); }
  get cancelBubble() { return this._stop; }
  set cancelBubble(v) { if (v) this._stop = true; }
}
Event.NONE = 0; Event.CAPTURING_PHASE = 1; Event.AT_TARGET = 2; Event.BUBBLING_PHASE = 3;

function copyInit(ev, init, defaults) {
  for (var k in defaults) if (hasOwn(defaults, k)) ev[k] = init && init[k] !== undefined ? init[k] : defaults[k];
}

class CustomEvent extends Event {
  constructor(type, init) { super(type, init); this.detail = init && init.detail !== undefined ? init.detail : null; }
  initCustomEvent(type, bubbles, cancelable, detail) { this.initEvent(type, bubbles, cancelable); this.detail = detail; }
}
class UIEvent extends Event {
  constructor(type, init) { super(type, init); this.view = g; this.detail = (init && init.detail) || 0; }
}
var MODS = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };
class MouseEvent extends UIEvent {
  constructor(type, init) {
    super(type, init);
    copyInit(this, init, MODS);
    copyInit(this, init, { clientX: 0, clientY: 0, screenX: 0, screenY: 0, button: 0, buttons: 0, relatedTarget: null, movementX: 0, movementY: 0 });
    var v = n.viewNow();
    this.pageX = this.clientX + v[2]; this.pageY = this.clientY + v[3];
    this.x = this.clientX; this.y = this.clientY;
    this.which = this.button + 1;
  }
  // where the pointer is inside the element the event is at
  get offsetX() { var t = this.target; return t && t.nodeType === 1 ? this.clientX - n.rect(t)[0] : this.clientX; }
  get offsetY() { var t = this.target; return t && t.nodeType === 1 ? this.clientY - n.rect(t)[1] : this.clientY; }
  get layerX() { return this.pageX; }
  get layerY() { return this.pageY; }
  getModifierState(k) { return k === 'Control' ? this.ctrlKey : k === 'Shift' ? this.shiftKey : k === 'Alt' ? this.altKey : false; }
}
class PointerEvent extends MouseEvent {
  constructor(type, init) {
    super(type, init);
    copyInit(this, init, { pointerId: 1, pointerType: 'mouse', isPrimary: true, width: 1, height: 1, pressure: 0,
      tangentialPressure: 0, tiltX: 0, tiltY: 0, twist: 0 });
  }
  getCoalescedEvents() { return [this]; }
  getPredictedEvents() { return []; }
}
class WheelEvent extends MouseEvent {
  constructor(type, init) { super(type, init); copyInit(this, init, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 }); }
}
class KeyboardEvent extends UIEvent {
  constructor(type, init) {
    super(type, init);
    copyInit(this, init, MODS);
    copyInit(this, init, { key: '', code: '', keyCode: 0, which: 0, charCode: 0, repeat: false, location: 0, isComposing: false });
    if (!this.which) this.which = this.keyCode;
  }
  getModifierState(k) { return k === 'Control' ? this.ctrlKey : k === 'Shift' ? this.shiftKey : k === 'Alt' ? this.altKey : false; }
}
class FocusEvent extends UIEvent {
  constructor(type, init) { super(type, init); this.relatedTarget = (init && init.relatedTarget) || null; }
}
class InputEvent extends UIEvent {
  constructor(type, init) { super(type, init); copyInit(this, init, { data: null, inputType: '', isComposing: false }); }
}
class SubmitEvent extends Event {
  constructor(type, init) { super(type, init); this.submitter = (init && init.submitter) || null; }
}
class ErrorEvent extends Event {
  constructor(type, init) { super(type, init); copyInit(this, init, { message: '', filename: '', lineno: 0, colno: 0, error: null }); }
}
class HashChangeEvent extends Event {
  constructor(type, init) { super(type, init); copyInit(this, init, { oldURL: '', newURL: '' }); }
}
class PopStateEvent extends Event {
  constructor(type, init) { super(type, init); this.state = init && init.state !== undefined ? init.state : null; }
}
class ProgressEvent extends Event {
  constructor(type, init) { super(type, init); copyInit(this, init, { lengthComputable: false, loaded: 0, total: 0 }); }
}
class MessageEvent extends Event {
  constructor(type, init) { super(type, init); copyInit(this, init, { data: null, origin: '', lastEventId: '', source: null, ports: [] }); }
}
class TransitionEvent extends Event {
  constructor(type, init) { super(type, init); copyInit(this, init, { propertyName: '', elapsedTime: 0, pseudoElement: '' }); }
}
class AnimationEvent extends Event {
  constructor(type, init) { super(type, init); copyInit(this, init, { animationName: '', elapsedTime: 0, pseudoElement: '' }); }
}
class TouchEvent extends UIEvent {
  constructor(type, init) { super(type, init); copyInit(this, init, { touches: [], targetTouches: [], changedTouches: [] }); }
}

class EventTarget {
  addEventListener(type, cb, opts) {
    if (cb === null || cb === undefined) return;
    type = String(type);
    var isObj = opts !== null && typeof opts === 'object';
    var capture = isObj ? !!opts.capture : !!opts;
    var map = this[L];
    if (!map) { map = Object.create(null); hide(this, L, map); }
    var list = map[type] || (map[type] = []);
    for (var i = 0; i < list.length; i++) if (list[i].cb === cb && list[i].capture === capture) return;
    var entry = { cb: cb, capture: capture, once: isObj && !!opts.once, passive: isObj && !!opts.passive, removed: false };
    list.push(entry);
    // the window scrolls by itself unless a wheel listener might cancel it (page_scroll.rs)
    if ((type === 'wheel' || type === 'mousewheel') && n.wheelListen) n.wheelListen(entry.passive);
    // and scrolls by key unless a key listener might cancel it (page_keys.rs)
    if ((type === 'keydown' || type === 'keypress') && !entry.passive && n.keyListen) n.keyListen();
    if (isObj && opts.signal && typeof opts.signal.addEventListener === 'function') {
      var self = this;
      opts.signal.addEventListener('abort', function () { self.removeEventListener(type, cb, capture); });
    }
  }
  removeEventListener(type, cb, opts) {
    var map = this[L];
    var list = map && map[String(type)];
    if (!list) return;
    var capture = opts !== null && typeof opts === 'object' ? !!opts.capture : !!opts;
    for (var i = 0; i < list.length; i++) {
      if (list[i].cb === cb && list[i].capture === capture) { list[i].removed = true; list.splice(i, 1); return; }
    }
  }
  dispatchEvent(ev) {
    if (!ev || typeof ev.type !== 'string') throw new TypeError('dispatchEvent needs an Event');
    return dispatch(this, ev);
  }
}

// Walks up the composed tree stop after this many steps whatever happens (insertion refuses
// cycles; this only keeps a mistake from hanging the page).
var COMPOSED_WALK = 100000;

// The next stop on an event's path. Across shadow trees: a node assigned to a slot goes to the
// slot, a shadow root to its host (unless the event is not composed and started in that tree).
function eventParent(t, ev, root0) {
  if (t === g) return null;
  if (t === document) return g;
  if (t instanceof Node) {
    var p = n.parent(t);
    if (p === null) {
      var i = n.shadowInfo ? n.shadowInfo(t) : null;
      if (!i || (!ev.composed && t === root0)) return null;
      return i[0];
    }
    if (n.kind(p) === 1 && n.shadowRoot && n.shadowRoot(p)) {
      var s = n.assignedSlot(t);
      if (s) return s;
    }
    return p;
  }
  return null;
}
// `a` as seen from `b`: leaves each shadow tree that does not hold `b` for its host.
// (composedContains and COMPOSED_WALK are in 43_shadow.js; every walk is bounded.)
function retarget(a, b) {
  for (var k = 0; k < COMPOSED_WALK; k++) {
    var r = n.root(a), i = n.shadowInfo(r);
    if (!i) return a;
    if (b instanceof Node && composedContains(r, b)) return a;
    a = i[0];
  }
  return a;
}
// Is `x` hidden from a listener at `cur` (in a closed shadow tree that does not hold `cur`)?
function closedFrom(x, cur) {
  if (!(x instanceof Node) || !n.shadowInfo) return false;
  for (var r = n.root(x), k = 0, i; (i = n.shadowInfo(r)) && k < COMPOSED_WALK; r = n.root(i[0]), k++) {
    if (i[1] && !(cur instanceof Node && composedContains(r, cur))) return true;
  }
  return false;
}

function invoke(target, ev, phase) {
  ev.currentTarget = target;
  ev.eventPhase = phase;
  var map = target[L];
  var list = map && map[ev.type];
  if (list && list.length) {
    var copy = list.slice();
    for (var i = 0; i < copy.length; i++) {
      var l = copy[i];
      if (l.removed) continue;
      if (phase === 1 && !l.capture) continue;
      if (phase === 3 && l.capture) continue;
      if (l.once) { l.removed = true; var at = list.indexOf(l); if (at >= 0) list.splice(at, 1); }
      ev._passive = l.passive;
      try {
        if (typeof l.cb === 'function') l.cb.call(target, ev);
        else if (l.cb && typeof l.cb.handleEvent === 'function') l.cb.handleEvent(ev);
      } catch (e) { reportError(e); }
      ev._passive = false;
      if (ev._stopNow) return;
    }
  }
  // window.onerror has its own signature and is called by the error reporter instead
  if (phase !== 1 && !(target === g && ev.type === 'error')) {
    var h = target['on' + ev.type];
    // `<body onscroll>` is the window's handler (HTML: window-reflecting body handlers)
    if (h == null && target === g && ev.type === 'scroll' && g.document && g.document.body) h = g.document.body.onscroll;
    if (typeof h === 'function') {
      try { if (h.call(target, ev) === false) ev.preventDefault(); } catch (e) { reportError(e); }
    }
  }
}

function dispatch(target, ev) {
  ev.target = target;
  var path = [];
  // an event that starts in a shadow tree shows each listener outside it the host instead
  var root0 = null, shadowed = false;
  if (n.shadowInfo && target instanceof Node) { root0 = n.root(target); shadowed = !!n.shadowInfo(root0); }
  // `relatedTarget` (focus, mouse) is retargeted for each listener the same way
  var rel = n.shadowInfo && ev.relatedTarget instanceof Node && n.shadowInfo(n.root(ev.relatedTarget)) ? ev.relatedTarget : null;
  // `load` on a document resource does not reach the window
  for (var p = eventParent(target, ev, root0); p && path.length < COMPOSED_WALK; p = eventParent(p, ev, root0)) {
    if (p === g && ev.type === 'load') break;
    path.push(p);
  }
  ev._path = [target].concat(path);
  var tg = shadowed ? path.map(function (c) { return retarget(target, c); }) : null;
  var at = function (k) {
    if (tg) ev.target = k < 0 ? target : tg[k];
    if (rel) ev.relatedTarget = retarget(rel, k < 0 ? target : path[k]);
  };
  ev._stop = false; ev._stopNow = false;
  for (var i = path.length - 1; i >= 0 && !ev._stop; i--) { at(i); invoke(path[i], ev, 1); }
  at(-1);
  if (!ev._stop) invoke(target, ev, 2);
  for (var j = 0; j < path.length && !ev._stop; j++) {
    // a host the event was retargeted to hears it as its own, bubbling or not
    var own = tg && tg[j] === path[j];
    if (!ev.bubbles && !own) continue;
    at(j);
    invoke(path[j], ev, 3);
  }
  if (tg) ev.target = tg.length ? tg[tg.length - 1] : target;
  if (rel) ev.relatedTarget = retarget(rel, document);
  ev.currentTarget = null;
  ev.eventPhase = 0;
  return !ev.defaultPrevented;
}

var EVENT_CLASSES = {
  click: MouseEvent, dblclick: MouseEvent, mousedown: MouseEvent, mouseup: MouseEvent, mousemove: MouseEvent,
  mouseover: MouseEvent, mouseout: MouseEvent, mouseenter: MouseEvent, mouseleave: MouseEvent,
  contextmenu: MouseEvent, auxclick: MouseEvent, wheel: WheelEvent,
  pointerdown: PointerEvent, pointerup: PointerEvent, pointermove: PointerEvent, pointerover: PointerEvent,
  pointerout: PointerEvent, pointerenter: PointerEvent, pointerleave: PointerEvent, pointercancel: PointerEvent,
  gotpointercapture: PointerEvent, lostpointercapture: PointerEvent,
  keydown: KeyboardEvent, keyup: KeyboardEvent, keypress: KeyboardEvent,
  focus: FocusEvent, blur: FocusEvent, focusin: FocusEvent, focusout: FocusEvent,
  input: InputEvent, beforeinput: InputEvent, submit: SubmitEvent,
  hashchange: HashChangeEvent, popstate: PopStateEvent
};
var NO_BUBBLE = { focus: 1, blur: 1, load: 1, unload: 1, mouseenter: 1, mouseleave: 1, pointerenter: 1, pointerleave: 1, scroll: 0, resize: 1, error: 1 };
var NO_CANCEL = { input: 1, change: 1, focus: 1, blur: 1, focusin: 1, focusout: 1, load: 1, scroll: 1, resize: 1, DOMContentLoaded: 1, mouseenter: 1, mouseleave: 1, hashchange: 1, popstate: 1 };

// Build and dispatch an event the browser itself raised (input, lifecycle). Returns false if
// a listener cancelled it.
// User-input events cross shadow boundaries (UI Events: composed); `mouseenter`/`leave`,
// `pointerenter`/`leave`, `load`, `error`, `change`, `submit`, `scroll`... do not.
var COMPOSED = {
  click: 1, dblclick: 1, auxclick: 1, contextmenu: 1, mousedown: 1, mouseup: 1, mousemove: 1, mouseover: 1, mouseout: 1,
  wheel: 1, pointerdown: 1, pointerup: 1, pointermove: 1, pointerover: 1, pointerout: 1, pointercancel: 1,
  gotpointercapture: 1, lostpointercapture: 1, keydown: 1, keyup: 1, keypress: 1, focus: 1, blur: 1, focusin: 1,
  focusout: 1, input: 1, beforeinput: 1, touchstart: 1, touchend: 1, touchmove: 1, touchcancel: 1,
  compositionstart: 1, compositionupdate: 1, compositionend: 1, dragstart: 1, drag: 1, dragend: 1, dragenter: 1,
  dragleave: 1, dragover: 1, drop: 1, copy: 1, cut: 1, paste: 1
};
function trusted(target, type, init) {
  init = init || {};
  if (init.composed === undefined) init.composed = !!COMPOSED[type];
  if (init.bubbles === undefined) init.bubbles = !NO_BUBBLE[type];
  if (init.cancelable === undefined) init.cancelable = !NO_CANCEL[type];
  var C = EVENT_CLASSES[type] || Event;
  var ev = new C(type, init);
  ev.isTrusted = true;
  return dispatch(target, ev);
}

// ───────────────────────────── the pointer ─────────────────────────────

// What scripts were last told about the pointer: the element under it, where it is, which
// buttons are down, the element that captured it, and whether the page cancelled the mouse
// events of the press that is going on.
var PTR = { over: null, x: 0, y: 0, known: false, buttons: 0, capture: null, noMouse: false };

function pointerEvent(target, type, s, related) {
  return trusted(target, type, {
    clientX: s.x, clientY: s.y, screenX: s.x, screenY: s.y, button: s.button, buttons: s.buttons,
    ctrlKey: s.ctrl, shiftKey: s.shift, altKey: s.alt, movementX: s.mx, movementY: s.my,
    relatedTarget: related || null, pressure: s.buttons ? 0.5 : 0, detail: s.detail || 0
  });
}

function elementChain(el) {
  var out = [];
  // (through shadow roots to their hosts)
  for (var p = el; p && out.length < COMPOSED_WALK; p = composedParent(p)) {
    var k = n.kind(p);
    if (k === 1) out.push(p); else if (k !== 11) break;
  }
  return out;
}

// The pointer went from over `from` to over `to` (null = not over the page): `out` and `over`
// at the two elements, `leave` and `enter` at every element it left or came into. All the
// pointer events of the crossing come first, then the mouse events.
function pointerCrossed(from, to, s) {
  var a = from ? elementChain(from) : [], b = to ? elementChain(to) : [], i;
  var kinds = PTR.noMouse ? ['pointer'] : ['pointer', 'mouse'];
  for (var k = 0; k < kinds.length; k++) {
    var p = kinds[k];
    if (from) {
      pointerEvent(from, p + 'out', s, to);
      for (i = 0; i < a.length; i++) if (b.indexOf(a[i]) < 0) pointerEvent(a[i], p + 'leave', s, to);
    }
    if (to) {
      pointerEvent(to, p + 'over', s, from);
      for (i = b.length - 1; i >= 0; i--) if (a.indexOf(b[i]) < 0) pointerEvent(b[i], p + 'enter', s, from);
    }
  }
}

// Scripts hear that the pointer is over `over` now (null = not over the page), if that is news.
function pointerOver(over, s) {
  if (over === PTR.over) return;
  var from = PTR.over, button = s.button;
  PTR.over = over;
  s.button = 0;
  pointerCrossed(from && from.isConnected ? from : null, over, s);
  s.button = button;
}

// Pointer input, as the engine tells it: `kind` 0 = it moved, 1 = a button went down, 2 = a
// button came up, 3 = it left the page. `target` is the element under it. Returns false if
// the page cancelled the mouse event of a press or a release.
function pointerInput(kind, target, x, y, button, buttons, mods) {
  var s = {
    x: x, y: y, button: button, buttons: buttons, ctrl: !!(mods & 1), shift: !!(mods & 2), alt: !!(mods & 4),
    mx: PTR.known ? x - PTR.x : 0, my: PTR.known ? y - PTR.y : 0
  };
  PTR.x = x; PTR.y = y; PTR.known = kind !== 3; PTR.buttons = buttons;
  if (kind === 3) target = null;
  // an element that captured the pointer gets its events, and counts as what the pointer is
  // over, until the buttons are up (or the element is gone)
  if (PTR.capture && !PTR.capture.isConnected) PTR.capture = null;
  var dest = target && PTR.capture ? PTR.capture : target;
  pointerOver(dest, s);
  if (kind === 3 || !target) return true;
  if (kind === 0) {
    s.button = -1;
    pointerEvent(dest, 'pointermove', s);
    s.button = 0;
    if (!PTR.noMouse) pointerEvent(dest, 'mousemove', s);
    return true;
  }
  s.detail = 1;
  if (kind === 1) {
    // a page that cancels `pointerdown` gets no mouse events until the buttons are up again
    PTR.noMouse = !pointerEvent(dest, 'pointerdown', s);
    return PTR.noMouse ? true : pointerEvent(dest, 'mousedown', s);
  }
  var ok = true;
  pointerEvent(dest, 'pointerup', s);
  if (!PTR.noMouse) ok = pointerEvent(dest, 'mouseup', s);
  if (!buttons) {
    PTR.noMouse = false;
    if (PTR.capture) {
      var c = PTR.capture;
      PTR.capture = null;
      pointerEvent(c, 'lostpointercapture', s);
      // the pointer is over what is really under it again
      pointerOver(target, s);
    }
  }
  return ok;
}
