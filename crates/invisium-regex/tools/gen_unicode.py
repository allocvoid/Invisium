"""Generate the Unicode property tables of the regex crate from data already on this PC.

    py -3.12 crates/invisium-regex/tools/gen_unicode.py

Writes src/gc_table.rs (General_Category of every code point) and src/ucd_tables.rs (the
binary properties ECMAScript lists, every Script and Script_Extensions value).

Data sources (read as data only; the crates are not dependencies of this crate):
  * the `ucd-generate` output shipped inside regex-syntax-0.8.11 in the cargo registry
    (src/unicode_tables/*.rs), Unicode 16.0.0: General_Category, Script,
    Script_Extensions, binary properties, script value aliases;
  * the baked ICU4X data in icu_properties_data-2.4.0 (Unicode 18.0.0), used only for
    Changes_When_NFKC_Casefolded, which regex-syntax does not ship. Its set is cut down to
    the code points assigned in Unicode 16.0 so every table describes the same version.

The output is deterministic: running the script twice gives byte-identical files.
"""

import glob
import os
import re
import sys

MAX = 0x10FFFF
REGISTRY = os.path.join(os.path.expanduser("~"), ".cargo", "registry", "src")
VERSION = "16.0.0"

CATEGORIES = [
    "Lu", "Ll", "Lt", "Lm", "Lo", "Mn", "Mc", "Me", "Nd", "Nl",
    "No", "Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po", "Sm", "Sc",
    "Sk", "So", "Zs", "Zl", "Zp", "Cc", "Cf", "Cs", "Co", "Cn",
]
GC_LONG = {
    "Uppercase_Letter": "Lu", "Lowercase_Letter": "Ll", "Titlecase_Letter": "Lt",
    "Modifier_Letter": "Lm", "Other_Letter": "Lo", "Nonspacing_Mark": "Mn",
    "Spacing_Mark": "Mc", "Enclosing_Mark": "Me", "Decimal_Number": "Nd",
    "Letter_Number": "Nl", "Other_Number": "No", "Connector_Punctuation": "Pc",
    "Dash_Punctuation": "Pd", "Open_Punctuation": "Ps", "Close_Punctuation": "Pe",
    "Initial_Punctuation": "Pi", "Final_Punctuation": "Pf", "Other_Punctuation": "Po",
    "Math_Symbol": "Sm", "Currency_Symbol": "Sc", "Modifier_Symbol": "Sk",
    "Other_Symbol": "So", "Space_Separator": "Zs", "Line_Separator": "Zl",
    "Paragraph_Separator": "Zp", "Control": "Cc", "Format": "Cf", "Private_Use": "Co",
    "Unassigned": "Cn",
}

# ECMAScript's table of binary Unicode properties: (canonical name, alias or None).
# Any, ASCII and Assigned are not UCD properties; props.rs computes them.
BINARY = [
    ("ASCII_Hex_Digit", "AHex"), ("Alphabetic", "Alpha"), ("Bidi_Control", "Bidi_C"),
    ("Bidi_Mirrored", "Bidi_M"), ("Case_Ignorable", "CI"), ("Cased", None),
    ("Changes_When_Casefolded", "CWCF"), ("Changes_When_Casemapped", "CWCM"),
    ("Changes_When_Lowercased", "CWL"), ("Changes_When_NFKC_Casefolded", "CWKCF"),
    ("Changes_When_Titlecased", "CWT"), ("Changes_When_Uppercased", "CWU"),
    ("Dash", None), ("Default_Ignorable_Code_Point", "DI"), ("Deprecated", "Dep"),
    ("Diacritic", "Dia"), ("Emoji", None), ("Emoji_Component", "EComp"),
    ("Emoji_Modifier", "EMod"), ("Emoji_Modifier_Base", "EBase"),
    ("Emoji_Presentation", "EPres"), ("Extended_Pictographic", "ExtPict"),
    ("Extender", "Ext"), ("Grapheme_Base", "Gr_Base"), ("Grapheme_Extend", "Gr_Ext"),
    ("Hex_Digit", "Hex"), ("IDS_Binary_Operator", "IDSB"), ("IDS_Trinary_Operator", "IDST"),
    ("ID_Continue", "IDC"), ("ID_Start", "IDS"), ("Ideographic", "Ideo"),
    ("Join_Control", "Join_C"), ("Logical_Order_Exception", "LOE"), ("Lowercase", "Lower"),
    ("Math", None), ("Noncharacter_Code_Point", "NChar"), ("Pattern_Syntax", "Pat_Syn"),
    ("Pattern_White_Space", "Pat_WS"), ("Quotation_Mark", "QMark"), ("Radical", None),
    ("Regional_Indicator", "RI"), ("Sentence_Terminal", "STerm"), ("Soft_Dotted", "SD"),
    ("Terminal_Punctuation", "Term"), ("Unified_Ideograph", "UIdeo"), ("Uppercase", "Upper"),
    ("Variation_Selector", "VS"), ("White_Space", "space"), ("XID_Continue", "XIDC"),
    ("XID_Start", "XIDS"),
]

