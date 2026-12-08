// INVIS_NET_TRACE=1 (natives_nettrace.rs): one line on stderr per response body that script
// reads, saying how it read it, and per binary request body it sends. Off by default: then
// each hook costs one test of a constant.
var NET_TRACE = !!n.netTraceOn();
// host and path, never the query or fragment
function traceWhere(url) {
  try { var u = new URL(String(url)); return u.host + u.pathname; } catch (e) { return '?'; }
}
// how: the read path ('fetch.arrayBuffer', 'xhr.arraybuffer', ...); headers: a Headers or null
function netTrace(how, method, url, status, headers, body) {
  if (!NET_TRACE) return;
  var h = function (k) { var v = headers ? headers.get(k) : null; return v === null ? '-' : v; };
  var line = how + ' ' + (method || '?') + ' ' + traceWhere(url) + ' ' + status +
    ' type=' + h('content-type') + ' enc=' + h('content-encoding') + ' wire=' + h('content-length');
  n.netTrace(line, typeof body === 'string' ? null : body);
}
