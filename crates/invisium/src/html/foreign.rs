//! Foreign content (inline SVG and MathML): the standard's name-adjustment tables, the HTML
//! tags that break out of foreign content, and the integration points.
//!
//! Element and attribute names are stored lower-case inside the engine (so style, selectors,
//! layout and the SVG rasteriser, which all compare lower-case or case-insensitively, keep
//! working with either spelling); the standard's mixed-case spellings are applied wherever a
//! name leaves the engine: `tagName` / `localName` / `nodeName`, attribute names, and
//! serialisation.

use crate::atom::{a, Atom};
use crate::dom::{Document, NodeId, NS_HTML, NS_MATHML, NS_OTHER, NS_SVG};

/// SVG element names whose standard spelling is not lower-case (the standard's table).
static SVG_TAGS: &[(&str, &str)] = &[
    ("altglyph", "altGlyph"), ("altglyphdef", "altGlyphDef"), ("altglyphitem", "altGlyphItem"),
    ("animatecolor", "animateColor"), ("animatemotion", "animateMotion"), ("animatetransform", "animateTransform"),
    ("clippath", "clipPath"), ("feblend", "feBlend"), ("fecolormatrix", "feColorMatrix"),
    ("fecomponenttransfer", "feComponentTransfer"), ("fecomposite", "feComposite"),
    ("feconvolvematrix", "feConvolveMatrix"), ("fediffuselighting", "feDiffuseLighting"),
    ("fedisplacementmap", "feDisplacementMap"), ("fedistantlight", "feDistantLight"),
    ("fedropshadow", "feDropShadow"), ("feflood", "feFlood"), ("fefunca", "feFuncA"), ("fefuncb", "feFuncB"),
    ("fefuncg", "feFuncG"), ("fefuncr", "feFuncR"), ("fegaussianblur", "feGaussianBlur"), ("feimage", "feImage"),
    ("femerge", "feMerge"), ("femergenode", "feMergeNode"), ("femorphology", "feMorphology"), ("feoffset", "feOffset"),
    ("fepointlight", "fePointLight"), ("fespecularlighting", "feSpecularLighting"), ("fespotlight", "feSpotLight"),
    ("fetile", "feTile"), ("feturbulence", "feTurbulence"), ("foreignobject", "foreignObject"),
    ("glyphref", "glyphRef"), ("lineargradient", "linearGradient"), ("radialgradient", "radialGradient"),
    ("textpath", "textPath"),
];

/// SVG attribute names whose standard spelling is not lower-case (the standard's table).
static SVG_ATTRS: &[(&str, &str)] = &[
    ("attributename", "attributeName"), ("attributetype", "attributeType"), ("basefrequency", "baseFrequency"),
    ("baseprofile", "baseProfile"), ("calcmode", "calcMode"), ("clippathunits", "clipPathUnits"),
    ("diffuseconstant", "diffuseConstant"), ("edgemode", "edgeMode"), ("filterunits", "filterUnits"),
    ("glyphref", "glyphRef"), ("gradienttransform", "gradientTransform"), ("gradientunits", "gradientUnits"),
    ("kernelmatrix", "kernelMatrix"), ("kernelunitlength", "kernelUnitLength"), ("keypoints", "keyPoints"),
    ("keysplines", "keySplines"), ("keytimes", "keyTimes"), ("lengthadjust", "lengthAdjust"),
    ("limitingconeangle", "limitingConeAngle"), ("markerheight", "markerHeight"), ("markerunits", "markerUnits"),
    ("markerwidth", "markerWidth"), ("maskcontentunits", "maskContentUnits"), ("maskunits", "maskUnits"),
    ("numoctaves", "numOctaves"), ("pathlength", "pathLength"), ("patterncontentunits", "patternContentUnits"),
    ("patterntransform", "patternTransform"), ("patternunits", "patternUnits"), ("pointsatx", "pointsAtX"),
    ("pointsaty", "pointsAtY"), ("pointsatz", "pointsAtZ"), ("preservealpha", "preserveAlpha"),
    ("preserveaspectratio", "preserveAspectRatio"), ("primitiveunits", "primitiveUnits"), ("refx", "refX"),
    ("refy", "refY"), ("repeatcount", "repeatCount"), ("repeatdur", "repeatDur"),
    ("requiredextensions", "requiredExtensions"), ("requiredfeatures", "requiredFeatures"),
    ("specularconstant", "specularConstant"), ("specularexponent", "specularExponent"),
    ("spreadmethod", "spreadMethod"), ("startoffset", "startOffset"), ("stddeviation", "stdDeviation"),
    ("stitchtiles", "stitchTiles"), ("surfacescale", "surfaceScale"), ("systemlanguage", "systemLanguage"),
    ("tablevalues", "tableValues"), ("targetx", "targetX"), ("targety", "targetY"), ("textlength", "textLength"),
    ("viewbox", "viewBox"), ("viewtarget", "viewTarget"), ("xchannelselector", "xChannelSelector"),
    ("ychannelselector", "yChannelSelector"), ("zoomandpan", "zoomAndPan"),
];