CHAR = r"'((?:\\u\{[0-9a-fA-F]+\}|\\x[0-9a-fA-F]{2}|\\.|[^'\\]))'"
PAIR = re.compile(r"\(\s*" + CHAR + r"\s*,\s*" + CHAR + r"\s*\)")
SIMPLE = {"0": 0, "t": 9, "n": 10, "r": 13, "'": 39, '"': 34, "\\": 92}


def char_value(lit):
    if not lit.startswith("\\"):
        return ord(lit)
    if lit.startswith("\\u{"):
        return int(lit[3:-1], 16)
    if lit.startswith("\\x"):
        return int(lit[2:], 16)
    return SIMPLE[lit[1]]


def crate_dir(name):
    hits = sorted(glob.glob(os.path.join(REGISTRY, "*", name)))
    if not hits:
        sys.exit("not in the cargo registry: %s" % name)
    return hits[0]


def read_tables(path):
    """{CONST_NAME: [(lo, hi)]} and the BY_NAME list [(name, CONST_NAME)] of a ucd-generate file."""
    with open(path, encoding="utf-8") as f:
        text = f.read()
    if "Unicode version: %s." % VERSION not in text:
        sys.exit("%s is not Unicode %s" % (path, VERSION))
    tables = {}
    for m in re.finditer(r"pub const ([A-Z0-9_]+): &'static \[\(char, char\)\] =\s*&\[(.*?)\];", text, re.S):
        tables[m.group(1)] = [(char_value(a), char_value(b)) for a, b in PAIR.findall(m.group(2))]
    by_name = re.search(r"pub const BY_NAME: .*?= &\[(.*?)\];", text, re.S)
    names = re.findall(r'\("([A-Za-z0-9_]+)", ([A-Z0-9_]+)\)', by_name.group(1))
    return tables, names


def named(path):
    tables, names = read_tables(path)
    return {name: tables[const] for name, const in names}


def rust_bytes(lit):
    out = bytearray()
    i = 0
    while i < len(lit):
        c = lit[i]
        if c != "\\":
            out.append(ord(c))
            i += 1
        elif lit[i + 1] == "x":
            out.append(int(lit[i + 2:i + 4], 16))
            i += 4
        else:
            out.append(SIMPLE[lit[i + 1]])
            i += 2
    return bytes(out)


def icu_inversion_list(path):
    """The code point ranges of a baked ICU4X CodePointInversionList (3-byte little-endian)."""
    with open(path, encoding="utf-8") as f:
        text = f.read()
    m = re.search(r'from_bytes_unchecked\(b"((?:[^"\\]|\\.)*)"\)', text)
    data = rust_bytes(m.group(1))
    values = [int.from_bytes(data[i:i + 3], "little") for i in range(0, len(data), 3)]
    return [(values[i], values[i + 1] - 1) for i in range(0, len(values), 2)]


