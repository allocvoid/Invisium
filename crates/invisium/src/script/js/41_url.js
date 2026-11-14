// ───────────────────────────── URL ─────────────────────────────

// Split an absolute, normalised URL (as the engine's resolver returns it) into its parts.
function splitUrl(href) {
  var u = { href: href, protocol: '', username: '', password: '', hostname: '', port: '', pathname: '', search: '', hash: '' };
  var rest = href, at = rest.indexOf('#');
  if (at >= 0) { u.hash = rest.slice(at); rest = rest.slice(0, at); }
  at = rest.indexOf('?');
  if (at >= 0) { u.search = rest.slice(at); rest = rest.slice(0, at); }
  at = rest.indexOf(':');
  if (at < 0) { u.pathname = rest; return u; }
  u.protocol = rest.slice(0, at + 1);
  rest = rest.slice(at + 1);
  if (rest.slice(0, 2) === '//') {
    rest = rest.slice(2);
    var slash = rest.indexOf('/');
    var auth = slash >= 0 ? rest.slice(0, slash) : rest;
    u.pathname = slash >= 0 ? rest.slice(slash) : '/';
    at = auth.lastIndexOf('@');
    if (at >= 0) {
      var cred = auth.slice(0, at), colon = cred.indexOf(':');
      u.username = colon >= 0 ? cred.slice(0, colon) : cred;
      u.password = colon >= 0 ? cred.slice(colon + 1) : '';
      auth = auth.slice(at + 1);
    }
    var pc = auth.lastIndexOf(':');
    if (pc >= 0 && auth.indexOf(']', pc) < 0) { u.port = auth.slice(pc + 1); auth = auth.slice(0, pc); }
    u.hostname = auth;
  } else {
    u.pathname = rest;
  }
  if (u.search === '?') u.search = '';
  if (u.hash === '#') u.hash = '';
  return u;
}
function hostOf(u) { return u.hostname + (u.port ? ':' + u.port : ''); }
function originOf(u) {
  return (u.protocol === 'http:' || u.protocol === 'https:' || u.protocol === 'ws:' || u.protocol === 'wss:' || u.protocol === 'ftp:') ? u.protocol + '//' + hostOf(u) : 'null';
}
function joinUrl(u) {
  var s = u.protocol;
  if (u.hostname || u.protocol === 'file:') {
    s += '//';
    if (u.username) s += u.username + (u.password ? ':' + u.password : '') + '@';
    s += hostOf(u);
  }
  return s + u.pathname + u.search + u.hash;
}
function formDecode(s) {
  try { return decodeURIComponent(s.split('+').join(' ')); } catch (e) { return s; }
}
function formEncode(s) {
  return encodeURIComponent(s).split('%20').join('+');
}

class URLSearchParams {
  constructor(init) {
    hide(this, '_list', []);
    hide(this, '_url', null);
    if (init === undefined || init === null) return;
    if (typeof init === 'string') this._parse(init);
    else if (init instanceof URLSearchParams) this._list = init._list.slice();
    else if (typeof init[Symbol.iterator] === 'function') { for (var pair of init) this._list.push([String(pair[0]), String(pair[1])]); }
    else { for (var k in init) if (hasOwn(init, k)) this._list.push([k, String(init[k])]); }
  }
  _parse(s) {
    if (s[0] === '?') s = s.slice(1);
    var parts = s.split('&');
    for (var i = 0; i < parts.length; i++) {
      if (!parts[i]) continue;
      var eq = parts[i].indexOf('=');
      this._list.push(eq < 0 ? [formDecode(parts[i]), ''] : [formDecode(parts[i].slice(0, eq)), formDecode(parts[i].slice(eq + 1))]);
    }
  }
  _changed() { if (this._url) { var s = this.toString(); this._url._u.search = s ? '?' + s : ''; } }
  append(k, v) { this._list.push([String(k), String(v)]); this._changed(); }
  delete(k) { k = String(k); this._list = this._list.filter(function (p) { return p[0] !== k; }); this._changed(); }
  get(k) { k = String(k); for (var i = 0; i < this._list.length; i++) if (this._list[i][0] === k) return this._list[i][1]; return null; }
  getAll(k) { k = String(k); var out = []; for (var i = 0; i < this._list.length; i++) if (this._list[i][0] === k) out.push(this._list[i][1]); return out; }
  has(k) { return this.get(k) !== null; }
  set(k, v) {
    k = String(k); v = String(v);
    var done = false, out = [];
    for (var i = 0; i < this._list.length; i++) {
      if (this._list[i][0] !== k) out.push(this._list[i]);
      else if (!done) { out.push([k, v]); done = true; }
    }
    if (!done) out.push([k, v]);
    this._list = out;
    this._changed();
  }
  sort() { this._list.sort(function (a, b) { return a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0; }); this._changed(); }
  forEach(cb, self) { for (var i = 0; i < this._list.length; i++) cb.call(self, this._list[i][1], this._list[i][0], this); }
  keys() { return this._list.map(function (p) { return p[0]; })[Symbol.iterator](); }
  values() { return this._list.map(function (p) { return p[1]; })[Symbol.iterator](); }
  entries() { return this._list.map(function (p) { return [p[0], p[1]]; })[Symbol.iterator](); }
  [Symbol.iterator]() { return this.entries(); }
  get size() { return this._list.length; }
  toString() {
    var s = '';
    for (var i = 0; i < this._list.length; i++) s += (i ? '&' : '') + formEncode(this._list[i][0]) + '=' + formEncode(this._list[i][1]);
    return s;
  }
}

