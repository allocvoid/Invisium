// Other documents: the ones this document is framed in, and the ones in its frames.
//
// Every document has a script engine of its own, so documents never share objects, whatever
// their origins. The window of another document is a stand-in that can be sent messages and
// answers what a browser answers about a window of another origin (closed, length, parent, top,
// window, self, frames, opener, its frames by index, `location` to navigate it). Reading or
// writing anything else throws a SecurityError across origins; where both documents are of the
// same origin (a browser would give full access, which this engine cannot) it reads as
// undefined and writes are ignored, so unguarded feature checks keep running. For the engine a
// stand-in is a route: `up` documents above this one, or down through the frame elements of
// `path` (the first an element of this document, the rest node ids of the documents below).

var UP_WINDOWS = [];
// frame element -> { w: its stand-in, deeper: Map(route below it -> stand-in), least recently
// used first }
var DOWN_WINDOWS = new WeakMap();
var MAX_DEEPER = 128;
var MAX_PATH = 8;

function crossDocError(what) {
  return new DOMException("Blocked a frame from accessing '" + what + "' of another document's window: documents do not share objects.", 'SecurityError');
}

function windowTop() {
  var d = n.frameDepth();
  return d > 0 ? upWindow(d) : g;
}

function standIn(up, path) {
  var self, loc = null, hist = null;
  // anything a cross-origin window does not offer: undefined where the origins are the same
  var deny = function (k) {
    if (n.frameSameOrigin(up, path)) return undefined;
    throw crossDocError(k);
  };
  var go = function (url) { n.frameNavigate(up, path, String(url)); };
  var post = function postMessage(message, targetOrigin, transfer) { frameSend(up, path, message, targetOrigin, transfer, arguments.length); };
  var noop = function () {};
  var props = {
    postMessage: post, focus: noop, blur: noop, close: noop,
    toString: function toString() { return '[object Window]'; },
    valueOf: function valueOf() { return self; },
  };
  var getters = {
    closed: function () { return up ? false : n.frameClosed(path); },
    length: function () { return up ? 0 : n.frameLength(path); },
    parent: function () {
      if (up) return up < n.frameDepth() ? upWindow(up + 1) : self;
      return path.length === 1 ? g : downWindow(path.slice(0, path.length - 1));
    },
    top: windowTop,
    window: function () { return self; },
    self: function () { return self; },
    frames: function () { return self; },
    opener: function () { return null; },
    location: function () {
      if (!loc) loc = new Proxy(Object.create(null), {
        get: function (t, k) {
          if (k === 'replace' || k === 'assign') return go;
          if (k === Symbol.toStringTag) return 'Location';
          if (typeof k !== 'string' || k === 'then') return undefined;
          return deny('location.' + k);
        },
        set: function (t, k, v) {
          if (k === 'href') { go(v); return true; }
          if (deny('location.' + String(k)) === undefined) return true;
        },
        getPrototypeOf: function () { return null; },
      });
      return loc;
    },
  };
  var own = function (k) { return typeof k === 'string' && (Object.prototype.hasOwnProperty.call(props, k) || Object.prototype.hasOwnProperty.call(getters, k)); };
  var read = function (k) { return Object.prototype.hasOwnProperty.call(props, k) ? props[k] : getters[k](); };
  // its frames by index (`w[0]`): only below this document is it known which they are
  var index = function (k) {
    if (up || path.length >= MAX_PATH) return undefined;
    var id = n.frameChild(path, +k);
    return id >= 0 ? downWindow(path.concat([id])) : undefined;
  };
  var isIndex = function (k) { return typeof k === 'string' && /^(0|[1-9][0-9]{0,5})$/.test(k); };
  self = new Proxy(Object.create(null), {
    get: function (t, k) {
      if (own(k)) return read(k);
      if (isIndex(k)) return index(k);
      if (k === Symbol.toStringTag) return 'Window';
      // what promise resolution and a few generic checks look for: nothing
      if (typeof k !== 'string' || k === 'then') return undefined;
      if (k === 'history' && n.frameSameOrigin(up, path)) return hist || (hist = borrowedHistory());
      return deny(k);
    },
    set: function (t, k, v) {
      if (k === 'location') { go(v); return true; }
      if (deny(String(k)) === undefined) return true;
    },
    has: function (t, k) { return own(k) || (isIndex(k) && index(k) !== undefined); },
    defineProperty: function (t, k) { throw crossDocError(String(k)); },
    deleteProperty: function (t, k) { throw crossDocError(String(k)); },
    getOwnPropertyDescriptor: function (t, k) {
      if (own(k)) return { value: read(k), writable: false, enumerable: false, configurable: true };
      if (isIndex(k)) { var w = index(k); return w === undefined ? undefined : { value: w, writable: false, enumerable: false, configurable: true }; }
      if (typeof k !== 'string' || k === 'then') return undefined;
      return deny(k);
    },
    ownKeys: function () { return Object.keys(props).concat(Object.keys(getters)); },
    getPrototypeOf: function () { return null; },
    setPrototypeOf: function () { return false; },
    preventExtensions: function () { return false; },
  });
  return self;
}