fn find(table: &'static [(&'static str, &'static str)], lower: &str) -> Option<&'static str> {
    table.iter().find(|(l, _)| *l == lower).map(|(_, s)| *s)
}

/// The name an element of namespace `ns` with stored (lower-case) tag `tag` shows to scripts
/// and in markup (`localName`).
pub fn element_name(ns: u8, tag: &str) -> &str {
    match ns {
        NS_SVG => find(SVG_TAGS, tag).unwrap_or(tag),
        // `/name`: see dom/names.rs
        NS_OTHER => tag.strip_prefix('/').unwrap_or(tag),
        _ => tag,
    }
}

/// The name an attribute shows on an element of namespace `ns`.
pub fn attr_name(ns: u8, name: &str) -> &str {
    match ns {
        NS_SVG => find(SVG_ATTRS, name).unwrap_or(name),
        NS_MATHML if name == "definitionurl" => "definitionURL",
        _ => name,
    }
}

/// The standard's "adjust foreign attributes" table: for an attribute stored as `name` on an
/// SVG / MathML element, its (namespace prefix, local name). The namespace is the prefix's
/// (`xlink`, `xml`, `xmlns`); `xmlns` itself has no prefix and the XMLNS namespace.
pub fn foreign_attr(name: &str) -> Option<(Option<&'static str>, &str)> {
    match name {
        "xlink:actuate" | "xlink:arcrole" | "xlink:href" | "xlink:role" | "xlink:show" | "xlink:title" | "xlink:type" => {
            Some((Some("xlink"), &name[6..]))
        }
        "xml:lang" | "xml:space" => Some((Some("xml"), &name[4..])),
        "xmlns:xlink" => Some((Some("xmlns"), "xlink")),
        "xmlns" => Some((None, "xmlns")),
        _ => None,
    }
}

/// The namespace URI of `ns`.
pub fn ns_uri(ns: u8) -> &'static str {
    match ns {
        NS_SVG => "http://www.w3.org/2000/svg",
        NS_MATHML => "http://www.w3.org/1998/Math/MathML",
        _ => "http://www.w3.org/1999/xhtml",
    }
}

/// The namespace for a URI (`createElementNS`); no URI or an unknown one is `NS_OTHER`.
pub fn ns_of_uri(uri: Option<&str>) -> u8 {
    match uri {
        Some("http://www.w3.org/1999/xhtml") => NS_HTML,
        Some("http://www.w3.org/2000/svg") => NS_SVG,
        Some("http://www.w3.org/1998/Math/MathML") => NS_MATHML,
        _ => NS_OTHER,
    }
}

/// HTML start tags that end foreign content (a `<p>` inside `<svg>` closes the `<svg>`).
pub fn breaks_out(name: Atom, attrs: &[(Atom, String)]) -> bool {
    match name.as_str() {
        "b" | "big" | "blockquote" | "body" | "br" | "center" | "code" | "dd" | "div" | "dl" | "dt" | "em" | "embed"
        | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "head" | "hr" | "i" | "img" | "li" | "listing" | "menu" | "meta"
        | "nobr" | "ol" | "p" | "pre" | "ruby" | "s" | "small" | "span" | "strong" | "strike" | "sub" | "sup"
        | "table" | "tt" | "u" | "ul" | "var" => true,
        "font" => attrs.iter().any(|(n, _)| matches!(n.as_str(), "color" | "face" | "size")),
        _ => false,
    }
}

/// MathML text integration points: `mi`, `mo`, `mn`, `ms`, `mtext`.
pub fn is_mathml_text_ip(doc: &Document, n: NodeId) -> bool {
    doc.element(n).map_or(false, |e| e.ns == NS_MATHML && matches!(e.tag.as_str(), "mi" | "mo" | "mn" | "ms" | "mtext"))
}

/// HTML integration points: SVG `foreignObject`, `desc`, `title`, and MathML `annotation-xml`
/// whose encoding is HTML.
pub fn is_html_ip(doc: &Document, n: NodeId) -> bool {
    let Some(e) = doc.element(n) else { return false };
    match e.ns {
        NS_SVG => matches!(e.tag.as_str(), "foreignobject" | "desc" | "title"),
        NS_MATHML => {
            e.tag.as_str() == "annotation-xml"
                && e.attr(Atom::new("encoding")).map_or(false, |v| v.eq_ignore_ascii_case("text/html") || v.eq_ignore_ascii_case("application/xhtml+xml"))
        }
        _ => false,
    }
}

/// Foreign elements that bound "has an element in scope" like `<td>` does.
pub fn is_scope_boundary(doc: &Document, n: NodeId) -> bool {
    let Some(e) = doc.element(n) else { return false };
    match e.ns {
        NS_SVG => matches!(e.tag.as_str(), "foreignobject" | "desc" | "title"),
        NS_MATHML => matches!(e.tag.as_str(), "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml"),
        _ => false,
    }
}

/// `svg` / `math` start the foreign namespaces from HTML content.
pub fn ns_for_root(name: Atom) -> u8 {
    if name == a::SVG {
        NS_SVG
    } else {
        NS_MATHML
    }
}
