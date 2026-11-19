
// ───────────────────────────── inline style: shorthands ─────────────────────────────
// `element.style` keeps longhands, as other browsers do: a shorthand that is set is split into
// its longhands, read back from them, and written back as the shorthand in `cssText` when all
// of them are there. Shorthands with `var()` stay as written.

var SH_FOUR = {
  'margin': ['margin-top', 'margin-right', 'margin-bottom', 'margin-left'],
  'padding': ['padding-top', 'padding-right', 'padding-bottom', 'padding-left'],
  'inset': ['top', 'right', 'bottom', 'left'],
  'border-width': ['border-top-width', 'border-right-width', 'border-bottom-width', 'border-left-width'],
  'border-style': ['border-top-style', 'border-right-style', 'border-bottom-style', 'border-left-style'],
  'border-color': ['border-top-color', 'border-right-color', 'border-bottom-color', 'border-left-color'],
  'border-radius': ['border-top-left-radius', 'border-top-right-radius', 'border-bottom-right-radius', 'border-bottom-left-radius']
};
var SH_TWO = {
  'gap': ['row-gap', 'column-gap'],
  'grid-gap': ['row-gap', 'column-gap'],
  'overflow': ['overflow-x', 'overflow-y'],
  'place-items': ['align-items', 'justify-items'],
  'place-content': ['align-content', 'justify-content'],
  'place-self': ['align-self', 'justify-self'],
  'margin-inline': ['margin-inline-start', 'margin-inline-end'],
  'margin-block': ['margin-block-start', 'margin-block-end'],
  'padding-inline': ['padding-inline-start', 'padding-inline-end'],
  'padding-block': ['padding-block-start', 'padding-block-end'],
  'inset-inline': ['inset-inline-start', 'inset-inline-end'],
  'inset-block': ['inset-block-start', 'inset-block-end'],
  'grid-row': ['grid-row-start', 'grid-row-end'],
  'grid-column': ['grid-column-start', 'grid-column-end']
};
// width / style / color triples
var SH_LINE = {
  'border-top': 'border-top-', 'border-right': 'border-right-', 'border-bottom': 'border-bottom-',
  'border-left': 'border-left-', 'outline': 'outline-'
};
var BORDER_STYLES = ' none hidden solid dashed dotted double groove ridge inset outset auto ';
var WIDE = ' inherit initial unset revert revert-layer ';

function shLonghands(name) {
  if (SH_FOUR[name]) return SH_FOUR[name];
  if (SH_TWO[name]) return SH_TWO[name];
  if (SH_LINE[name]) return [SH_LINE[name] + 'width', SH_LINE[name] + 'style', SH_LINE[name] + 'color'];
  if (name === 'border') return SH_FOUR['border-width'].concat(SH_FOUR['border-style'], SH_FOUR['border-color']);
  if (name === 'flex') return ['flex-grow', 'flex-shrink', 'flex-basis'];
  if (name === 'flex-flow') return ['flex-direction', 'flex-wrap'];
  return null;
}

// Split a value on top-level whitespace (not inside parentheses or quotes).
function splitTop(v) {
  var out = [], depth = 0, quote = '', cur = '';
  for (var i = 0; i < v.length; i++) {
    var c = v[i];
    if (quote) { cur += c; if (c === '\\') { cur += v[++i] || ''; } else if (c === quote) quote = ''; continue; }
    if (c === '"' || c === "'") quote = c;
    else if (c === '(') depth++;
    else if (c === ')') { if (depth > 0) depth--; }
    if (depth === 0 && (c === ' ' || c === '\t' || c === '\n')) { if (cur) out.push(cur); cur = ''; continue; }
    cur += c;
  }
  if (cur) out.push(cur);
  return out;
}

