// ───────────────────────────── WebAssembly ─────────────────────────────
// The objects scripts see over the document's WebAssembly store. Natives: n.wasm* (see
// natives_wasm.rs for how values travel: numbers, i64 as a number or decimal text,
// references as numbers, -1 for null). Conversions to and from script values happen here.

(function () {
  // The binding's own lists and maps go through methods taken now, before any page script
  // runs, so a page that patches the prototypes can neither observe nor disturb them.
  var apply = Reflect.apply;
  // `uncurry(method)(receiver, ...args)` calls the method as it was now, with no array made
  // per call (the bound target is this original `call`, whatever the page does later)
  var fcall = Function.prototype.call;
  function uncurry(f) { return apply(Function.prototype.bind, fcall, [f]); }
  var mget = uncurry(Map.prototype.get), mset = uncurry(Map.prototype.set);
  var wget = uncurry(WeakMap.prototype.get), wset = uncurry(WeakMap.prototype.set), whas = uncurry(WeakMap.prototype.has);
  var Big = BigInt, asIntN = BigInt.asIntN, Num = Number, Str = String;
  var defineProperty = Object.defineProperty, create = Object.create, freeze = Object.freeze;
  var Arr = Array, trunc = Math.trunc, isFin = isFinite, AB = ArrayBuffer, isView = ArrayBuffer.isView;
  var TypeErr = TypeError, RangeErr = RangeError, Resp = Response;
  var P = Promise, resolve = Promise.resolve, then = Promise.prototype.then;
  var sIndexOf = String.prototype.indexOf, sSlice = String.prototype.slice, sLower = String.prototype.toLowerCase, sCode = String.prototype.charCodeAt;
  var arrayBuffer = Response.prototype.arrayBuffer, headersGet = Headers.prototype.get;
  // a promise settled with `v`, and `p.then(f)`, without the page's Promise or `then`
  function resolved(v) { return apply(resolve, P, [v]); }
  function after(p, f) { return apply(then, p, [f]); }
  var MAX_EXACT = Big('9007199254740992'), MIN_EXACT = -MAX_EXACT;
  var FAIL = {};
  var pending;
  var FUNCS = [];              // function number -> exported function object
  var FUNC_IDS = new Map();    // exported function object -> function number
  var HOST = [];               // host id -> { f, p, r } (script function, parameter and result types)
  var SPARE = create(null); // import type text -> [{ x, h }]: host functions no instance links to
  var EXTERNS = [];            // externref handle -> value; only grows, with the document
  var EXTERN_IDS = new Map();
  var NEG_ZERO = -1;
  var MEMS = [], TABLES = [], GLOBALS = [];
  var BUFS = [];               // memory number -> the ArrayBuffer `buffer` last gave
  var abLength = uncurry(Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get);
  var MOD = new WeakMap(), INST = new WeakMap(), MEM = new WeakMap(), TAB = new WeakMap(), GLOB = new WeakMap();

  function errorClass(name) {
    var C = class extends Error {
      constructor(message) { super(message); }
    };
    Object.defineProperty(C, 'name', { value: name, configurable: true });
    hide(C.prototype, 'name', name);
    return C;
  }
  var CompileError = errorClass('CompileError');
  var LinkError = errorClass('LinkError');
  var RuntimeError = errorClass('RuntimeError');

  function externHandle(v) {
    if (v === null) return -1;
    if (v === 0 && 1 / v < 0) {
      if (NEG_ZERO < 0) {
        if (EXTERNS.length >= n.wasmExternCap()) throw new RangeErr('too many WebAssembly externref values for one document');
        NEG_ZERO = EXTERNS.length; EXTERNS[NEG_ZERO] = -0;
      }
      return NEG_ZERO;
    }
    var h = mget(EXTERN_IDS, v);
    if (h === undefined) {
      // handles keep their values alive until the document goes: bounded
      if (EXTERNS.length >= n.wasmExternCap()) throw new RangeErr('too many WebAssembly externref values for one document');
      h = EXTERNS.length; EXTERNS[h] = v; mset(EXTERN_IDS, v, h);
    }
    return h;
  }

  // A v128 never crosses to script: a signature or global with one is a TypeError there.
  var V128_MSG = 'type incompatibility when transforming from/to JS';
  function hasV128(types) { return apply(sIndexOf, types, ['v']) >= 0; }
  // true if every type of the text is i32, f32 or f64 (numbers both ways, no conversion)
  function numeric(types) {
    for (var i = 0; i < types.length; i++) {
      var c = apply(sCode, types, [i]);
      if (c !== 105 && c !== 102 && c !== 100) return false;
    }
    return true;
  }

  // ToWebAssemblyValue, to the encoding the natives take
  function toWasm(v, t) {
    switch (t) {
      case 'v': throw new TypeErr(V128_MSG);
      case 'i': return v | 0;
      case 'j':
        // a BigInt that is exact as a Number is its own 64-bit wrap
        if (typeof v === 'bigint' && v >= MIN_EXACT && v <= MAX_EXACT) return Num(v);
        var b = asIntN(64, v); // ToBigInt by the specification: a Number is a TypeError
        return b >= MIN_EXACT && b <= MAX_EXACT ? Num(b) : Str(b);
      case 'f': case 'd': return +v;
      case 'r':
        if (v === null) return -1;
        var id = mget(FUNC_IDS, v);
        if (id === undefined) throw new TypeErr('type incompatibility when transforming from/to JS');
        return id;
      default: return externHandle(v);
    }
  }
  // ToJSValue, from the encoding the natives give
  function fromWasm(x, t) {
    switch (t) {
      case 'v': throw new TypeErr(V128_MSG);
      case 'j': return Big(x);
      case 'r': return x < 0 ? null : funcObj(x, undefined);
      case 'x': return x < 0 ? null : EXTERNS[x];
      default: return x;
    }
  }
  function defaultFor(t) {
    // a v128 global's default (zero) is made by the native from undefined
    return t === 'r' ? -1 : t === 'x' ? externHandle(undefined) : t === 'v' ? undefined : 0;
  }
  function results(r, types) {
    if (types.length === 0) return undefined;
    if (types.length === 1) return fromWasm(r, types);
    var out = new Arr(types.length);
    for (var i = 0; i < types.length; i++) out[i] = fromWasm(r[i], types[i]);
    return out;
  }

  // The exported function for a function number: the same object every time.
  function funcObj(id, name) {
    var f = FUNCS[id];
    if (f !== undefined) return f;
    var ty = n.wasmFuncType(id);
    var p = ty[0], r = ty[1], call = n.wasmCall, v128 = hasV128(p) || hasV128(r);
    var label = name === undefined || name === '' ? Str(id) : name;
    function slow(list) {
      // before any argument is converted or anything runs
      if (v128) throw new TypeErr(V128_MSG);
      var args = new Arr(p.length + 1);
      args[0] = id;
      for (var i = 0; i < p.length; i++) args[i + 1] = toWasm(list[i], p[i]);
      return results(callWith(call, args), r);
    }
    // Only numbers in and at most one number out: arguments that are numbers already go to
    // the native as they are (it applies ToInt32 / the f32 rounding itself, exactly what the
    // conversion here would give); anything else takes the general path.
    var fast = !v128 && numeric(p) && r.length <= 1 && numeric(r), holder;
    // (the fast wrappers never touch `arguments`: that would make an object per call)
    if (fast && p.length === 0) holder = { [label]() { return call(id); } };
    else if (fast && p.length === 1) {
      holder = { [label](a) { return typeof a === 'number' ? call(id, a) : slow([a]); } };
    } else if (fast && p.length === 2) {
      holder = { [label](a, b) { return typeof a === 'number' && typeof b === 'number' ? call(id, a, b) : slow([a, b]); } };
    } else if (fast && p.length === 3) {
      holder = {
        [label](a, b, c) {
          return typeof a === 'number' && typeof b === 'number' && typeof c === 'number' ? call(id, a, b, c) : slow([a, b, c]);
        }
      };
    } else if (fast && p.length <= 8) {
      // the first P of eight (the native reads only the function's parameters)
      var P = p.length;
      holder = {
        [label](a, b, c, d, e, g, h, k) {
          if (typeof a === 'number' && typeof b === 'number' && typeof c === 'number' && typeof d === 'number' &&
              (P < 5 || typeof e === 'number') && (P < 6 || typeof g === 'number') && (P < 7 || typeof h === 'number') && (P < 8 || typeof k === 'number')) {
            return call(id, a, b, c, d, e, g, h, k);
          }
          return slow([a, b, c, d, e, g, h, k]);
        }
      };
    } else if (p.length <= 8) {
      holder = { [label](a, b, c, d, e, g, h, k) { return slow([a, b, c, d, e, g, h, k]); } };
    } else holder = { [label]() { return slow(arguments); } };
    f = holder[label];
    defineProperty(f, 'length', { value: p.length, configurable: true });
    defineProperty(f, 'name', { value: label, configurable: true });
    FUNCS[id] = f;
    mset(FUNC_IDS, f, id);
    return f;
  }

  // The function the natives call when a module calls host function `h` ({ f, p, r }: the
  // script function, which a spare host function may change, and the type texts), with the
  // encoded arguments. It returns the encoded result(s) or FAIL; an exception is kept (not
  // wrapped) and handed back to the script caller through takePending.
  function importCaller(h) {
    var p = h.p, r = h.r;
    // the natives pass no arguments for such a signature; the script function is not called
    if (hasV128(p) || hasV128(r)) return function () { try { throw new TypeErr(V128_MSG); } catch (e) { pending = e; return FAIL; } };
    if (numeric(p) && r.length <= 1 && numeric(r) && p.length <= 8) {
      // numbers both ways: the arguments are passed as they are; the result is converted
      // here as ToWebAssemblyValue does (0: no result, 1: i32, 2: f32 or f64)
      var rk = r.length === 0 ? 0 : r === 'i' ? 1 : 2;
      if (p.length === 0) {
        return function () {
          try { var f = h.f, v = f(); return rk === 1 ? v | 0 : rk === 2 ? +v : undefined; } catch (e) { pending = e; return FAIL; }
        };
      }
      if (p.length === 1) {
        return function (a) {
          try { var f = h.f, v = f(a); return rk === 1 ? v | 0 : rk === 2 ? +v : undefined; } catch (e) { pending = e; return FAIL; }
        };
      }
      if (p.length === 2) {
        return function (a, b) {
          try { var f = h.f, v = f(a, b); return rk === 1 ? v | 0 : rk === 2 ? +v : undefined; } catch (e) { pending = e; return FAIL; }
        };
      }
      if (p.length === 3) {
        return function (a, b, c) {
          try { var f = h.f, v = f(a, b, c); return rk === 1 ? v | 0 : rk === 2 ? +v : undefined; } catch (e) { pending = e; return FAIL; }
        };
      }
      // 4 to 8: the script function gets exactly as many arguments as the import has
      var P = p.length;
      return function (a, b, c, d, e, g, i, k) {
        try {
          var f = h.f, v;
          switch (P) {
            case 4: v = f(a, b, c, d); break;
            case 5: v = f(a, b, c, d, e); break;
            case 6: v = f(a, b, c, d, e, g); break;
            case 7: v = f(a, b, c, d, e, g, i); break;
            default: v = f(a, b, c, d, e, g, i, k);
          }
          return rk === 1 ? v | 0 : rk === 2 ? +v : undefined;
        } catch (x) { pending = x; return FAIL; }
      };
    }
    return function () {
      try {
        var args = new Arr(p.length);
        for (var i = 0; i < p.length; i++) args[i] = fromWasm(arguments[i], p[i]);
        var ret = callWith(h.f, args);
        if (r.length === 0) return undefined;
        if (r.length === 1) return toWasm(ret, r);
        if (ret === null || (typeof ret !== 'object' && typeof ret !== 'function')) throw new TypeErr('multi-return value must be iterable');
        // the page's own iterable, iterated as the specification says
        var list = [], c = 0;
        for (var x of ret) list[c++] = x;
        if (list.length !== r.length) throw new TypeErr('multi-return length mismatch');
        for (var j = 0; j < list.length; j++) list[j] = toWasm(list[j], r[j]);
        return list;
      } catch (e) {
        pending = e;
        return FAIL;
      }
    };
  }
  // `f(...a)` with `this` undefined, without the page's iterator or a Reflect.apply array
  function callWith(f, a) {
    switch (a.length) {
      case 0: return f();
      case 1: return f(a[0]);
      case 2: return f(a[0], a[1]);
      case 3: return f(a[0], a[1], a[2]);
      case 4: return f(a[0], a[1], a[2], a[3]);
      default: return apply(f, undefined, a);
    }
  }
  function takePending() { var e = pending; pending = undefined; return e; }

  function enforceU32(v, what) {
    // an integer number in range already is its own result
    if (typeof v === 'number' && (v >>> 0) === v) return v;
    var x = +v;
    if (!isFin(x)) throw new TypeErr(what + ' must be convertible to a valid number');
    x = trunc(x);
    if (x < 0 || x > 4294967295) throw new TypeErr(what + ' is outside the unsigned 32-bit range');
    return x;
  }
  function descriptor(d, what) {
    if (d === null || (typeof d !== 'object' && typeof d !== 'function')) throw new TypeErr(what + ': Argument 0 must be a descriptor object');
    return d;
  }
  function bytesOf(src, what) {
    if (!(src instanceof AB) && !isView(src)) throw new TypeErr(what + ': Argument 0 must be a buffer source');
    return src;
  }
  function brand(map, v, what) {
    var x = (v !== null && (typeof v === 'object' || typeof v === 'function')) ? wget(map, v) : undefined;
    if (x === undefined) throw new TypeErr('Receiver is not a ' + what);
    return x;
  }
  // no prototype: only these names are value types
  var VALUE_TYPES = create(null);
  VALUE_TYPES.i32 = 'i'; VALUE_TYPES.i64 = 'j'; VALUE_TYPES.f32 = 'f'; VALUE_TYPES.f64 = 'd';
  VALUE_TYPES.anyfunc = 'r'; VALUE_TYPES.funcref = 'r'; VALUE_TYPES.externref = 'x'; VALUE_TYPES.v128 = 'v';

  class Memory {
    constructor(desc) {
      descriptor(desc, 'WebAssembly.Memory()');
      if (desc.initial === undefined) throw new TypeErr("WebAssembly.Memory(): Property 'initial' is required");
      var initial = enforceU32(desc.initial, 'initial');
      var max = desc.maximum === undefined ? undefined : enforceU32(desc.maximum, 'maximum');
      if (initial > 65536) throw new RangeErr('WebAssembly.Memory(): initial must be at most 65536 pages');
      if (max !== undefined && (max > 65536 || max < initial)) throw new RangeErr('WebAssembly.Memory(): maximum must be between initial and 65536 pages');
      var id = n.wasmMemNew(initial, max === undefined ? -1 : max);
      wset(MEM, this, id); MEMS[id] = this;
    }
    get buffer() {
      var id = brand(MEM, this, 'WebAssembly.Memory'), b = BUFS[id];
      // The natives detach a memory's buffer when it grows before script can run again, so
      // the last buffer, while it is not detached, is still the current one. A detached
      // buffer reads as 0 bytes; so does a memory of 0 pages, which always asks.
      if (b !== undefined && abLength(b) !== 0) return b;
      b = n.wasmMemBuffer(id);
      BUFS[id] = b;
      return b;
    }
    grow(delta) {
      var id = brand(MEM, this, 'WebAssembly.Memory');
      return n.wasmMemGrow(id, enforceU32(delta, 'delta'));
    }
  }
  function memObj(id) {
    var m = MEMS[id];
    if (m === undefined) { m = create(Memory.prototype); wset(MEM, m, id); MEMS[id] = m; }
    return m;
  }

  class Table {
    constructor(desc, value) {
      descriptor(desc, 'WebAssembly.Table()');
      var el = Str(desc.element);
      if (el !== 'anyfunc' && el !== 'funcref' && el !== 'externref') throw new TypeErr("WebAssembly.Table(): Descriptor property 'element' must be a WebAssembly reference type");
      var t = VALUE_TYPES[el];
      if (desc.initial === undefined) throw new TypeErr("WebAssembly.Table(): Property 'initial' is required");
      var initial = enforceU32(desc.initial, 'initial');
      var max = desc.maximum === undefined ? undefined : enforceU32(desc.maximum, 'maximum');
      if (max !== undefined && max < initial) throw new RangeErr('WebAssembly.Table(): maximum must be at least initial');
      var init = value === undefined ? defaultFor(t) : toWasm(value, t);
      var id = n.wasmTableNew(t, initial, max === undefined ? -1 : max, init);
      wset(TAB, this, { n: id, e: t }); TABLES[id] = this;
    }
    get length() { return n.wasmTableLen(brand(TAB, this, 'WebAssembly.Table').n); }
    get(index) {
      var t = brand(TAB, this, 'WebAssembly.Table');
      var x = n.wasmTableGet(t.n, enforceU32(index, 'index'));
      if (t.e === 'r') {
        // fromWasm for a funcref, without the switch
        if (x < 0) return null;
        var f = FUNCS[x];
        return f !== undefined ? f : funcObj(x, undefined);
      }
      return fromWasm(x, t.e);
    }
    set(index, value) {
      var t = brand(TAB, this, 'WebAssembly.Table');
      var i = enforceU32(index, 'index');
      n.wasmTableSet(t.n, i, value === undefined ? defaultFor(t.e) : toWasm(value, t.e));
    }
    grow(delta, value) {
      var t = brand(TAB, this, 'WebAssembly.Table');
      var d = enforceU32(delta, 'delta');
      return n.wasmTableGrow(t.n, d, value === undefined ? defaultFor(t.e) : toWasm(value, t.e), t.e);
    }
  }
  function tableObj(id, elem) {
    var t = TABLES[id];
    if (t === undefined) { t = create(Table.prototype); wset(TAB, t, { n: id, e: elem }); TABLES[id] = t; }
    return t;
  }

  class Global {
    constructor(desc, v) {
      descriptor(desc, 'WebAssembly.Global()');
      // each descriptor field is read (and converted) once
      var mutable = !!desc.mutable;
      var t = VALUE_TYPES[Str(desc.value)];
      if (t === undefined) throw new TypeErr("WebAssembly.Global(): Descriptor property 'value' must be a WebAssembly type");
      var id = n.wasmGlobalNew(t, mutable, v === undefined ? defaultFor(t) : toWasm(v, t));
      wset(GLOB, this, { n: id, t: t, m: mutable }); GLOBALS[id] = this;
    }
    get value() {
      var g = brand(GLOB, this, 'WebAssembly.Global');
      return fromWasm(n.wasmGlobalGet(g.n), g.t);
    }
    set value(v) {
      var g = brand(GLOB, this, 'WebAssembly.Global');
      if (!g.m) throw new TypeErr("Can't set the value of an immutable global.");
      if (g.t === 'v') throw new TypeErr(V128_MSG);
      n.wasmGlobalSet(g.n, toWasm(v, g.t));
    }
    valueOf() { return this.value; }
  }
  function globalObj(id, type) {
    var o = GLOBALS[id];
    if (o === undefined) {
      o = create(Global.prototype);
      wset(GLOB, o, { n: id, t: type.charAt(0), m: type.charAt(1) === '1' });
      GLOBALS[id] = o;
    }
    return o;
  }

  class Module {
    constructor(bytes) {
      wset(MOD, this, n.wasmCompile(bytesOf(bytes, 'WebAssembly.Module()')));
    }
    static exports(m) {
      var l = n.wasmModuleExports(brand(MOD, m, 'WebAssembly.Module')), out = [];
      for (var i = 0; i < l.length; i += 2) out[i / 2] = { name: l[i], kind: l[i + 1] };
      return out;
    }
    static imports(m) {
      var l = n.wasmModuleImports(brand(MOD, m, 'WebAssembly.Module')), out = [];
      for (var i = 0; i < l.length; i += 5) out[i / 5] = { module: l[i], name: l[i + 1], kind: l[i + 2] };
      return out;
    }
    // the decoder does not keep custom sections
    static customSections(m, name) {
      brand(MOD, m, 'WebAssembly.Module');
      if (name === undefined) throw new TypeErr('WebAssembly.Module.customSections(): Argument 1 is required');
      Str(name);
      return [];
    }
  }

  function link(what, k, mod, name, msg) {
    return new LinkError(what + ': Import #' + k + ' "' + mod + '" "' + name + '": ' + msg);
  }
  // A host function for import k (type text vt) that calls f. One left over from an
  // instantiation that failed to link is reused, so a page retrying in a loop makes none.
  function hostFunc(modId, k, vt, f, made) {
    var s = SPARE[vt], rec;
    if (s !== undefined && s.length > 0) {
      rec = s[s.length - 1];
      s.length = s.length - 1;
      HOST[rec.h].f = f;
    } else {
      var colon = apply(sIndexOf, vt, [':']);
      var host = { f: f, p: apply(sSlice, vt, [0, colon]), r: apply(sSlice, vt, [colon + 1]) };
      var h = n.wasmHostFunc(modId, k, importCaller(host));
      rec = { x: h[0], h: h[1] };
      HOST[h[1]] = host;
    }
    made[made.length] = { key: vt, rec: rec };
    return rec.x;
  }
  // No instance links to these host functions: keep them for the next instantiation.
  function recycle(made) {
    for (var i = 0; i < made.length; i++) {
      var s = SPARE[made[i].key];
      if (s === undefined) { s = []; SPARE[made[i].key] = s; }
      s[s.length] = made[i].rec;
      HOST[made[i].rec.h].f = undefined;
    }
  }
  // Read the imports object (the specification's two-level lookup) into [kind, number, ...].
  // Every lookup and check comes first; host functions and globals for plain values are
  // made only once all of them succeeded (`made` lists the host functions).
  function readImports(modId, imports, made) {
    var what = 'WebAssembly.Instance()';
    var l = n.wasmModuleImports(modId), count = l.length / 5, list = new Arr(count * 2), vals = new Arr(count);
    if (imports !== undefined && (imports === null || (typeof imports !== 'object' && typeof imports !== 'function'))) throw new TypeErr(what + ': Argument 1 must be an object');
    if (l.length > 0 && imports === undefined) throw new TypeErr(what + ': Imports argument must be present and must be an object');
    for (var k = 0; k < count; k++) {
      var mod = l[k * 5], name = l[k * 5 + 1], kind = l[k * 5 + 2], vt = l[k * 5 + 3], mut = l[k * 5 + 4];
      var o = imports[mod];
      if (o === null || (typeof o !== 'object' && typeof o !== 'function')) throw new TypeErr(what + ': Import #' + k + ' "' + mod + '": module is not an object or function');
      var v = o[name], x = undefined;
      if (kind === 'function') {
        if (typeof v !== 'function') throw link(what, k, mod, name, 'function import requires a callable');
        x = mget(FUNC_IDS, v);
      } else if (kind === 'global') {
        var gl = (v !== null && typeof v === 'object') ? wget(GLOB, v) : undefined;
        if (gl !== undefined) x = gl.n;
        else {
          if (mut) throw link(what, k, mod, name, 'imported mutable global must be a WebAssembly.Global object');
          if (vt === 'v') throw link(what, k, mod, name, 'a v128 global import must be a WebAssembly.Global object');
          if (vt === 'j' && typeof v !== 'bigint') throw link(what, k, mod, name, 'global import must be a BigInt');
          if ((vt === 'i' || vt === 'f' || vt === 'd') && typeof v !== 'number') throw link(what, k, mod, name, 'global import must be a number');
          // an externref value gets its handle in the second phase (making one is not free)
          if (vt !== 'x') v = toWasm(v, vt);
        }
      } else if (kind === 'memory') {
        x = (v !== null && typeof v === 'object') ? wget(MEM, v) : undefined;
        if (x === undefined) throw link(what, k, mod, name, 'memory import must be a WebAssembly.Memory object');
      } else {
        var tb = (v !== null && typeof v === 'object') ? wget(TAB, v) : undefined;
        if (tb === undefined) throw link(what, k, mod, name, 'table import requires a WebAssembly.Table');
        x = tb.n;
      }
      list[k * 2] = kind;
      list[k * 2 + 1] = x;
      vals[k] = v;
    }
    try {
      for (var j = 0; j < count; j++) {
        if (list[j * 2 + 1] !== undefined) continue;
        var t = l[j * 5 + 3];
        if (list[j * 2] === 'function') list[j * 2 + 1] = hostFunc(modId, j, t, vals[j], made);
        else list[j * 2 + 1] = n.wasmGlobalNew(t, false, t === 'x' ? externHandle(vals[j]) : vals[j]);
      }
    } catch (e) {
      // a cap: no instance will link to what this call made
      recycle(made);
      made.length = 0;
      throw e;
    }
    return list;
  }
  function exportsOf(inst) {
    var l = n.wasmInstanceExports(inst), o = create(null);
    for (var i = 0; i < l.length; i += 4) {
      var kind = l[i + 1], id = l[i + 2], extra = l[i + 3], v;
      if (kind === 'function') v = funcObj(id, extra);
      else if (kind === 'memory') v = memObj(id);
      else if (kind === 'table') v = tableObj(id, extra);
      else v = globalObj(id, extra);
      defineProperty(o, l[i], { value: v, writable: true, enumerable: true, configurable: true });
    }
    return freeze(o);
  }

  class Instance {
    constructor(module, importObject) {
      var m = brand(MOD, module, 'WebAssembly.Module');
      n.wasmInstanceRoom();
      var made = [], list = readImports(m, importObject, made);
      // a number: the instance; anything else: the error of an instantiation that made no
      // instance (decided by the native from the store's answer, not by the error's look),
      // so no instance links to the host functions made for it. A trap after the instance
      // exists is thrown by the native and its host functions stay bound.
      var inst = n.wasmInstantiate(m, list);
      if (typeof inst !== 'number') { recycle(made); throw inst; }
      wset(INST, this, exportsOf(inst));
    }
    get exports() { return brand(INST, this, 'WebAssembly.Instance'); }
  }

  // Do the work now; settle in a later microtask, never inside the call.
  function later(work) {
    var ok = true, val;
    try { val = work(); } catch (e) { ok = false; val = e; }
    return after(resolved(undefined), function () { if (!ok) throw val; return val; });
  }
  // The essence of a Content-Type: the part before `;`, without spaces and tabs around it,
  // lower-cased (parameters such as `; charset=binary` do not matter).
  function essenceOf(ct) {
    if (ct === null) return '';
    var s = Str(ct), semi = apply(sIndexOf, s, [';']);
    if (semi >= 0) s = apply(sSlice, s, [0, semi]);
    var a = 0, b = s.length, c;
    while (a < b && ((c = apply(sCode, s, [a])) === 32 || c === 9)) a++;
    while (b > a && ((c = apply(sCode, s, [b - 1])) === 32 || c === 9)) b--;
    return apply(sLower, apply(sSlice, s, [a, b]), []);
  }
  function responseBytes(source, what) {
    return after(resolved(source), function (r) {
      if (!(r instanceof Resp)) throw new TypeErr(what + ': Argument 0 must be a Response or a promise of one');
      if (essenceOf(apply(headersGet, r.headers, ['content-type'])) !== 'application/wasm') {
        throw new TypeErr(what + ": Incorrect response MIME type. Expected 'application/wasm'.");
      }
      if (!r.ok) throw new TypeErr(what + ': HTTP status code is not ok');
      return apply(arrayBuffer, r, []);
    });
  }

  var WA = {};
  methods(WA, {
    validate: function validate(bytes) { return n.wasmValidate(bytesOf(bytes, 'WebAssembly.validate()')); },
    compile: function compile(bytes) { return later(function () { return new Module(bytes); }); },
    instantiate: function instantiate(source, importObject) {
      return later(function () {
        if (source !== null && typeof source === 'object' && whas(MOD, source)) return new Instance(source, importObject);
        var m = new Module(source);
        return { module: m, instance: new Instance(m, importObject) };
      });
    },
    compileStreaming: function compileStreaming(source) {
      return after(responseBytes(source, 'WebAssembly.compileStreaming()'), function (b) { return new Module(b); });
    },
    instantiateStreaming: function instantiateStreaming(source, importObject) {
      return after(responseBytes(source, 'WebAssembly.instantiateStreaming()'), function (b) {
        var m = new Module(b);
        return { module: m, instance: new Instance(m, importObject) };
      });
    },
    Module: Module, Instance: Instance, Memory: Memory, Table: Table, Global: Global,
    CompileError: CompileError, LinkError: LinkError, RuntimeError: RuntimeError
  });
  var tagged = { Module: Module, Instance: Instance, Memory: Memory, Table: Table, Global: Global };
  for (var name in tagged) Object.defineProperty(tagged[name].prototype, Symbol.toStringTag, { value: 'WebAssembly.' + name, configurable: true });
  Object.defineProperty(WA, Symbol.toStringTag, { value: 'WebAssembly', configurable: true });
  n.wasmHooks(takePending, FAIL, CompileError, LinkError, RuntimeError);
  // for messages to and from workers (`49_clone.js`): a module's number, and a module object
  // for a number the engine just added
  WASM_CLONE = {
    id: function (m) { return m !== null && typeof m === 'object' && whas(MOD, m) ? wget(MOD, m) : -1; },
    make: function (num) { var m = create(Module.prototype); wset(MOD, m, num); return m; }
  };
  hide(g, 'WebAssembly', WA);
})();
