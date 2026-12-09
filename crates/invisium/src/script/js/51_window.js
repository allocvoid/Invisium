
// Session-only storage: nothing is written to disk.
class Storage {
  constructor() { hide(this, '_m', Object.create(null)); hide(this, '_k', []); }
  get length() { return this._k.length; }
  key(i) { return i >= 0 && i < this._k.length ? this._k[i] : null; }
  getItem(k) { k = String(k); return k in this._m ? this._m[k] : null; }
  setItem(k, v) { k = String(k); if (!(k in this._m)) this._k.push(k); this._m[k] = String(v); }
  removeItem(k) { k = String(k); if (k in this._m) { delete this._m[k]; this._k.splice(this._k.indexOf(k), 1); } }
  clear() { this._m = Object.create(null); this._k = []; }
}
function makeStorage() {
  var s = new Storage();
  if (typeof Proxy !== 'function') return s;
  return new Proxy(s, {
    get: function (t, k) { if (typeof k !== 'string' || k in t) { var v = t[k]; return typeof v === 'function' ? v.bind(t) : v; } var r = t.getItem(k); return r === null ? undefined : r; },
    set: function (t, k, v) { t.setItem(k, v); return true; },
    has: function (t, k) { return k in t || t.getItem(k) !== null; },
    deleteProperty: function (t, k) { t.removeItem(k); return true; },
    ownKeys: function (t) { return t._k.slice(); },
    getOwnPropertyDescriptor: function (t, k) { var r = typeof k === 'string' ? t.getItem(k) : null; return r === null ? undefined : { value: r, writable: true, enumerable: true, configurable: true }; }
  });
}

function scrollArgs(x, y) {
  // (the third: `behavior`, 0 auto, 1 instant, 2 smooth)
  if (x !== null && typeof x === 'object') return [x.left, x.top, x.behavior === 'smooth' ? 2 : x.behavior === 'instant' ? 1 : 0];
  return [x, y, 0];
}
function mediaQueryList(query) {
  query = String(query);
  var mql = new EventTarget();
  getter(mql, 'matches', function () { return n.media(query); });
  mql.media = query;
  mql.onchange = null;
  mql.addListener = function (cb) { this.addEventListener('change', cb); };
  mql.removeListener = function (cb) { this.removeEventListener('change', cb); };
  return mql;
}

// (MutationObserver is in `35_mutation.js`; the size and visibility observers live with the
// frame code.)
class PerformanceObserver {
  constructor() {}
  observe() {}
  disconnect() {}
  takeRecords() { return []; }
}
hide(PerformanceObserver, 'supportedEntryTypes', []);

// `CSS.supports`: answered from the list of properties the engine parses. Saying "no" to
// everything makes sites run heavy fallbacks (a custom-properties ponyfill, for one).
var CSS_UNSUPPORTED = ['backdrop-filter', 'filter', 'mask', 'mask-image', 'clip-path', 'mix-blend-mode', 'writing-mode',
  'columns', 'column-count', 'animation', 'transition', 'perspective', 'rotate', 'scale', 'zoom'];
function cssSupports(a, b) {
  var prop;
  if (b === undefined) {
    var t = String(a).trim();
    var low = t.toLowerCase();
    if (low.slice(0, 3) === 'not' || low.indexOf(') and ') >= 0 || low.indexOf(') or ') >= 0 || low.slice(0, 9) === 'selector(') return false;
    if (t[0] === '(' && t[t.length - 1] === ')') t = t.slice(1, t.length - 1);
    var colon = t.indexOf(':');
    if (colon < 1) return false;
    prop = t.slice(0, colon).trim();
    if (!t.slice(colon + 1).trim()) return false;
  } else {
    prop = String(a).trim();
    if (!String(b).trim()) return false;
  }
  if (prop.slice(0, 2) === '--') return true;
  prop = prop.toLowerCase();
  return CSS_PROPS.indexOf(prop) >= 0 && CSS_UNSUPPORTED.indexOf(prop) < 0;
}
function cssEscape(value) {
  var s = String(value), out = '';
  for (var i = 0; i < s.length; i++) {
    var c = s.charCodeAt(i), ch = s[i];
    if (c === 0) out += '\uFFFD';
    else if ((c >= 1 && c <= 31) || c === 127 || (c >= 48 && c <= 57 && (i === 0 || (i === 1 && s[0] === '-')))) out += '\\' + c.toString(16) + ' ';
    else if (c >= 128 || ch === '-' || ch === '_' || (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122)) out += ch;
    else out += '\\' + ch;
  }
  return out;
}

