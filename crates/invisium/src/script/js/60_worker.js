
// ───────────────────────────── a dedicated worker's global ─────────────────────────────
// A worker has no document. Its global is a DedicatedWorkerGlobalScope: an event target that
// talks to its owner with postMessage. Natives: n.postOut, n.workerClose, n.workerError,
// n.importScript, n.workerInfo (see natives_worker.rs).

// nothing in a worker is a node or a document (the shared code asks)
var document = null;
var Node = function Node() {};

class WorkerLocation {
  toString() { return this.href; }
}
class WorkerNavigator {}
class WorkerGlobalScope extends EventTarget {}
class DedicatedWorkerGlobalScope extends WorkerGlobalScope {}

// Pixels as a page's ImageData has them (the same constructor forms and checks; there is no
// canvas here to draw them on).
class ImageData {
  constructor(a, b, c, settings) {
    var data, width, height;
    if (arguments.length < 2) throw new TypeError("Failed to construct 'ImageData': 2 arguments required, but only " + arguments.length + ' present.');
    if (typeof a === 'number' || !(a instanceof Uint8ClampedArray)) {
      if (typeof a === 'object' && a !== null) throw new TypeError("Failed to construct 'ImageData': parameter 1 is not of type 'Uint8ClampedArray'");
      width = a >>> 0; height = b >>> 0;
      if (!width || !height) throw new DOMException('The source width or height is zero.', 'IndexSizeError');
      if (width * height * 4 > 0x7fffffff) throw new RangeError('The requested image size exceeds the supported range.');
      data = new Uint8ClampedArray(width * height * 4);
    } else {
      data = a; width = b >>> 0;
      if (!data.length) throw new DOMException('The input data has zero elements.', 'InvalidStateError');
      if (data.length % 4) throw new DOMException('The input data length is not a multiple of 4.', 'InvalidStateError');
      if (!width) throw new DOMException('The source width is zero or not a number.', 'IndexSizeError');
      if ((data.length / 4) % width) throw new DOMException('The input data length is not a multiple of (4 * width).', 'IndexSizeError');
      height = c === undefined ? data.length / 4 / width : c >>> 0;
      if (height * width * 4 !== data.length) throw new DOMException('The input data length is not equal to (4 * width * height).', 'IndexSizeError');
    }
    var space = settings && settings.colorSpace === 'display-p3' ? 'display-p3' : 'srgb';
    Object.defineProperty(this, 'data', { value: data, enumerable: true });
    Object.defineProperty(this, 'width', { value: width, enumerable: true });
    Object.defineProperty(this, 'height', { value: height, enumerable: true });
    Object.defineProperty(this, 'colorSpace', { value: space, enumerable: true });
  }
}

var WORKER_INFO = n.workerInfo();   // [name, origin, module]

// the script's address, read-only
var location = Object.create(WorkerLocation.prototype);
(function () {
  var href = n.url(), u = splitUrl(href);
  var parts = {
    href: href, protocol: u.protocol, host: hostOf(u), hostname: u.hostname, port: u.port,
    pathname: u.pathname, search: u.search, hash: u.hash, origin: WORKER_INFO[1] || originOf(u)
  };
  Object.keys(parts).forEach(function (k) { getter(location, k, function () { return parts[k]; }); });
})();

// the same fixed answers as the page's navigator
var workerNavigator = Object.create(WorkerNavigator.prototype);
['userAgent', 'appCodeName', 'appName', 'appVersion', 'platform', 'product', 'language', 'languages', 'onLine',
  'hardwareConcurrency'].forEach(function (k) {
  var v = navigator[k];
  getter(workerNavigator, k, function () { return v; });
});

// Where an error was thrown, from its stack: [file, line, column].
function errorAt(e) {
  try {
    if (e && typeof e.stack === 'string') {
      var m = /([^\s()]+):(\d+):(\d+)/.exec(e.stack);
      if (m) return [m[1], +m[2], +m[3]];
    }
  } catch (x) {}
  return ['', 0, 0];
}