// The `history` of a window of the same origin. Pages take `pushState` and `replaceState` from
// a fresh blank frame to have versions no other script has wrapped, and call them on their own
// `history`: called so, they act on this document's history as a browser's would. Called on
// the other window's history itself they do nothing (that history is in another engine).
function borrowedHistory() {
  var mine = function (h) { return h === g.history; };
  var o = {
    pushState: function pushState(state, title, url) { if (mine(this)) g.history.pushState(state, title, url); },
    replaceState: function replaceState(state, title, url) { if (mine(this)) g.history.replaceState(state, title, url); },
    back: function back() { if (mine(this)) g.history.back(); },
    forward: function forward() { if (mine(this)) g.history.forward(); },
    go: function go(d) { if (mine(this)) g.history.go(d); },
  };
  Object.defineProperty(o, 'length', { get: function () { return 1; }, enumerable: true });
  Object.defineProperty(o, 'state', { get: function () { return null; }, enumerable: true });
  o.scrollRestoration = 'auto';
  return o;
}

function upWindow(k) {
  if (!UP_WINDOWS[k]) UP_WINDOWS[k] = standIn(k, null);
  return UP_WINDOWS[k];
}

function downWindow(path) {
  var el = path[0], e = DOWN_WINDOWS.get(el);
  if (!e) { e = { w: null, deeper: new Map() }; DOWN_WINDOWS.set(el, e); }
  if (path.length === 1) {
    if (!e.w) e.w = standIn(0, [el]);
    return e.w;
  }
  var key = path.slice(1).join(','), w = e.deeper.get(key);
  if (w) {
    // (used again: now the most recent)
    e.deeper.delete(key);
  } else {
    // the least recently used route goes; routes in use stay the same objects
    if (e.deeper.size >= MAX_DEEPER) e.deeper.delete(e.deeper.keys().next().value);
    w = standIn(0, path.slice());
  }
  e.deeper.set(key, w);
  return w;
}

// postMessage(message, targetOrigin, transfer) or postMessage(message, { targetOrigin, transfer })
// to the document at the end of a route. The data is cloned now; whether the receiver is of the
// target origin is decided where it is.
function frameSend(up, path, message, targetOrigin, transfer, argc) {
  if (argc < 1) throw new TypeError("Failed to execute 'postMessage' on 'Window': 1 argument required, but only 0 present.");
  var origin, list;
  // (undefined and null pick the options form, as overload resolution does)
  if (targetOrigin !== undefined && targetOrigin !== null && typeof targetOrigin !== 'object') {
    origin = String(targetOrigin);
    list = transferList(transfer);
  } else {
    var opts = targetOrigin === undefined || targetOrigin === null ? {} : targetOrigin;
    origin = opts.targetOrigin === undefined ? '/' : String(opts.targetOrigin);
    list = transferList(opts.transfer);
  }
  if (n.frameTarget(origin) === null) {
    throw new DOMException("Failed to execute 'postMessage' on 'Window': Invalid target origin '" + origin + "' in a call to 'postMessage'.", 'SyntaxError');
  }
  // nobody there, a target nobody can have, or no room: nothing is cloned or transferred
  if (!n.frameRoom(up, path, origin)) return;
  cloneRun(message, list, function (v, buffers, tok, bytes) { return n.framePost(up, path, v, buffers, tok, bytes, origin); });
}

// A message from another document, rebuilt (`ok` false: it could not be, `messageerror`): its
// data, the sender's origin, where the sender is (see above) and the ids of the ports it brought.
function frameMessage(ok, data, origin, up, path, ports) {
  // (every port that landed gets its object, so it can be collected and released)
  ports = ports ? ports.map(portObject) : [];
  var source = up > 0 ? upWindow(up) : downWindow(path);
  if (!ok) {
    dispatch(g, new MessageEvent('messageerror', { data: null, origin: origin, source: source, ports: [] }));
    return;
  }
  var ev = new MessageEvent('message', { data: data, origin: origin, source: source, ports: ports });
  if (data === undefined) Object.defineProperty(ev, 'data', { value: undefined, enumerable: true, configurable: true });
  dispatch(g, ev);
}

Object.defineProperty(HTMLIFrameElement.prototype, 'contentWindow', {
  get: function () { return this.isConnected ? downWindow([this]) : null; }, enumerable: true, configurable: true,
});
