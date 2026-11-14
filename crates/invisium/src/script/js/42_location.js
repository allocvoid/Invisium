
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
function setHash(href) {
  var old = n.url();
  if (n.setUrl(href) && old !== href) g.setTimeout(function () { trusted(g, 'hashchange', { oldURL: old, newURL: href }); }, 0);
}

var historyState = null;
var history = {
  get length() { return 1; },
  get state() { return historyState; },
  scrollRestoration: 'auto',
  pushState: function (state, title, url) {
    if (url !== undefined && url !== null && !n.setUrl(String(url))) throw new DOMException('The URL is not same-origin with the document', 'SecurityError');
    historyState = state === undefined ? null : state;
  },
  replaceState: function (state, title, url) {
    if (url !== undefined && url !== null && !n.setUrl(String(url))) throw new DOMException('The URL is not same-origin with the document', 'SecurityError');
    historyState = state === undefined ? null : state;
  },
  back: function () {}, forward: function () {}, go: function () {}
};