// Without a base only an absolute address parses ("" and "/x" are errors, not "about:blank");
// a base must itself be absolute.
var ABS_URL = /^[\x00-\x20]*[A-Za-z][A-Za-z0-9+.\-]*:/;
function parseUrl(url, base) {
  url = String(url);
  if (base === undefined) return ABS_URL.test(url) ? n.resolve(url, 'about:blank') : null;
  base = String(base);
  if (!ABS_URL.test(base)) return null;
  var b = n.resolve(base, 'about:blank');
  return b === null ? null : n.resolve(url, b);
}

class URL {
  constructor(url, base) {
    var abs = parseUrl(url, base);
    if (abs === null) throw new TypeError("Failed to construct 'URL': Invalid URL");
    hide(this, '_u', splitUrl(abs));
    hide(this, '_sp', null);
  }
  static canParse(url, base) { return parseUrl(url, base) !== null; }
  static parse(url, base) { try { return new URL(url, base); } catch (e) { return null; } }
  get href() { return joinUrl(this._u); }
  set href(v) { var abs = parseUrl(v, undefined); if (abs === null) throw new TypeError('Invalid URL'); this._u = splitUrl(abs); this._sp = null; }
  get origin() { return originOf(this._u); }
  get protocol() { return this._u.protocol; }
  set protocol(v) { v = String(v); this._u.protocol = v[v.length - 1] === ':' ? v : v + ':'; }
  get username() { return this._u.username; }
  set username(v) { this._u.username = String(v); }
  get password() { return this._u.password; }
  set password(v) { this._u.password = String(v); }
  get host() { return hostOf(this._u); }
  set host(v) { v = String(v); var c = v.lastIndexOf(':'); if (c >= 0) { this._u.hostname = v.slice(0, c); this._u.port = v.slice(c + 1); } else this._u.hostname = v; }
  get hostname() { return this._u.hostname; }
  set hostname(v) { this._u.hostname = String(v); }
  get port() { return this._u.port; }
  set port(v) { this._u.port = String(v); }
  get pathname() { return this._u.pathname; }
  set pathname(v) { v = String(v); this._u.pathname = v[0] === '/' ? v : '/' + v; }
  get search() { return this._u.search; }
  set search(v) { v = String(v); this._u.search = v && v[0] !== '?' ? '?' + v : (v === '?' ? '' : v); this._sp = null; }
  get hash() { return this._u.hash; }
  set hash(v) { v = String(v); this._u.hash = v && v[0] !== '#' ? '#' + v : (v === '#' ? '' : v); }
  get searchParams() {
    if (!this._sp) { var sp = new URLSearchParams(this._u.search); sp._url = this; this._sp = sp; }
    return this._sp;
  }
  toString() { return this.href; }
  toJSON() { return this.href; }
}
// The engine keeps one copy of a script-made blob's bytes while any address (or a load of
// one) names them; every further address for the same blob shares that copy (`_hid`), and
// revoking the last one frees it. A picked file's range needs no copy. Anything that is not
// a Blob or File (a MediaSource among them) is refused.
hide(URL, 'createObjectURL', function (obj) {
  if (!(obj instanceof Blob)) throw new TypeError("Failed to execute 'createObjectURL' on 'URL': parameter 1 is not a Blob");
  var url = null;
  if (obj._buf !== null) {
    if (obj._hid) url = n.blobUrlHeld(obj._hid, obj.type);
    if (url === null) {
      var made = n.blobUrlBytes(obj._buf, obj.type, obj._buf.byteLength);
      if (made !== null) { hide(obj, '_hid', made[0]); url = made[1]; }
    }
  } else {
    url = n.blobUrl(obj._fid, obj._start, obj._end, obj.type);
  }
  if (url === null) throw new DOMException('This document holds too many object URLs or too much data for them', 'QuotaExceededError');
  return url;
});
hide(URL, 'revokeObjectURL', function (url) { n.revokeBlobUrl(String(url)); });