def normalize(ranges):
    out = []
    for lo, hi in sorted(ranges):
        if out and lo <= out[-1][1] + 1:
            out[-1] = (out[-1][0], max(out[-1][1], hi))
        else:
            out.append((lo, hi))
    return out


def intersect(a, b):
    out, i, j = [], 0, 0
    while i < len(a) and j < len(b):
        lo, hi = max(a[i][0], b[j][0]), min(a[i][1], b[j][1])
        if lo <= hi:
            out.append((lo, hi))
        if a[i][1] < b[j][1]:
            i += 1
        else:
            j += 1
    return out


def complement(ranges):
    out, nxt = [], 0
    for lo, hi in normalize(ranges):
        if lo > nxt:
            out.append((nxt, lo - 1))
        nxt = hi + 1
    if nxt <= MAX:
        out.append((nxt, MAX))
    return out


def gc_runs(gc):
    leaf = bytearray([CATEGORIES.index("Cn")]) * (MAX + 1)
    for cp in range(0xD800, 0xE000):
        leaf[cp] = CATEGORIES.index("Cs")
    for long, short in GC_LONG.items():
        for lo, hi in gc[long]:
            leaf[lo:hi + 1] = bytes([CATEGORIES.index(short)]) * (hi - lo + 1)
    runs, prev = [], None
    for cp in range(MAX + 1):
        if leaf[cp] != prev:
            runs.append((cp, leaf[cp]))
            prev = leaf[cp]
    return runs


HEADER = [
    "// @generated by crates/invisium-regex/tools/gen_unicode.py -- do not edit by hand.",
    "// Command: py -3.12 crates/invisium-regex/tools/gen_unicode.py",
    "// Derived from the Unicode Character Database, Copyright (c) 1991-2024 Unicode, Inc., used",
    "// under the Unicode License v3; see the NOTICE file at the repository root.",
]


def render_gc(runs):
    lines = HEADER + [
        "// Unicode version: %s for the whole table (ucd-generate tables shipped in" % VERSION,
        "// regex-syntax-0.8.11).",
        "//",
        "// General_Category of every code point. Each entry is `start << 8 | category`, where",
        "// `category` indexes CATEGORY_NAMES; a run ends where the next entry starts, and the",
        "// last run ends at U+10FFFF. Sorted by start; neighbouring entries differ in category.",
        "",
        "pub(crate) const CATEGORY_NAMES: [&str; %d] = [" % len(CATEGORIES),
    ]
    for i in range(0, len(CATEGORIES), 10):
        lines.append("    " + " ".join('"%s",' % n for n in CATEGORIES[i:i + 10]))
    lines += ["];", "", "pub(crate) static GC_TABLE: [u32; %d] = [" % len(runs)]
    for i in range(0, len(runs), 8):
        lines.append("    " + " ".join("0x%08X," % (s << 8 | c) for s, c in runs[i:i + 8]))
    lines.append("];")
    return "\n".join(lines) + "\n"


def const_lines(name, ranges):
    out = ["const %s: Ranges = &[" % name]
    cells = ["(0x%X, 0x%X)," % r for r in ranges]
    line = "   "
    for cell in cells:
        if len(line) + 1 + len(cell) > 99:
            out.append(line)
            line = "   "
        line += " " + cell
    if line.strip():
        out.append(line)
    out.append("];")
    return out


def ident(name):
    return re.sub(r"[^A-Z0-9]", "_", name.upper())


def script_codes(path):
    """{long name: four-letter codes} from the Script block of property_values.rs."""
    with open(path, encoding="utf-8") as f:
        text = f.read()
    block = re.search(r'"Script",\s*&\[(.*?)\]', text, re.S).group(1)
    codes = {}
    for alias, long in re.findall(r'\("([a-z0-9]+)", "([A-Za-z_]+)"\)', block):
        loose = long.lower().replace("_", "")
        if len(alias) == 4 and alias.isalpha() and alias != loose:
            codes.setdefault(long, []).append(alias.capitalize())
    return codes


