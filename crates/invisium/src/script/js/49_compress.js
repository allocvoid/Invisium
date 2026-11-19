// ───────────────────── compression streams and digests ─────────────────────
// CompressionStream / DecompressionStream ("deflate", "deflate-raw", "gzip") and
// crypto.subtle.digest (SHA-1, SHA-256, SHA-384, SHA-512); the work is native
// (natives_compress.rs). Both streams give out their output as input arrives: compression
// writes each chunk's stored blocks at once; decompression decodes what has come so far
// (again from the start each time the input has doubled, so the work stays proportional to
// the input) and checks the whole stream when the writable side closes.

// Most compressed input one DecompressionStream takes (decoding it takes well under a second).
var CODEC_MAX_INPUT = 16 * 1024 * 1024;
function codecBytes(chunk, what) {
  if (chunk instanceof ArrayBuffer) return new Uint8Array(chunk);
  if (ArrayBuffer.isView(chunk)) return new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength);
  throw new TypeError("Failed to execute '" + what + "': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
}
function codecJoin(parts, total) {
  var all = new Uint8Array(total), at = 0;
  for (var i = 0; i < parts.length; i++) { all.set(parts[i], at); at += parts[i].byteLength; }
  return all;
}
function codecStream(self, format, back, name) {
  format = String(format);
  if (format !== 'deflate' && format !== 'deflate-raw' && format !== 'gzip') {
    throw new TypeError("Failed to construct '" + name + "': Unsupported compression format: '" + format + "'");
  }
  var transformer;
  if (!back) {
    var first = true, sum = 0, written = 0;
    var part = function (c, bytes) {
      var r = n.compressPart(format, bytes, first, sum, written);
      first = false; sum = r[1];
      if (r[0].byteLength) c.enqueue(new Uint8Array(r[0]));
    };
    transformer = {
      transform: function (chunk, c) {
        var b = codecBytes(chunk, 'write');
        written = (written + b.byteLength) % 4294967296;
        if (b.byteLength) part(c, b);
      },
      flush: function (c) { part(c, null); }
    };
  } else {
    var parts = [], total = 0, tried = 0, given = 0;
    // the output past what was given out already
    var give = function (c, out) {
      if (out.byteLength > given) { c.enqueue(new Uint8Array(out.slice(given))); given = out.byteLength; }
    };
    transformer = {
      transform: function (chunk, c) {
        var b = codecBytes(chunk, 'write');
        total += b.byteLength;
        if (total > CODEC_MAX_INPUT) throw new RangeError('Too much data for one ' + name + '.');
        if (!b.byteLength) return;
        parts.push(b.slice());
        if (total < 2 * tried) return;
        var all = codecJoin(parts, total);
        parts = [all]; tried = total;
        var out = n.decompressPart(format, all);
        if (out === null) throw new TypeError('The compressed data was not valid.');
        give(c, out);
      },
      flush: function (c) {
        var all = codecJoin(parts, total);
        parts = [];
        var out = n.compressBytes(format, all, true);
        if (out === null) throw new TypeError('The compressed data was not valid.');
        give(c, out);
      }
    };
  }
  hide(self, '_ts', new TransformStream(transformer));
}
class CompressionStream {
  constructor(format) { codecStream(this, format, false, 'CompressionStream'); }
  get readable() { return this._ts.readable; }
  get writable() { return this._ts.writable; }
}
class DecompressionStream {
  constructor(format) { codecStream(this, format, true, 'DecompressionStream'); }
  get readable() { return this._ts.readable; }
  get writable() { return this._ts.writable; }
}

if (!crypto.subtle) {
  crypto.subtle = {
    digest: function (algorithm, data) {
      try {
        var name = typeof algorithm === 'string' ? algorithm : (algorithm && algorithm.name);
        var bytes = codecBytes(data, 'digest');
        var out = n.digestBytes(String(name), bytes);
        if (out === null) return Promise.reject(new DOMException('Algorithm: Unrecognized name', 'NotSupportedError'));
        return Promise.resolve(out);
      } catch (e) {
        return Promise.reject(e);
      }
    }
  };
}
