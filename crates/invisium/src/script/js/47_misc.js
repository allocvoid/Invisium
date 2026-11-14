
// ───────────────────────────── text encoding, randomness, message channels ─────────────────────────────

var HAS_BYTES = typeof Uint8Array === 'function';

// What TextEncoder and TextDecoder use for their own logic, taken before any page script
// runs (a page that patches the prototypes can neither observe nor disturb them).
var TEXT_OWN = {
  apply: Reflect.apply, Str: String, slice: String.prototype.slice, code: String.prototype.charCodeAt,
  wmGet: WeakMap.prototype.get, wmSet: WeakMap.prototype.set, U8: HAS_BYTES ? Uint8Array : undefined,
  AB: typeof ArrayBuffer === 'function' ? ArrayBuffer : undefined, isView: typeof ArrayBuffer === 'function' ? ArrayBuffer.isView : undefined,
  TypeError: TypeError, RangeError: RangeError
};
// decoder -> its state (pending bytes, whether text came out yet); not reachable by the page
var TEXT_DECODERS = new WeakMap();

class TextEncoder {
  get encoding() { return 'utf-8'; }
  encode(input) { return new Uint8Array(n.encode(input === undefined ? '' : String(input))); }
  // as many whole characters as fit; read counts UTF-16 code units
  encodeInto(source, destination) {
    var o = TEXT_OWN;
    if (!(destination instanceof o.U8)) throw new o.TypeError("TextEncoder.encodeInto: Argument 2 is not a Uint8Array");
    var s = o.Str(source), room = destination.length;
    // every code unit is at least one byte: only the first `room` units (and the trail of
    // a pair split there) can be written, so only those go to the native
    if (s.length > room) {
      var k = room;
      var lead = k > 0 ? o.apply(o.code, s, [k - 1]) : 0;
      if (lead >= 0xD800 && lead <= 0xDBFF) k++;
      s = o.apply(o.slice, s, [0, k]);
    }
    var r = n.textEncodeInto(s, destination);
    return { read: r[0], written: r[1] };
  }
}
// Encoding standard labels of the encodings TextDecoder knows -> their names
var TEXT_ENCODINGS = (function () {
  var m = Object.create(null);
  function add(name, labels) { for (var i = 0; i < labels.length; i++) m[labels[i]] = name; }
  add('utf-8', ['utf-8', 'utf8', 'unicode-1-1-utf-8', 'unicode11utf8', 'unicode20utf8', 'x-unicode20utf8']);
  add('utf-16le', ['utf-16le', 'utf-16', 'ucs-2', 'unicode', 'csunicode', 'iso-10646-ucs-2', 'unicodefeff']);
  add('utf-16be', ['utf-16be', 'unicodefffe']);
  add('windows-1252', ['windows-1252', 'latin1', 'iso-8859-1', 'iso8859-1', 'iso_8859-1', 'l1', 'ascii', 'us-ascii', 'cp1252', 'x-cp1252', 'ansi_x3.4-1968', 'cp819', 'ibm819',
    'iso88591', 'csisolatin1', 'iso-ir-100', 'iso_8859-1:1987']);
  return m;
})();
function textDecoderState(d) {
  var s = (d !== null && (typeof d === 'object' || typeof d === 'function')) ? TEXT_OWN.apply(TEXT_OWN.wmGet, TEXT_DECODERS, [d]) : undefined;
  if (s === undefined) throw new TEXT_OWN.TypeError('Receiver is not a TextDecoder');
  return s;
}
function bytesOf(v) {
  if (v === undefined || v === null) return new Uint8Array(0);
  if (v instanceof ArrayBuffer) return new Uint8Array(v);
  if (v.buffer instanceof ArrayBuffer) return new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
  throw new TypeError('expected an ArrayBuffer or a view on one');
}
class TextDecoder {
  constructor(label, options) {
    var l = label === undefined ? 'utf-8' : String(label).replace(/^[\t\n\f\r ]+|[\t\n\f\r ]+$/g, '').toLowerCase();
    var enc = TEXT_ENCODINGS[l];
    if (enc === undefined) throw new RangeError("The encoding '" + label + "' is not supported");
    var o = options === undefined || options === null ? {} : options;
    var fatal = !!o.fatal, ignoreBOM = !!o.ignoreBOM;
    // pending: the incomplete sequence a streaming call kept; start: no text came out yet
    TEXT_OWN.apply(TEXT_OWN.wmSet, TEXT_DECODERS, [this, { enc: enc, fatal: fatal, ignoreBOM: ignoreBOM, pending: undefined, start: true }]);
  }
  get encoding() { return textDecoderState(this).enc; }
  get fatal() { return textDecoderState(this).fatal; }
  get ignoreBOM() { return textDecoderState(this).ignoreBOM; }
  // the work is native: malformed input becomes U+FFFD (or a TypeError when fatal)
  decode(input, options) {
    var s = textDecoderState(this), o = TEXT_OWN;
    if (input === null) input = undefined;
    if (input !== undefined && !(input instanceof o.AB) && !o.isView(input)) throw new o.TypeError("TextDecoder.decode: Argument 1 is not an ArrayBuffer or ArrayBufferView");
    var stream = options !== undefined && options !== null && !!options.stream;
    var r;
    try {
      // a byte order mark is dropped only at the start of the text (it may come after a
      // chunk that made none: a split mark)
      r = n.textDecode(input, s.enc, s.fatal, stream, s.pending, s.start && !s.ignoreBOM);
    } catch (e) {
      s.pending = undefined; s.start = true;
      throw e;
    }
    s.pending = r[1] === null ? undefined : r[1];
    if (r[2]) s.start = false;
    if (!stream) { s.pending = undefined; s.start = true; }
    return r[0];
  }
}

