// ───────────────────────────── dedicated workers (the page's side) ─────────────────────────────
// The worker itself runs elsewhere (its own engine, on the embedder's thread). Natives:
// n.workerNew, n.workerPost, n.workerStop; events come in through workerEvent (see the
// entry points at the end of the bootstrap).

var WORKERS = Object.create(null);

// Forgets the workers that ended by themselves (they get no more events).
function workersPrune() {
  var gone = n.workerEnded(), i, w;
  for (i = 0; i < gone.length; i++) {
    w = WORKERS[gone[i]];
    if (w) { w._id = 0; delete WORKERS[gone[i]]; }
  }
}

class Worker extends EventTarget {
  constructor(url, options) {
    super();
    workersPrune();
    if (arguments.length < 1) throw new TypeError("Failed to construct 'Worker': 1 argument required, but only 0 present.");
    var opts = options === undefined || options === null ? {} : options;
    var type = opts.type === undefined ? 'classic' : String(opts.type);
    if (type !== 'classic' && type !== 'module') throw new TypeError("Failed to construct 'Worker': The provided value '" + type + "' is not a valid enum value of type WorkerType.");
    var r = n.workerNew(String(url), type === 'module', opts.name === undefined ? '' : String(opts.name));
    if (typeof r[0] === 'string') throw new DOMException(r[1], r[0]);
    this.onmessage = null; this.onmessageerror = null; this.onerror = null;
    hide(this, '_id', r[0]);
    if (r[0]) WORKERS[r[0]] = this;
    else {
      // a blob: or data: address that names nothing fails as a load would, later
      var self = this;
      g.setTimeout(function () { var ev = new Event('error', { cancelable: true }); ev.isTrusted = true; dispatch(self, ev); }, 0);
    }
  }
  postMessage(value, transfer) {
    var id = this._id;
    clonePost(value, transfer, function (v, list, tok, bytes) { return n.workerPost(id, v, list, tok, bytes); });
  }
  terminate() {
    workersPrune();
    var id = this._id;
    if (!id) return;
    this._id = 0;
    delete WORKERS[id];
    n.workerStop(id);
  }
}
Object.defineProperty(Worker.prototype, Symbol.toStringTag, { value: 'Worker', configurable: true });

// From the engine: (id, 0, data) a message, (id, 1) one that could not be rebuilt,
// (id, 2, message, filename, lineno, colno) an uncaught error, (id, 3, reason) the script
// could not be loaded (the worker is over).
function workerEvent(id, kind, a, b, c, d) {
  // (looked up first: a worker that failed to load is also among the ended ones)
  var w = WORKERS[id];
  workersPrune();
  if (!w) return;
  var ev;
  if (kind === 0) ev = new MessageEvent('message', { data: cloneFinish(a), ports: b ? b.map(portObject) : [] });
  else if (kind === 1) { if (b) b.map(portObject); ev = new MessageEvent('messageerror', {}); }
  else if (kind === 2) ev = new ErrorEvent('error', { message: a, filename: b, lineno: c, colno: d, cancelable: true });
  else {
    delete WORKERS[id];
    w._id = 0;
    ev = new Event('error', { cancelable: true });
  }
  ev.isTrusted = true;
  dispatch(w, ev);
}
hide(g, 'Worker', Worker);
