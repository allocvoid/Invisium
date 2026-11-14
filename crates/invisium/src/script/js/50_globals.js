
// ───────────────────────────── window ─────────────────────────────

// timers: callbacks live here, deadlines live in the engine
var timers = Object.create(null), nextTimer = 1;
function addTimer(cb, delay, repeat, args) {
  if (typeof cb === 'string') { try { cb = new Function(cb); } catch (e) { reportError(e); return 0; } }
  if (typeof cb !== 'function') return 0;
  var id = nextTimer++;
  timers[id] = { cb: cb, args: args, repeat: repeat };
  n.timer(id, +delay || 0, repeat);
  return id;
}
function clearTimer(id) {
  if (typeof id === 'number' && timers[id]) { delete timers[id]; n.clearTimer(id); }
}
function fireTimer(id) {
  var t = timers[id];
  if (!t) return;
  if (!t.repeat) delete timers[id];
  try { t.cb.apply(g, t.args); } catch (e) { reportError(e); }
}
function rest(args, from) { return Array.prototype.slice.call(args, from); }

function inspect(v, depth) {
  if (typeof v === 'string') return depth ? JSON.stringify(v) : v;
  if (v === null || v === undefined || typeof v === 'number' || typeof v === 'boolean') return String(v);
  if (typeof v === 'function') return 'function ' + (v.name || '') + '()';
  if (typeof v === 'symbol') return v.toString();
  try {
    if (v instanceof Error) return describe(v);
    if (v instanceof Node) return n.kind(v) === 1 ? '<' + n.tag(v) + '>' : v.nodeName;
    if (depth > 2) return Array.isArray(v) ? '[…]' : '{…}';
    var parts = [], i;
    if (Array.isArray(v)) {
      for (i = 0; i < v.length && i < 50; i++) parts.push(inspect(v[i], depth + 1));
      return '[' + parts.join(', ') + (v.length > 50 ? ', …' : '') + ']';
    }
    var keys = Object.keys(v);
    for (i = 0; i < keys.length && i < 30; i++) parts.push(keys[i] + ': ' + inspect(v[keys[i]], depth + 1));
    return '{' + parts.join(', ') + (keys.length > 30 ? ', …' : '') + '}';
  } catch (e) {
    return '[object]';
  }
}
function logger(level) {
  return function () {
    var parts = [];
    for (var i = 0; i < arguments.length; i++) parts.push(inspect(arguments[i], 0));
    n.log(level, parts.join(' '));
  };
}
var console = {
  log: logger(0), debug: logger(0), info: logger(1), warn: logger(2), error: logger(3), trace: logger(0),
  dir: logger(0), table: logger(0), group: logger(0), groupCollapsed: logger(0), groupEnd: function () {},
  time: function () {}, timeEnd: function () {}, timeLog: function () {}, count: function () {}, countReset: function () {},
  clear: function () {},
  assert: function (ok) { if (!ok) logger(3).apply(null, ['Assertion failed:'].concat(rest(arguments, 1))); }
};

// The same answers for every user: nothing here is read from the machine.
var navigator = {
  userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0',
  appCodeName: 'Mozilla', appName: 'Netscape', appVersion: '5.0 (Windows)', product: 'Gecko', productSub: '20100101',
  vendor: '', vendorSub: '', platform: 'Win32', oscpu: 'Windows NT 10.0; Win64; x64',
  language: 'en-US', languages: ['en-US', 'en'], onLine: true, cookieEnabled: true, doNotTrack: '1',
  globalPrivacyControl: true, hardwareConcurrency: 4, maxTouchPoints: 0, webdriver: false, pdfViewerEnabled: false,
  plugins: [], mimeTypes: [],
  javaEnabled: function () { return false; },
  sendBeacon: function () { return false; },
  vibrate: function () { return false; }
};

class AbortSignal extends EventTarget {
  constructor() { super(); this.aborted = false; this.reason = undefined; this.onabort = null; }
  throwIfAborted() { if (this.aborted) throw this.reason; }
}
class AbortController {
  constructor() { this.signal = new AbortSignal(); }
  abort(reason) {
    var s = this.signal;
    if (s.aborted) return;
    s.aborted = true;
    s.reason = reason === undefined ? new DOMException('The operation was aborted', 'AbortError') : reason;
    dispatch(s, new Event('abort'));
  }
}

// base64 is done natively: pages embed megabytes of it (models, fonts)
function btoa(s) {
  var out = n.btoa(String(s));
  if (out === null) throw new DOMException('The string contains characters outside of the Latin1 range', 'InvalidCharacterError');
  return out;
}
function atob(s) {
  var out = n.atob(String(s));
  if (out === null) throw new DOMException('The string is not correctly encoded', 'InvalidCharacterError');
  return out;
}