// An error no script caught: the global's `onerror` and `error` event first; unless one of
// them handled it, the owner hears of it (its Worker's `error` event).
function workerUncaught(message, file, line, col, error) {
  var handled = false;
  try { if (typeof g.onerror === 'function' && g.onerror(message, file, line, col, error) === true) handled = true; } catch (x) {}
  try {
    var ev = new ErrorEvent('error', { message: message, filename: file, lineno: line, colno: col, error: error, cancelable: true });
    ev.isTrusted = true;
    if (!dispatch(g, ev)) handled = true;
  } catch (x) {}
  if (!handled) n.workerError(message, file, line, col);
}
errorHook = function (e) {
  var at = errorAt(e);
  n.log(3, 'Uncaught ' + describe(e) + whereThrown(e));
  workerUncaught(describe(e), at[0] || location.href, at[1], at[2], e);
};

// A dedicated worker's animation frames: about every 16 ms while its page is shown (its tab
// in front, its window visible); while it is not, the callbacks wait, as the page's own do,
// and run when it is shown again (n.workerShown, the hook below).
var RAF = { list: [], next: 1, timer: 0 };
function rafDue() {
  RAF.timer = 0;
  if (!n.workerShown()) return;
  var list = RAF.list, t = n.now();
  RAF.list = [];
  for (var i = 0; i < list.length; i++) {
    try { list[i].cb.call(g, t); } catch (e) { reportError(e); }
  }
}
function rafSchedule() {
  if (!RAF.timer && RAF.list.length && n.workerShown()) RAF.timer = addTimer(rafDue, 16, false, []);
}
function workerRaf(cb) {
  if (typeof cb !== 'function') throw new TypeError("Failed to execute 'requestAnimationFrame': The callback provided as parameter 1 is not a function.");
  var id = RAF.next++;
  RAF.list.push({ id: id, cb: cb });
  rafSchedule();
  return id;
}
function workerCancelRaf(id) {
  RAF.list = RAF.list.filter(function (e) { return e.id !== id; });
}
n.workerHooks(rafSchedule);

function importScripts() {
  if (WORKER_INFO[2]) throw new TypeError("Failed to execute 'importScripts': module scripts don't support importScripts()");
  var urls = [], i;
  for (i = 0; i < arguments.length; i++) {
    var abs = n.resolve(String(arguments[i]));
    if (abs === null) throw new DOMException("The URL '" + arguments[i] + "' is invalid.", 'SyntaxError');
    urls.push(abs);
  }
  for (i = 0; i < urls.length; i++) {
    var r = n.importScript(urls[i]);
    if (!r[0]) throw new DOMException("Failed to execute 'importScripts': the script at '" + urls[i] + "' failed to load: " + r[1], 'NetworkError');
    (0, eval)(r[1]);
  }
}

