// ───────────────────────────── XPath ─────────────────────────────
// document.evaluate, XPathEvaluator, XPathExpression and XPathResult (DOM standard, XPath
// 1.0). The expression is parsed and evaluated by the engine (natives_xpath.rs, xpath.rs);
// here are the namespace resolver, the result types and their conversions.

var XPathResult = (function () {
  var TYPES = ['ANY_TYPE', 'NUMBER_TYPE', 'STRING_TYPE', 'BOOLEAN_TYPE', 'UNORDERED_NODE_ITERATOR_TYPE',
    'ORDERED_NODE_ITERATOR_TYPE', 'UNORDERED_NODE_SNAPSHOT_TYPE', 'ORDERED_NODE_SNAPSHOT_TYPE',
    'ANY_UNORDERED_NODE_TYPE', 'FIRST_ORDERED_NODE_TYPE'];
  class XPathResult {
    constructor() { throw new TypeError('Illegal constructor'); }
    get resultType() { return this._type; }
    get numberValue() { this._want([1], 'numberValue'); return this._val; }
    get stringValue() { this._want([2], 'stringValue'); return this._val; }
    get booleanValue() { this._want([3], 'booleanValue'); return this._val; }
    get singleNodeValue() { this._want([8, 9], 'singleNodeValue'); return this._nodes.length ? this._nodes[0] : null; }
    get snapshotLength() { this._want([6, 7], 'snapshotLength'); return this._nodes.length; }
    // an iterator is invalid once the document changed (a node inserted or removed)
    get invalidIteratorState() { return (this._type === 4 || this._type === 5) && n.xpathTreeGen() !== this._gen; }
    iterateNext() {
      this._want([4, 5], 'iterateNext');
      if (n.xpathTreeGen() !== this._gen) throw new DOMException('The document has mutated since the result was returned.', 'InvalidStateError');
      return this._at < this._nodes.length ? this._nodes[this._at++] : null;
    }
    snapshotItem(i) {
      this._want([6, 7], 'snapshotItem');
      i = Number(i);
      return i >= 0 && i < this._nodes.length && Math.floor(i) === i ? this._nodes[i] : null;
    }
  }
  hide(XPathResult.prototype, '_want', function (types, what) {
    if (types.indexOf(this._type) < 0) throw new TypeError("Failed to read '" + what + "' from 'XPathResult': The result type is not one that has it.");
  });
  for (var i = 0; i < TYPES.length; i++) {
    defineProp(XPathResult, TYPES[i], { value: i, enumerable: true });
    defineProp(XPathResult.prototype, TYPES[i], { value: i, enumerable: true });
  }
  return XPathResult;
})();

function xpathResult(type, val, nodes) {
  var r = Object.create(XPathResult.prototype);
  hide(r, '_type', type);
  hide(r, '_val', val);
  hide(r, '_nodes', nodes || []);
  hide(r, '_at', 0);
  hide(r, '_gen', n.xpathTreeGen());
  return r;
}

// The namespace URIs of the prefixes an expression uses: [prefix, uri, ...].
function xpathNamespaces(src, prefixes, resolver) {
  var flat = [];
  for (var i = 0; i < prefixes.length; i++) {
    var p = prefixes[i], uri = null;
    if (typeof resolver === 'function') uri = resolver(p);
    else if (resolver !== null && resolver !== undefined && typeof resolver.lookupNamespaceURI === 'function') uri = resolver.lookupNamespaceURI(p);
    if (uri === null || uri === undefined || uri === '') {
      throw new DOMException("The string '" + src + "' contains unresolvable namespaces.", 'NamespaceError');
    }
    flat.push(p, String(uri));
  }
  return flat;
}

class XPathExpression {
  constructor() { throw new TypeError('Illegal constructor'); }
  evaluate(contextNode, type, result) {
    type = type === undefined ? 0 : Number(type) >>> 0;
    if (type > 9) throw new DOMException('The result type is not supported.', 'NotSupportedError');
    var ctx = contextNode, attr = null;
    if (!(ctx instanceof Node)) {
      // an attribute node (the engine's Attr objects are plain records of their element)
      if (ctx !== null && typeof ctx === 'object' && ctx.ownerElement instanceof Element && typeof ctx.name === 'string') {
        attr = ctx.name; ctx = ctx.ownerElement;
      } else {
        throw new TypeError("Failed to execute 'evaluate' on 'XPathExpression': parameter 1 is not of type 'Node'.");
      }
    }
    // (a number, string or boolean asked for is converted by the engine, as XPath converts)
    var r = n.xpathEval(this._src, ctx, this._ns, attr, type);
    var kind = r[0], val = r[1];
    if (kind === -1) throw new DOMException("The string '" + this._src + "' is not a valid XPath expression.", 'SyntaxError');
    if (kind === -3) throw new DOMException(String(val), 'NamespaceError');
    if (kind === -2 || kind === -4) throw new TypeError("Failed to execute 'evaluate': " + val);
    if (kind !== 3) {
      if (type >= 4) throw new TypeError("Failed to execute 'evaluate': the result is not a node-set and cannot be converted to the requested type.");
      return xpathResult(type === 0 ? kind + 1 : type, val, null);
    }
    var nodes = [];
    for (var i = 0; i < val.length; i++) {
      var it = val[i];
      if (Array.isArray(it)) nodes.push(attrNode(it[0], it[1], n.getAttr(it[0], it[1]) || ''));
      else nodes.push(it);
    }
    if (type === 0) type = 4;
    if (type < 4) throw new TypeError("Failed to execute 'evaluate': the result cannot be converted to the requested type.");
    if ((type === 8 || type === 9) && nodes.length > 1) nodes = [nodes[0]];
    return xpathResult(type, null, nodes);
  }
}

function xpathCreate(expression, resolver) {
  var src = String(expression);
  var check = n.xpathCheck(src);
  if (typeof check === 'string') throw new DOMException("The string '" + src + "' is not a valid XPath expression.", 'SyntaxError');
  var e = Object.create(XPathExpression.prototype);
  hide(e, '_src', src);
  hide(e, '_ns', xpathNamespaces(src, check, resolver));
  return e;
}

var XPATH_METHODS = {
  createExpression: function (expression, resolver) { return xpathCreate(expression, resolver); },
  createNSResolver: function (node) { return node; },
  evaluate: function (expression, contextNode, resolver, type, result) {
    return xpathCreate(expression, resolver).evaluate(contextNode, type, result);
  }
};

class XPathEvaluator {}
methods(XPathEvaluator.prototype, XPATH_METHODS);
methods(Document.prototype, XPATH_METHODS);
methods(InertDocument.prototype, XPATH_METHODS);