var crypto = {
  getRandomValues: function (target) {
    if (!HAS_BYTES || !target || !(target.buffer instanceof ArrayBuffer)) throw new TypeError('getRandomValues needs an integer typed array');
    if (target.byteLength > 65536) throw new DOMException('At most 65536 bytes may be requested', 'QuotaExceededError');
    new Uint8Array(target.buffer, target.byteOffset, target.byteLength).set(new Uint8Array(n.random(target.byteLength)));
    return target;
  },
  randomUUID: function () {
    var b = crypto.getRandomValues(new Uint8Array(16)), h = '0123456789abcdef', s = '';
    b[6] = (b[6] & 15) | 64; b[8] = (b[8] & 63) | 128;
    for (var i = 0; i < 16; i++) { if (i === 4 || i === 6 || i === 8 || i === 10) s += '-'; s += h[b[i] >> 4] + h[b[i] & 15]; }
    return s;
  }
};

class MessagePort extends EventTarget {
  constructor() { super(); this.onmessage = null; this.onmessageerror = null; hide(this, '_other', null); hide(this, '_closed', false); }
  postMessage(data) {
    var other = this._other;
    if (!other || this._closed) return;
    g.setTimeout(function () { if (!other._closed) dispatch(other, new MessageEvent('message', { data: data })); }, 0);
  }
  start() {}
  close() { this._closed = true; }
}
class MessageChannel {
  constructor() {
    this.port1 = new MessagePort(); this.port2 = new MessagePort();
    this.port1._other = this.port2; this.port2._other = this.port1;
  }
}

// legacy event initialisers still used by older libraries
methods(UIEvent.prototype, {
  initUIEvent: function (type, bubbles, cancelable, view, detail) { this.initEvent(type, bubbles, cancelable); this.detail = detail || 0; }
});
methods(MouseEvent.prototype, {
  initMouseEvent: function (type, bubbles, cancelable, view, detail, sx, sy, cx, cy, ctrl, alt, shift, meta, button, related) {
    this.initEvent(type, bubbles, cancelable);
    this.detail = detail || 0; this.screenX = sx || 0; this.screenY = sy || 0; this.clientX = cx || 0; this.clientY = cy || 0;
    this.ctrlKey = !!ctrl; this.altKey = !!alt; this.shiftKey = !!shift; this.metaKey = !!meta;
    this.button = button || 0; this.relatedTarget = related || null;
  }
});
methods(KeyboardEvent.prototype, {
  initKeyboardEvent: function (type, bubbles, cancelable, view, key) { this.initEvent(type, bubbles, cancelable); this.key = key === undefined ? '' : String(key); }
});