function isLineWidth(t) {
  return /^(thin|medium|thick)$/i.test(t) || /^[-+]?(\d|\.\d)/.test(t) || /^(calc|min|max|clamp)\(/i.test(t);
}

// [[longhand, value], ...] for a shorthand, or null to keep it as written.
function shExpand(name, value) {
  var longs = shLonghands(name);
  if (!longs || /var\(|env\(/i.test(value)) return null;
  var v = value.trim(), i, out = [];
  if (WIDE.indexOf(' ' + v.toLowerCase() + ' ') >= 0) {
    for (i = 0; i < longs.length; i++) out.push([longs[i], v.toLowerCase()]);
    return out;
  }
  var p = splitTop(v);
  if (SH_FOUR[name]) {
    if (p.length < 1 || p.length > 4 || v.indexOf('/') >= 0) return null;
    var t = p[0], r = p[1] || t, b = p[2] || t, l = p[3] || r;
    return [[longs[0], t], [longs[1], r], [longs[2], b], [longs[3], l]];
  }
  if (SH_TWO[name]) {
    if (name === 'grid-row' || name === 'grid-column') {
      var halves = v.split('/');
      if (halves.length > 2) return null;
      var s0 = halves[0].trim(), e0 = halves.length > 1 ? halves[1].trim() : (/^[a-z_-][\w-]*$/i.test(s0) && s0 !== 'auto' && !/^span$/i.test(s0) ? s0 : 'auto');
      return [[longs[0], s0], [longs[1], e0]];
    }
    if (p.length < 1 || p.length > 2) return null;
    return [[longs[0], p[0]], [longs[1], p[1] || p[0]]];
  }
  if (SH_LINE[name] || name === 'border') {
    var w = 'initial', st = 'initial', col = 'initial';
    for (i = 0; i < p.length; i++) {
      if (BORDER_STYLES.indexOf(' ' + p[i].toLowerCase() + ' ') >= 0) st = p[i];
      else if (isLineWidth(p[i])) w = p[i];
      else col = p[i];
    }
    if (p.length > 3 || !p.length) return null;
    if (name !== 'border') return [[longs[0], w], [longs[1], st], [longs[2], col]];
    for (i = 0; i < 4; i++) out.push([longs[i], w]);
    for (i = 4; i < 8; i++) out.push([longs[i], st]);
    for (i = 8; i < 12; i++) out.push([longs[i], col]);
    return out;
  }
  if (name === 'flex') {
    var low = v.toLowerCase();
    if (low === 'none') return [[longs[0], '0'], [longs[1], '0'], [longs[2], 'auto']];
    if (low === 'auto') return [[longs[0], '1'], [longs[1], '1'], [longs[2], 'auto']];
    var nums = [], basis = null;
    for (i = 0; i < p.length; i++) {
      if (/^[+]?(\d+\.?\d*|\.\d+)(e[+-]?\d+)?$/i.test(p[i]) && nums.length < 2 && basis === null) nums.push(p[i]);
      else if (basis === null) basis = p[i];
      else return null;
    }
    if (!nums.length && basis === null) return null;
    return [[longs[0], nums[0] || '1'], [longs[1], nums[1] || '1'], [longs[2], basis === null ? '0%' : basis]];
  }
  if (name === 'flex-flow') {
    var dir = 'initial', wrap = 'initial';
    for (i = 0; i < p.length; i++) {
      if (/^(row|row-reverse|column|column-reverse)$/i.test(p[i])) dir = p[i];
      else if (/^(nowrap|wrap|wrap-reverse)$/i.test(p[i])) wrap = p[i];
      else return null;
    }
    return [[longs[0], dir], [longs[1], wrap]];
  }
  return null;
}

// The shorthand's value from its longhands ({name: [value, important]}), or '' if any is
// missing or their priorities differ.
function shCompose(name, map) {
  var longs = shLonghands(name), vals = [], imp = null, i;
  if (!longs) return '';
  for (i = 0; i < longs.length; i++) {
    var d = map[longs[i]];
    if (!d) return '';
    if (imp === null) imp = d[1]; else if (imp !== d[1]) return '';
    vals.push(d[0]);
  }
  var same = true;
  for (i = 1; i < vals.length; i++) if (vals[i] !== vals[0]) same = false;
  if (same && WIDE.indexOf(' ' + vals[0] + ' ') >= 0) return vals[0];
  if (SH_FOUR[name]) {
    var t = vals[0], r = vals[1], b = vals[2], l = vals[3];
    if (l === r) return b === t ? (r === t ? t : t + ' ' + r) : t + ' ' + r + ' ' + b;
    return t + ' ' + r + ' ' + b + ' ' + l;
  }
  if (name === 'grid-row' || name === 'grid-column') return vals[1] === 'auto' || vals[1] === vals[0] ? vals[0] : vals[0] + ' / ' + vals[1];
  if (SH_TWO[name]) return vals[0] === vals[1] ? vals[0] : vals[0] + ' ' + vals[1];
  if (name === 'border') {
    for (i = 0; i < 4; i++) {
      if (vals[i] !== vals[0] || vals[4 + i] !== vals[4] || vals[8 + i] !== vals[8]) return '';
    }
    vals = [vals[0], vals[4], vals[8]];
  }
  if (name === 'flex') return vals.join(' ');
  var kept = [];
  for (i = 0; i < vals.length; i++) if (vals[i] !== 'initial') kept.push(vals[i]);
  return kept.length ? kept.join(' ') : 'initial';
}

// Validate and split one declaration into what the block stores.
// A property the engine does not parse is kept only when other browsers know its name.
var KNOWN_CSS = null;
var CSS_EXTRA = ('user-select -webkit-user-select -moz-user-select touch-action clip-path -webkit-clip-path ' +
  'text-shadow resize appearance -moz-appearance scroll-behavior scroll-snap-type scroll-snap-align ' +
  'scroll-margin scroll-padding overscroll-behavior overscroll-behavior-x overscroll-behavior-y ' +
  'backface-visibility -webkit-backface-visibility perspective perspective-origin transform-style ' +
  'transform-box writing-mode text-orientation hyphens -webkit-hyphens text-rendering image-rendering ' +
  'font-feature-settings font-variation-settings font-kerning font-variant-ligatures font-variant-caps ' +
  'font-display text-size-adjust -webkit-text-size-adjust -webkit-font-smoothing -moz-osx-font-smoothing ' +
  'text-decoration-thickness text-underline-offset text-underline-position content-visibility ' +
  'contain-intrinsic-size scrollbar-width scrollbar-color scrollbar-gutter line-break orphans widows ' +
  'break-before break-after break-inside page-break-before page-break-after page-break-inside ' +
  'column-width column-rule-color column-rule-style column-rule-width column-span column-fill ' +
  'empty-cells caption-side quotes counter-reset counter-increment counter-set list-style-position ' +
  'list-style-image object-position shape-outside mask-size mask-position mask-repeat -webkit-mask-size ' +
  'pointer-events inset-area anchor-name position-anchor field-sizing interpolate-size ' +
  '-webkit-text-stroke -webkit-text-stroke-width -webkit-text-stroke-color -webkit-box-pack -webkit-box-align ' +
  '-webkit-box-flex -webkit-box-direction -webkit-print-color-adjust print-color-adjust color-scheme ' +
  'forced-color-adjust mask-type mask-mode mask-clip mask-origin mask-composite').split(' ');
function knownCss(name) {
  if (!KNOWN_CSS) {
    KNOWN_CSS = Object.create(null);
    var lists = [CSS_PROPS, CSS_LOGICAL, COMPUTED_NAMES, CSS_EXTRA];
    for (var i = 0; i < lists.length; i++) for (var j = 0; j < lists[i].length; j++) KNOWN_CSS[lists[i][j]] = true;
  }
  return KNOWN_CSS[name] === true;
}

function styleNormalize(name, value, important, out) {
  if (name.slice(0, 2) !== '--') {
    var ok = n.cssValid(name, value);
    if (ok === 0 || (ok === 2 && !knownCss(name))) return;
  }
  var parts = shExpand(name, value);
  if (!parts) { out.push([name, value, important]); return; }
  for (var i = 0; i < parts.length; i++) out.push([parts[i][0], parts[i][1], important]);
}

// Groups tried when writing `cssText`, largest first.
var SH_ORDER = ['border', 'margin', 'padding', 'inset', 'border-width', 'border-style', 'border-color',
  'border-top', 'border-right', 'border-bottom', 'border-left', 'border-radius', 'outline', 'gap', 'overflow',
  'flex', 'flex-flow', 'place-items', 'place-content', 'place-self', 'margin-inline', 'margin-block',
  'padding-inline', 'padding-block', 'inset-inline', 'inset-block', 'grid-row', 'grid-column'];

function serializeDecls(list) {
  var map = {}, used = {}, s = '', i, j, k;
  for (i = 0; i < list.length; i++) map[list[i][0]] = [list[i][1], list[i][2]];
  function emit(name, value, imp) { s += (s ? ' ' : '') + name + ': ' + value + (imp ? ' !important' : '') + ';'; }
  for (i = 0; i < list.length; i++) {
    var name = list[i][0];
    if (used[name]) continue;
    var done = false;
    for (j = 0; j < SH_ORDER.length && !done; j++) {
      var longs = shLonghands(SH_ORDER[j]);
      if (longs.indexOf(name) < 0) continue;
      var free = true;
      for (k = 0; k < longs.length; k++) if (used[longs[k]]) free = false;
      var v = free ? shCompose(SH_ORDER[j], map) : '';
      if (v) {
        for (k = 0; k < longs.length; k++) used[longs[k]] = true;
        emit(SH_ORDER[j], v, list[i][2]);
        done = true;
      }
    }
    if (!done) { used[name] = true; emit(name, list[i][1], list[i][2]); }
  }
  return s;
}
