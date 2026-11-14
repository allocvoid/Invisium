
// The selection of text fields (natives in natives_edit.rs): offsets in UTF-16 code units.
(function () {
  // controls that are no text field at all
  var NO_SELECTION = { checkbox: 1, radio: 1, submit: 1, button: 1, reset: 1, image: 1, file: 1, hidden: 1, range: 1, color: 1 };
  // text fields whose selection script may not see (as in the standard and other browsers)
  var NO_SELECTION_API = { email: 1, number: 1, date: 1, month: 1, week: 1, time: 1, 'datetime-local': 1 };
  function textLike(el) { return el.tagName === 'TEXTAREA' || !(NO_SELECTION[el.type] || NO_SELECTION_API[el.type]); }
  function need(el) {
    if (!textLike(el)) throw new DOMException("The input element's type does not support selection", 'InvalidStateError');
  }
  // WebIDL `unsigned long`: -1 is 4294967295 (and then clamped to the value's length)
  function unsigned(v) {
    v = Number(v);
    if (!isFinite(v)) return 0;
    v = (v < 0 ? Math.ceil(v) : Math.floor(v)) % 4294967296;
    return v < 0 ? v + 4294967296 : v;
  }
  // a UTF-16 offset inside a surrogate pair moves to the pair's start
  function snap(v, i) {
    if (i > 0 && i < v.length) {
      var lo = v.charCodeAt(i), hi = v.charCodeAt(i - 1);
      if (lo >= 0xDC00 && lo <= 0xDFFF && hi >= 0xD800 && hi <= 0xDBFF) return i - 1;
    }
    return i;
  }
  function dirOf(v) { return v === 'forward' || v === 'backward' ? v : 'none'; }
  // `select` comes after the script that changed the selection is done
  function fireSelect(el) { Promise.resolve().then(function () { trusted(el, 'select', { bubbles: true, cancelable: false }); }); }
  // (the native snaps offsets inside a surrogate pair to its start as well)
  function setRange(el, s, e, d) { if (n.selSet(el, s, e, d)) fireSelect(el); }
  var api = {
    selectionStart: {
      get: function () { return textLike(this) ? n.selGet(this)[0] : null; },
      set: function (v) { need(this); var c = n.selGet(this), s = unsigned(v); setRange(this, s, Math.max(s, c[1]), c[2]); }
    },
    selectionEnd: {
      get: function () { return textLike(this) ? n.selGet(this)[1] : null; },
      set: function (v) { need(this); var c = n.selGet(this), e = unsigned(v); setRange(this, Math.min(c[0], e), e, c[2]); }
    },
    selectionDirection: {
      get: function () { return textLike(this) ? n.selGet(this)[2] : null; },
      set: function (v) { need(this); var c = n.selGet(this); setRange(this, c[0], c[1], dirOf(String(v))); }
    },
    setSelectionRange: {
      value: function (start, end, dir) { need(this); setRange(this, unsigned(start), unsigned(end), dirOf(dir === undefined ? 'none' : String(dir))); }
    },
    select: {
      // (also in the fields whose selection script may not read)
      value: function () {
        if (this.tagName !== 'TEXTAREA' && NO_SELECTION[this.type]) return;
        setRange(this, 0, this.value.length, 'none');
      }
    },
    setRangeText: {
      value: function (replacement, start, end, mode) {
        need(this);
        replacement = String(replacement);
        var c = n.selGet(this);
        if (arguments.length < 3) { start = c[0]; end = c[1]; }
        else {
          start = unsigned(start); end = unsigned(end);
          if (start > end) throw new DOMException('The start offset is after the end offset', 'IndexSizeError');
        }
        var v = this.value, len = v.length;
        if (start > len) start = len;
        if (end > len) end = len;
        // never half a surrogate pair (it would become U+FFFD and shift every later offset)
        start = snap(v, start);
        end = snap(v, end);
        var s = c[0], e = c[1], newEnd = start + replacement.length, delta = replacement.length - (end - start);
        n.setValue(this, v.slice(0, start) + replacement + v.slice(end));
        mode = mode === undefined ? 'preserve' : String(mode);
        if (mode === 'select') { s = start; e = newEnd; }
        else if (mode === 'start') { s = e = start; }
        else if (mode === 'end') { s = e = newEnd; }
        else {
          if (s > end) s += delta; else if (s > start) s = start;
          if (e > end) e += delta; else if (e > start) e = newEnd;
        }
        n.selSet(this, s, e, c[2]);
      }
    }
  };
  [HTMLInputElement.prototype, HTMLTextAreaElement.prototype].forEach(function (p) {
    for (var k in api) {
      var d = api[k];
      d.configurable = true;
      if (d.value) d.writable = true;
      Object.defineProperty(p, k, d);
    }
  });
})();