def render_tables(binary, scripts):
    lines = HEADER + [
        "// Unicode version: %s for every Script, Script_Extensions and binary property table," % VERSION,
        "// from the ucd-generate tables shipped in regex-syntax-0.8.11 (src/unicode_tables).",
        "// Exception: Changes_When_NFKC_Casefolded comes from newer data, icu_properties_data-2.4.0",
        "// (Unicode 18.0.0), cut down to the code points assigned in Unicode %s." % VERSION,
        "",
        "pub(crate) type Ranges = &'static [(u32, u32)];",
        "",
        "/// (name, alias or \"\", ranges) for each binary property ECMAScript lists, except",
        "/// Any, ASCII and Assigned.",
        "pub(crate) static BINARY: &[(&str, &str, Ranges)] = &[",
    ]
    for name, alias, _ in binary:
        lines.append('    ("%s", "%s", %s),' % (name, alias or "", ident(name)))
    lines += ["];", "",
              "/// (long name, four-letter codes, Script ranges, Script_Extensions ranges).",
              "pub(crate) static SCRIPTS: &[(&str, &[&str], Ranges, Ranges)] = &["]
    for long, codes, _, _ in scripts:
        quoted = ", ".join('"%s"' % c for c in codes)
        lines.append('    ("%s", &[%s], SC_%s, SCX_%s),' % (long, quoted, ident(long), ident(long)))
    lines += ["];"]
    for name, _, ranges in binary:
        lines += [""] + const_lines(ident(name), ranges)
    for long, _, sc, scx in scripts:
        lines += [""] + const_lines("SC_" + ident(long), sc)
        lines += [""] + const_lines("SCX_" + ident(long), scx)
    return "\n".join(lines) + "\n"


def main():
    rs = os.path.join(crate_dir("regex-syntax-0.8.11"), "src", "unicode_tables")
    icu = os.path.join(crate_dir("icu_properties_data-2.4.0"), "data")
    gc = named(os.path.join(rs, "general_category.rs"))
    bools = named(os.path.join(rs, "property_bool.rs"))
    sc = named(os.path.join(rs, "script.rs"))
    scx = named(os.path.join(rs, "script_extension.rs"))
    codes = script_codes(os.path.join(rs, "property_values.rs"))

    assigned = complement(gc["Unassigned"])
    cwkcf = icu_inversion_list(os.path.join(icu, "property_binary_changes_when_nfkc_casefolded_v1.rs.data"))
    bools["Changes_When_NFKC_Casefolded"] = intersect(normalize(cwkcf), normalize(assigned))
    binary = []
    for name, alias in BINARY:
        if name not in bools:
            sys.exit("no data for %s" % name)
        binary.append((name, alias, normalize(bools[name])))

    known = normalize([r for ranges in sc.values() for r in ranges])
    sc["Unknown"] = complement(known)
    scx["Unknown"] = sc["Unknown"]
    codes.setdefault("Unknown", ["Zzzz"])
    sc.setdefault("Katakana_Or_Hiragana", [])
    scx.setdefault("Katakana_Or_Hiragana", [])
    scripts = []
    for long in sorted(set(sc) | set(codes)):
        if long not in sc or long not in scx:
            sys.exit("script %s has no ranges" % long)
        scripts.append((long, sorted(codes.get(long, [])), normalize(sc[long]), normalize(scx[long])))

    src = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src")
    outputs = [("gc_table.rs", render_gc(gc_runs(gc))), ("ucd_tables.rs", render_tables(binary, scripts))]
    for name, text in outputs:
        path = os.path.normpath(os.path.join(src, name))
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
        print("wrote %s" % path)
    print("%d binary properties, %d scripts" % (len(binary), len(scripts)))


if __name__ == "__main__":
    main()