// Stopgaps for built-ins the JavaScript engine does not have yet. Each is replaced by the
// engine's own implementation as soon as that exists (they only install when missing).
(function () {
  if (typeof String.fromCodePoint !== 'function') hide(String, 'fromCodePoint', function () {
    var s = '';
    for (var i = 0; i < arguments.length; i++) {
      var c = +arguments[i];
      if (!(c >= 0 && c <= 0x10FFFF) || Math.floor(c) !== c) throw new RangeError('Invalid code point ' + arguments[i]);
      if (c > 0xFFFF) { c -= 0x10000; s += String.fromCharCode(0xD800 + (c >> 10), 0xDC00 + (c & 0x3FF)); }
      else s += String.fromCharCode(c);
    }
    return s;
  });
  // no Unicode normalisation tables yet: text is returned as it is
  if (typeof String.prototype.normalize !== 'function') hide(String.prototype, 'normalize', function () { return String(this); });
  if (typeof Error.captureStackTrace !== 'function') hide(Error, 'captureStackTrace', function () {});
  if (typeof g.escape !== 'function') hide(g, 'escape', function (s) {
    s = String(s);
    var keep = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789@*_+-./', h = '0123456789ABCDEF', out = '';
    for (var i = 0; i < s.length; i++) {
      var c = s.charCodeAt(i);
      if (keep.indexOf(s[i]) >= 0) out += s[i];
      else if (c < 256) out += '%' + h[c >> 4] + h[c & 15];
      else out += '%u' + h[c >> 12] + h[(c >> 8) & 15] + h[(c >> 4) & 15] + h[c & 15];
    }
    return out;
  });
  if (typeof g.unescape !== 'function') hide(g, 'unescape', function (s) {
    s = String(s);
    var out = '', i = 0;
    while (i < s.length) {
      if (s[i] === '%') {
        var u = s[i + 1] === 'u', hex = u ? s.slice(i + 2, i + 6) : s.slice(i + 1, i + 3), v = parseInt(hex, 16);
        if (hex.length === (u ? 4 : 2) && isFinite(v) && v >= 0) { out += String.fromCharCode(v); i += u ? 6 : 3; continue; }
      }
      out += s[i++];
    }
    return out;
  });
})();

// Interfaces that scripts refer to by name (for `instanceof` or to patch their prototypes).
// The objects this engine hands out for them are plain ones, so these carry no behaviour.
class Window extends EventTarget {}
class Attr {}
class NamedNodeMap {}
class Navigator {}
class Location {}
class History {}
class Screen {}
class DOMImplementation {}
class Selection {}
class MediaQueryList extends EventTarget {}
class CSSRule {}
class CSSStyleRule extends CSSRule {}
class StyleSheet {}

// IndexedDB. This browser keeps nothing on disk and has no in-memory database yet, so the
// interfaces exist (libraries wrap their prototypes when they load) and opening a database
// fails the way it does in a browser whose storage is unavailable: with an `error` event.
class IDBRequest extends EventTarget {
  constructor() {
    super();
    this.result = undefined; this.error = null; this.source = null; this.transaction = null;
    this.readyState = 'pending'; this.onsuccess = null; this.onerror = null;
  }
}
class IDBOpenDBRequest extends IDBRequest {
  constructor() { super(); this.onblocked = null; this.onupgradeneeded = null; }
}
class IDBDatabase extends EventTarget {}
class IDBObjectStore {}
class IDBIndex {}
class IDBCursor {}
class IDBCursorWithValue extends IDBCursor {}
class IDBTransaction extends EventTarget {}
class IDBVersionChangeEvent extends Event {}
class IDBKeyRange {
  constructor(lower, upper, lowerOpen, upperOpen) {
    this.lower = lower; this.upper = upper; this.lowerOpen = !!lowerOpen; this.upperOpen = !!upperOpen;
  }
  includes(key) {
    if (this.lower !== undefined && (key < this.lower || (this.lowerOpen && key === this.lower))) return false;
    if (this.upper !== undefined && (key > this.upper || (this.upperOpen && key === this.upper))) return false;
    return true;
  }
  static only(v) { return new IDBKeyRange(v, v, false, false); }
  static lowerBound(v, open) { return new IDBKeyRange(v, undefined, open, true); }
  static upperBound(v, open) { return new IDBKeyRange(undefined, v, true, open); }
  static bound(a, b, aOpen, bOpen) { return new IDBKeyRange(a, b, aOpen, bOpen); }
}
class IDBFactory {
  open() { return idbUnavailable(new IDBOpenDBRequest()); }
  deleteDatabase() { return idbUnavailable(new IDBOpenDBRequest()); }
  databases() { return Promise.resolve([]); }
  cmp(a, b) { return a < b ? -1 : a > b ? 1 : 0; }
}
function idbUnavailable(req) {
  g.setTimeout(function () {
    req.readyState = 'done';
    req.error = new DOMException('IndexedDB is not available in this browser', 'InvalidStateError');
    dispatch(req, new Event('error', { bubbles: true, cancelable: true }));
  }, 0);
  return req;
}