(function () {
  var ET = EventTarget.prototype;
  // The global object is a Window, which is an event target. Its event methods sit on
  // `Window.prototype` (libraries patch them there); unqualified calls have no `this`.
  methods(Window.prototype, {
    addEventListener: function (t, c, o) { return ET.addEventListener.call(this === undefined || this === null ? g : this, t, c, o); },
    removeEventListener: function (t, c, o) { return ET.removeEventListener.call(this === undefined || this === null ? g : this, t, c, o); },
    dispatchEvent: function (e) { return dispatch(this === undefined || this === null ? g : this, e); }
  });
  Object.setPrototypeOf(g, Window.prototype);

  // the scroll position needs layout (a document that shrank scrolls back); the size does not
  var view = function (i) { return function () { return i < 2 ? n.viewNow()[i] : n.viewport()[i]; }; };
  getter(g, 'innerWidth', view(0)); getter(g, 'innerHeight', view(1));
  getter(g, 'outerWidth', view(0)); getter(g, 'outerHeight', view(1));
  getter(g, 'scrollX', view(2)); getter(g, 'scrollY', view(3));
  getter(g, 'pageXOffset', view(2)); getter(g, 'pageYOffset', view(3));
  getter(g, 'location', function () { return location; }, function (v) { n.navigate(String(v), false); });
  getter(g, 'document', function () { return document; });
  getter(g, 'origin', function () { return location.origin; });

  var screen = { colorDepth: 24, pixelDepth: 24, availLeft: 0, availTop: 0, orientation: { type: 'landscape-primary', angle: 0, addEventListener: function () {} } };
  getter(screen, 'width', view(0)); getter(screen, 'height', view(1));
  getter(screen, 'availWidth', view(0)); getter(screen, 'availHeight', view(1));

  var performance = {
    timeOrigin: 0,
    now: function () { return n.now(); },
    mark: function () {}, measure: function () {}, clearMarks: function () {}, clearMeasures: function () {},
    getEntries: function () { return []; }, getEntriesByName: function () { return []; }, getEntriesByType: function () { return []; },
    timing: { navigationStart: 0, domContentLoadedEventEnd: 0, loadEventEnd: 0 },
    navigation: { type: 0, redirectCount: 0 }
  };

  var globals = {
    window: g, self: g, top: g, parent: g, frames: g, frameElement: null, opener: null, closed: false, length: 0, name: '',
    devicePixelRatio: 1, screenX: 0, screenY: 0, screenLeft: 0, screenTop: 0, isSecureContext: true,
    history: history, navigator: navigator, clientInformation: navigator, screen: screen, performance: performance,
    console: console, localStorage: makeStorage(), sessionStorage: makeStorage(), customElements: customElements,
    setTimeout: function (cb, delay) { return addTimer(cb, delay, false, rest(arguments, 2)); },
    setInterval: function (cb, delay) { return addTimer(cb, delay, true, rest(arguments, 2)); },
    clearTimeout: clearTimer, clearInterval: clearTimer,
    requestAnimationFrame: requestFrame,
    cancelAnimationFrame: cancelFrame,
    requestIdleCallback: function (cb) { return addTimer(function () { cb({ didTimeout: false, timeRemaining: function () { return 10; } }); }, 1, false, []); },
    cancelIdleCallback: clearTimer,
    getComputedStyle: function (el, pseudo) {
      if (!(el instanceof Element)) throw new TypeError("Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'.");
      var p = pseudo === undefined || pseudo === null ? '' : String(pseudo).toLowerCase(), code = 0;
      if (p === '::before' || p === ':before') code = 1;
      else if (p === '::after' || p === ':after') code = 2;
      else if (p !== '' && !/^::?(marker|placeholder|selection|first-line|first-letter|backdrop|file-selector-button)$/.test(p) && p[0] === ':') code = -1;
      return new ComputedStyle(el, code);
    },
    matchMedia: mediaQueryList,
    scrollTo: function (x, y) { var a = scrollArgs(x, y), v = n.viewport(); n.scrollTo(a[0] === undefined ? v[2] : +a[0], a[1] === undefined ? v[3] : +a[1], a[2]); },
    scrollBy: function (x, y) { var a = scrollArgs(x, y), v = n.viewport(); n.scrollTo(v[2] + (+a[0] || 0), v[3] + (+a[1] || 0), a[2]); },
    alert: function (m) { n.log(1, 'alert: ' + String(m)); },
    confirm: function () { return false; },
    prompt: function () { return null; },
    print: function () {}, stop: function () {}, focus: function () {}, blur: function () {}, close: function () {},
    open: function () { return null; },
    postMessage: function (data, target, transfer) {
      if (arguments.length < 1) throw new TypeError("Failed to execute 'postMessage' on 'Window': 1 argument required, but only 0 present.");
      // as to another document: the target origin is checked, the data is a clone, and the
      // transfer list moves (MessagePorts become new objects, as the event's `ports`)
      var origin, list;
      if (target !== undefined && target !== null && typeof target !== 'object') { origin = String(target); list = transferList(transfer); }
      else { origin = target && target.targetOrigin !== undefined ? String(target.targetOrigin) : '/'; list = transferList(target && target.transfer); }
      if (n.frameTarget(origin) === null) {
        throw new DOMException("Failed to execute 'postMessage' on 'Window': Invalid target origin '" + origin + "' in a call to 'postMessage'.", 'SyntaxError');
      }
      var ports = cloneListPorts(list);
      var box = structuredClone([data, ports], { transfer: list });
      if (!n.frameSelfMeant(origin)) return;
      var from = n.frameOrigin();
      g.setTimeout(function () { dispatch(g, new MessageEvent('message', { data: box[0], origin: from, source: g, ports: box[1] })); }, 0);
    },
    getSelection: function () { return SELECTION; },
    fetch: fetch,
    reportError: reportError,
    btoa: btoa, atob: atob,
    CSS: { supports: cssSupports, escape: cssEscape },
    crypto: crypto,
    createImageBitmap: createImageBitmap,
    Image: function (w, h) { var img = n.createElement('img'); if (w !== undefined) n.setAttr(img, 'width', String(w)); if (h !== undefined) n.setAttr(img, 'height', String(h)); return img; },
    Option: function (text, value) { var o = n.createElement('option'); if (text !== undefined) n.setText(o, String(text)); if (value !== undefined) n.setAttr(o, 'value', String(value)); return o; },
    Audio: function (src) { var a = n.createElement('audio'); if (src !== undefined) n.setAttr(a, 'src', String(src)); return a; }
  };
  globals.scroll = globals.scrollTo;
  if (typeof g.queueMicrotask !== 'function') globals.queueMicrotask = function (cb) { addTimer(cb, 0, false, []); };

  var classes = {
    Event: Event, CustomEvent: CustomEvent, UIEvent: UIEvent, MouseEvent: MouseEvent, PointerEvent: PointerEvent,
    WheelEvent: WheelEvent, KeyboardEvent: KeyboardEvent, FocusEvent: FocusEvent, InputEvent: InputEvent,
    SubmitEvent: SubmitEvent, ErrorEvent: ErrorEvent, HashChangeEvent: HashChangeEvent, PopStateEvent: PopStateEvent,
    ProgressEvent: ProgressEvent, MessageEvent: MessageEvent, TransitionEvent: TransitionEvent,
    AnimationEvent: AnimationEvent, TouchEvent: TouchEvent, EventTarget: EventTarget, DOMException: DOMException,
    Node: Node, CharacterData: CharacterData, Text: Text, Comment: Comment, DocumentType: DocumentType,
    DocumentFragment: DocumentFragment, ShadowRoot: ShadowRoot, Document: Document, HTMLDocument: Document, Element: Element,
    HTMLElement: HTMLElement, SVGElement: SVGElement, HTMLUnknownElement: HTMLUnknownElement,
    HTMLAnchorElement: HTMLAnchorElement, HTMLAreaElement: HTMLAreaElement, HTMLImageElement: HTMLImageElement,
    HTMLInputElement: HTMLInputElement, HTMLTextAreaElement: HTMLTextAreaElement, HTMLButtonElement: HTMLButtonElement,
    HTMLOptionElement: HTMLOptionElement, HTMLSelectElement: HTMLSelectElement, HTMLFormElement: HTMLFormElement,
    HTMLLabelElement: HTMLLabelElement, HTMLScriptElement: HTMLScriptElement, HTMLLinkElement: HTMLLinkElement,
    HTMLStyleElement: HTMLStyleElement, HTMLMetaElement: HTMLMetaElement, HTMLBaseElement: HTMLBaseElement,
    HTMLTitleElement: HTMLTitleElement, HTMLIFrameElement: HTMLIFrameElement, HTMLCanvasElement: HTMLCanvasElement,
    HTMLMediaElement: HTMLMediaElement, HTMLVideoElement: HTMLVideoElement, HTMLAudioElement: HTMLAudioElement,
    HTMLTemplateElement: HTMLTemplateElement, HTMLTableElement: HTMLTableElement,
    HTMLTableSectionElement: HTMLTableSectionElement, HTMLTableRowElement: HTMLTableRowElement,
    HTMLTableCellElement: HTMLTableCellElement, DOMTokenList: DOMTokenList, DOMRect: DOMRect, DOMRectReadOnly: DOMRectReadOnly,
    DOMPoint: DOMPoint, DOMPointReadOnly: DOMPointReadOnly, DOMQuad: DOMQuad, DOMRectList: DOMRectList, DOMMatrix: DOMMatrix,
    DOMMatrixReadOnly: DOMMatrixReadOnly, WebKitCSSMatrix: DOMMatrix, Path2D: Path2D, OffscreenCanvas: OffscreenCanvas,
    OffscreenCanvasRenderingContext2D: OffscreenCanvasRenderingContext2D,
    CSSStyleDeclaration: CSSStyleDeclaration, CSSStyleSheet: CSSStyleSheet, Storage: Storage, URL: URL,
    URLSearchParams: URLSearchParams, Range: Range, TreeWalker: TreeWalker, NodeIterator: NodeIterator, NodeFilter: NodeFilter,
    MutationObserver: MutationObserver, MutationRecord: MutationRecord, IntersectionObserver: IntersectionObserver, ResizeObserver: ResizeObserver,
    CanvasRenderingContext2D: CanvasRenderingContext2D, WebGLRenderingContext: WebGLRenderingContext,
    WebGL2RenderingContext: WebGL2RenderingContext, ImageData: ImageData, CanvasGradient: CanvasGradient,
    CanvasPattern: CanvasPattern, ImageBitmap: ImageBitmap, WebGLActiveInfo: WebGLActiveInfo, WebGLShaderPrecisionFormat: WebGLShaderPrecisionFormat,
    WebGLBuffer: glObjects.WebGLBuffer, WebGLTexture: glObjects.WebGLTexture, WebGLRenderbuffer: glObjects.WebGLRenderbuffer,
    WebGLFramebuffer: glObjects.WebGLFramebuffer, WebGLShader: glObjects.WebGLShader, WebGLProgram: glObjects.WebGLProgram,
    WebGLUniformLocation: glObjects.WebGLUniformLocation, WebGLVertexArrayObject: glObjects.WebGLVertexArrayObject,
    WebGLSampler: glObjects.WebGLSampler, WebGLQuery: glObjects.WebGLQuery, WebGLSync: glObjects.WebGLSync,
    WebGLTransformFeedback: glObjects.WebGLTransformFeedback,
    IntersectionObserverEntry: IntersectionObserverEntry, ResizeObserverEntry: ResizeObserverEntry,
    Animation: Animation, AnimationEffect: AnimationEffect, KeyframeEffect: KeyframeEffect,
    PerformanceObserver: PerformanceObserver, AbortController: AbortController, AbortSignal: AbortSignal,
    XMLHttpRequest: XMLHttpRequest, Headers: Headers, Request: Request, Response: Response, FormData: FormData,
    DOMParser: DOMParser, XMLSerializer: XMLSerializer, MessageChannel: MessageChannel, MessagePort: MessagePort,
    WebSocket: WebSocket, CloseEvent: CloseEvent,
    XPathResult: XPathResult, XPathExpression: XPathExpression, XPathEvaluator: XPathEvaluator,
    CompressionStream: CompressionStream, DecompressionStream: DecompressionStream,
    CDATASection: CDATASection, ProcessingInstruction: ProcessingInstruction, Window: Window,
    Attr: Attr, NamedNodeMap: NamedNodeMap, Navigator: Navigator, Location: Location, History: History,
    Screen: Screen, DOMImplementation: DOMImplementation, Selection: Selection, MediaQueryList: MediaQueryList,
    CSSRule: CSSRule, CSSStyleRule: CSSStyleRule, StyleSheet: StyleSheet, StyleSheetList: StyleSheetList, MediaList: MediaList,
    CSSRuleList: CSSRuleList, CSSGroupingRule: CSSGroupingRule, CSSConditionRule: CSSConditionRule, CSSMediaRule: CSSMediaRule,
    CSSSupportsRule: CSSSupportsRule, CSSContainerRule: CSSContainerRule, CSSLayerBlockRule: CSSLayerBlockRule,
    CSSImportRule: CSSImportRule, CSSFontFaceRule: CSSFontFaceRule, CSSKeyframesRule: CSSKeyframesRule, CSSKeyframeRule: CSSKeyframeRule,
    HTMLSlotElement: HTML_CLASSES.HTMLSlotElement,
    CustomElementRegistry: CustomElementRegistry, Blob: Blob, File: File, FileReader: FileReader, FileList: FileList,
    ReadableStream: ReadableStream, ReadableStreamDefaultReader: ReadableStreamDefaultReader,
    ReadableStreamDefaultController: ReadableStreamDefaultController, WritableStream: WritableStream,
    WritableStreamDefaultWriter: WritableStreamDefaultWriter, TransformStream: TransformStream,
    CountQueuingStrategy: CountQueuingStrategy, ByteLengthQueuingStrategy: ByteLengthQueuingStrategy,
    IDBFactory: IDBFactory, IDBRequest: IDBRequest, IDBOpenDBRequest: IDBOpenDBRequest, IDBDatabase: IDBDatabase,
    IDBObjectStore: IDBObjectStore, IDBIndex: IDBIndex, IDBCursor: IDBCursor, IDBCursorWithValue: IDBCursorWithValue,
    IDBTransaction: IDBTransaction, IDBKeyRange: IDBKeyRange, IDBVersionChangeEvent: IDBVersionChangeEvent
  };
  if (HAS_BYTES) { classes.TextEncoder = TextEncoder; classes.TextDecoder = TextDecoder; }
  globals.indexedDB = new IDBFactory();
  // `Object.prototype.toString.call(x)` has to name the interface: libraries tell DOM objects from
  // plain ones this way (Vue wraps whatever answers "[object Object]" in a Proxy, and a Proxy is
  // not a node any more when it reaches a native method).
  var tag = function (name, C) {
    if (typeof C !== 'function' || !C.prototype || Object.prototype.hasOwnProperty.call(C.prototype, Symbol.toStringTag)) return;
    Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
  };
  var k;
  for (k in classes) tag(k, classes[k]);
  for (k in HTML_CLASSES) tag(k, HTML_CLASSES[k]);
  for (k in globals) hide(g, k, globals[k]);
  // a document of an opaque origin (sandboxed, `data:`) has no storage
  ['localStorage', 'sessionStorage'].forEach(function (name) {
    var store = globals[name];
    Object.defineProperty(g, name, {
      get: function () {
        if (n.frameOrigin() === 'null') throw new DOMException("Failed to read the '" + name + "' property from 'Window': the document's origin is opaque (sandboxed without 'allow-same-origin', or a data: document).", 'SecurityError');
        return store;
      },
      enumerable: false, configurable: true,
    });
  });
  for (k in classes) hide(g, k, classes[k]);
  for (k in HTML_CLASSES) hide(g, k, HTML_CLASSES[k]);
  hide(g, 'NodeList', Array);
  hide(g, 'HTMLCollection', Array);
})();

