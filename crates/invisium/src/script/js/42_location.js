
// <a> and <area> expose the parts of their address (scripts use a link element as a URL parser)
(function () {
  function part(name) {
    getter(HTMLAnchorElement.prototype, name, function () {
      var href = this.href;
      if (!href) return name === 'protocol' ? ':' : '';
      var u = splitUrl(href);
      return name === 'host' ? hostOf(u) : name === 'origin' ? originOf(u) : u[name];
    }, function (v) {
      if (name === 'origin') return;
      try {
        var u = new URL(this.href);
        u[name] = v;
        n.setAttr(this, 'href', u.href);
      } catch (e) {}
    });
  }
  var names = ['protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin', 'username', 'password'];
  for (var i = 0; i < names.length; i++) part(names[i]);
})();

// ───────────────────────────── location and history ─────────────────────────────

var location = {};
(function () {
  function part(name) {
    getter(location, name, function () { var u = splitUrl(n.url()); return name === 'host' ? hostOf(u) : name === 'origin' ? originOf(u) : u[name]; },
      function (v) {
        if (name === 'origin') return;
        var u = new URL(n.url());
        u[name] = v;
        if (name === 'hash') setHash(u.href); else n.navigate(u.href, false);
      });
  }
  var names = ['protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin'];
  for (var i = 0; i < names.length; i++) part(names[i]);
  getter(location, 'href', function () { return n.url(); }, function (v) { n.navigate(String(v), false); });
  getter(location, 'ancestorOrigins', function () { return []; });
  methods(location, {
    assign: function (u) { n.navigate(String(u), false); },
    replace: function (u) { n.navigate(String(u), true); },
    reload: function () { n.reload(); },
    toString: function () { return n.url(); }
  });
})();
// a fragment navigation: a new history entry, the target scrolled to, then `hashchange`
// (page_history.rs); anything else loads
function setHash(href) {
  var old = n.url();
  if (!n.fragmentNav(href)) { n.navigate(href, false); return; }
  var now = n.url();
  if (old.split('#')[1] !== now.split('#')[1]) g.setTimeout(function () { trusted(g, 'hashchange', { oldURL: old, newURL: now }); }, 0);
}

// the state of each entry of this document's history, by entry number: the newest 100 kept,
// at most 640 KiB each and 4 MiB together (measured as JSON text)
var historyStates = Object.create(null), historySizes = Object.create(null), historyKept = [], historyBytes = 0;
function historyStateSize(state) {
  var t;
  try { t = JSON.stringify(state); } catch (e) { t = ''; }
  return typeof t === 'string' ? t.length * 2 : 0;
}
function keepHistoryState(sid, state, size) {
  if (sid in historyStates) { historyBytes -= historySizes[sid]; } else { historyKept.push(sid); }
  historyStates[sid] = state === undefined ? null : state;
  historySizes[sid] = size;
  historyBytes += size;
  while (historyKept.length > 1 && (historyKept.length > 100 || historyBytes > 4194304)) {
    var old = historyKept.shift();
    historyBytes -= historySizes[old];
    delete historyStates[old]; delete historySizes[old];
  }
}
function historyChange(state, url, replace) {
  var size = historyStateSize(state);
  if (size > 655360) throw new DOMException('The history state is too large', 'DataCloneError');
  var sid = n.histPush(url === undefined || url === null ? null : String(url), replace);
  if (sid < 0) throw new DOMException('The URL is not same-origin with the document', 'SecurityError');
  keepHistoryState(sid, state, size);
}
var history = {
  get length() { return n.histLen(); },
  get state() { var s = historyStates[n.histCur()]; return s === undefined ? null : s; },
  scrollRestoration: 'auto',
  pushState: function (state, title, url) { historyChange(state, url, false); },
  replaceState: function (state, title, url) { historyChange(state, url, true); },
  back: function () { n.histGo(-1); }, forward: function () { n.histGo(1); }, go: function (d) { n.histGo(d === undefined ? 0 : +d); }
};