(function () {
  var ET = EventTarget.prototype;
  var me = function (t) { return t === undefined || t === null ? g : t; };
  methods(WorkerGlobalScope.prototype, {
    addEventListener: function (t, c, o) { return ET.addEventListener.call(me(this), t, c, o); },
    removeEventListener: function (t, c, o) { return ET.removeEventListener.call(me(this), t, c, o); },
    dispatchEvent: function (e) { return dispatch(me(this), e); }
  });
  Object.setPrototypeOf(g, DedicatedWorkerGlobalScope.prototype);

  var performance = {
    timeOrigin: 0,
    now: function () { return n.now(); },
    mark: function () {}, measure: function () {}, clearMarks: function () {}, clearMeasures: function () {},
    getEntries: function () { return []; }, getEntriesByName: function () { return []; }, getEntriesByType: function () { return []; }
  };

  var globals = {
    self: g, name: WORKER_INFO[0], location: location, navigator: workerNavigator, performance: performance,
    console: console, crypto: crypto, isSecureContext: true, origin: location.origin,
    onmessage: null, onmessageerror: null, onerror: null, onunhandledrejection: null, onrejectionhandled: null,
    onlanguagechange: null, onoffline: null, ononline: null,
    postMessage: function (value, transfer) { clonePost(value, transfer, n.postOut); },
    close: function () { n.workerClose(); },
    importScripts: importScripts,
    setTimeout: function (cb, delay) { return addTimer(cb, delay, false, rest(arguments, 2)); },
    setInterval: function (cb, delay) { return addTimer(cb, delay, true, rest(arguments, 2)); },
    clearTimeout: clearTimer, clearInterval: clearTimer,
    fetch: fetch,
    reportError: reportError, crossOriginIsolated: false,
    // as a page's: no database can be opened (an `error` event)
    indexedDB: new IDBFactory(),
    requestAnimationFrame: workerRaf, cancelAnimationFrame: workerCancelRaf,
    btoa: btoa, atob: atob
  };
  if (typeof g.queueMicrotask !== 'function') globals.queueMicrotask = function (cb) { addTimer(cb, 0, false, []); };

  var classes = {
    Event: Event, CustomEvent: CustomEvent, ErrorEvent: ErrorEvent, MessageEvent: MessageEvent, ProgressEvent: ProgressEvent,
    CloseEvent: CloseEvent, EventTarget: EventTarget, DOMException: DOMException, URL: URL, URLSearchParams: URLSearchParams,
    Blob: Blob, File: File, FileReader: FileReader, FileList: FileList, Headers: Headers, Request: Request, Response: Response,
    FormData: FormData, XMLHttpRequest: XMLHttpRequest, WebSocket: WebSocket, AbortController: AbortController,
    AbortSignal: AbortSignal, MessageChannel: MessageChannel, MessagePort: MessagePort,
    ReadableStream: ReadableStream, ReadableStreamDefaultReader: ReadableStreamDefaultReader,
    ReadableStreamDefaultController: ReadableStreamDefaultController, WritableStream: WritableStream,
    WritableStreamDefaultWriter: WritableStreamDefaultWriter, TransformStream: TransformStream,
    CountQueuingStrategy: CountQueuingStrategy, ByteLengthQueuingStrategy: ByteLengthQueuingStrategy,
    WorkerGlobalScope: WorkerGlobalScope, DedicatedWorkerGlobalScope: DedicatedWorkerGlobalScope,
    WorkerLocation: WorkerLocation, WorkerNavigator: WorkerNavigator, ImageData: ImageData,
    IDBFactory: IDBFactory, IDBRequest: IDBRequest, IDBOpenDBRequest: IDBOpenDBRequest, IDBDatabase: IDBDatabase,
    IDBObjectStore: IDBObjectStore, IDBIndex: IDBIndex, IDBCursor: IDBCursor, IDBCursorWithValue: IDBCursorWithValue,
    IDBTransaction: IDBTransaction, IDBKeyRange: IDBKeyRange, IDBVersionChangeEvent: IDBVersionChangeEvent
  };
  if (HAS_BYTES) { classes.TextEncoder = TextEncoder; classes.TextDecoder = TextDecoder; }
  var tag = function (name, C) {
    if (typeof C !== 'function' || !C.prototype || Object.prototype.hasOwnProperty.call(C.prototype, Symbol.toStringTag)) return;
    Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
  };
  var k;
  for (k in classes) tag(k, classes[k]);
  for (k in globals) hide(g, k, globals[k]);
  for (k in classes) hide(g, k, classes[k]);
  // a worker cannot start workers of its own
  hide(g, 'Worker', function Worker() { throw new DOMException('Workers cannot be created inside a worker', 'NotSupportedError'); });
})();

// ───────────────────────────── entry points for the engine ─────────────────────────────

return {
  timer: fireTimer,
  // a request finished (see fetchDone)
  fetched: fetchDone,
  // something happened on a WebSocket (see socketEvent)
  socket: socketEvent,
  // the worker's script (or an imported one) threw: (message, file, line, column)
  uncaught: function (message, file, line, col) {
    workerUncaught(String(message), file || location.href, line || 0, col || 0, null);
  },
  // from the owner: (0, data, port ids) a message, (1, -, port ids) a message that could not
  // be rebuilt
  inbox: function (kind, data, ports) {
    // (every port that landed gets its object, so it can be collected and released)
    var list = ports ? ports.map(portObject) : [];
    if (kind !== 0) list = [];
    var ev = new MessageEvent(kind === 0 ? 'message' : 'messageerror', { data: kind === 0 ? cloneFinish(data) : null, ports: list });
    ev.isTrusted = true;
    dispatch(g, ev);
  }
};
})