// Inside a frame, the windows above are other documents.
if (n.frameDepth() > 0) {
  Object.defineProperty(g, 'parent', { get: function () { return upWindow(1); }, configurable: true });
  Object.defineProperty(g, 'top', { get: windowTop, configurable: true });
}

// ───────────────────────────── entry points for the engine ─────────────────────────────

return {
  // an input event raised by the user; returns false if a listener cancelled it
  event: function (target, type, init) {
    if (type === 'click' || type === 'auxclick') init.detail = 1;
    // an element's scrolling is its own news; the document's reaches the window
    if ((type === 'scroll' || type === 'scrollend') && target !== null) { init.bubbles = target === document; init.cancelable = false; }
    // the wheel: `data` carries "deltaY deltaX"; `key` 'passive' when the window already scrolled
    if (type === 'wheel') { var wd = String(init.data).split(' '); init.deltaY = +wd[0] || 0; init.deltaX = +wd[1] || 0;init.cancelable = init.key !== 'passive'; delete init.data; delete init.key; }
    // history (page_history.rs): `data` the entry's number; `key` / `data` the old and new address
    if (type === 'popstate') { var hs = historyStates[+init.data]; init.state = hs === undefined ? null : hs; init.bubbles = false; delete init.data; }
    if (type === 'hashchange') { init.oldURL = init.key; init.newURL = init.data; init.bubbles = false; delete init.key; delete init.data; }
    // keys from the window: `data` carries "code|keyCode|charCode|repeat|location" (page_keys.rs)
    if ((type === 'keydown' || type === 'keyup' || type === 'keypress') && typeof init.data === 'string') {
      var kd = init.data.split('|');
      init.code = kd[0]; init.keyCode = +kd[1] || 0; init.charCode = +kd[2] || 0; init.repeat = kd[3] === '1'; init.location = +kd[4] || 0;
      init.which = type === 'keypress' ? init.charCode : init.keyCode;
      delete init.data;
    }
    return trusted(target === null ? g : target, type, init);
  },
  // the pointer moved, a button changed, or it left the page (see pointerInput)
  pointer: pointerInput,
  // something happened on a WebSocket (see socketEvent)
  socket: socketEvent,
  // something happened to a dedicated worker (see workerEvent)
  worker: workerEvent,
  timer: fireTimer,
  // a frame is about to be drawn: animation-frame callbacks, then the observers
  frame: runFrame,
  // a CSS transition or animation started or ended: (element, event type, name, seconds)
  anim: cssAnimationEvent,
  // script animations that reached their end: [id, ...]
  animDone: animationsDone,
  // a message from another document: (JSON text, origin, frame element or null)
  message: frameMessage,
  // a script request finished: (id, ok, status, url, [name, value, ...], text)
  fetched: fetchDone,
  focus: function (prev, next) {
    if (prev) { trusted(prev, 'blur', { relatedTarget: next }); trusted(prev, 'focusout', { relatedTarget: next }); }
    if (next) { trusted(next, 'focus', { relatedTarget: prev }); trusted(next, 'focusin', { relatedTarget: prev }); }
  },
  // document lifecycle: 'interactive' | 'complete'
  ready: function (state) {
    readyState = state;
    trusted(document, 'readystatechange', { bubbles: false, cancelable: false });
    if (state === 'interactive') {
      trusted(document, 'DOMContentLoaded', { bubbles: true, cancelable: false });
    } else {
      var b = n.special(2);
      if (b && typeof g.onload !== 'function' && n.getAttr(b, 'onload') !== null) g.onload = b.onload;
      trusted(g, 'load', { bubbles: false, cancelable: false });
      trusted(g, 'pageshow', { bubbles: false, cancelable: false });
    }
  },
  // the user chose files for a file control: [file id, name, type, last modified, size, ...]
  files: function (input, flat) {
    var list = new FileList();
    for (var i = 0; i + 4 < flat.length; i += 5) list.push(lazyFile(flat[i], 0, flat[i + 4], flat[i + 1], flat[i + 2], flat[i + 3]));
    hide(input, '_files', list);
    trusted(input, 'input', { bubbles: true, cancelable: false });
    trusted(input, 'change', { bubbles: true, cancelable: false });
  },
  // a resource element finished loading (or failed)
  loaded: function (node, ok) { trusted(node, ok ? 'load' : 'error', { bubbles: false, cancelable: false }); },
  uncaught: function (message) {
    try { if (typeof g.onerror === 'function') g.onerror(message, '', 0, 0, null); } catch (e) {}
    try { trusted(g, 'error', { message: message, bubbles: false, cancelable: true }); } catch (e) {}
  }
};
})
