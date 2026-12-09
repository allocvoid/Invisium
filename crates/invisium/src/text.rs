//! Fonts and text measurement.
//!
//! Privacy: the engine never enumerates installed fonts. Pages can only ever reach a fixed
//! allowlist of fonts that ship with the operating system (plus fonts bundled with the browser),
//! so "which fonts are installed" is not observable.
//!
//! Memory: font files are memory-mapped (file-backed pages, not private RAM) and loaded lazily,
//! the first time a face is actually needed.
//!
//! Threads: every face lives in one process-wide table (see `Table`), so a `FaceId` names the
//! same face on every thread and each font's bytes exist once in the process. A `FontSystem`
//! (one per thread that lays text out) keeps family lookup, web fonts' scopes and its caches to
//! itself; only face identity and bytes are shared.

use crate::atom::Atom;
use ab_glyph::{Font, FontRef, FontVec, Glyph, GlyphId, OutlinedGlyph, PxScale, VariableFont};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

pub type FaceId = u16;
pub use invisium_draw::{FontId, FontMetrics};

/// One shaped glyph in the layout tree (8 bytes). The same type the renderer consumes, so the
/// layout tree's glyph buffer is handed to the GPU layer without copying.
pub use invisium_draw::Glyph as LGlyph;
pub use invisium_draw::GlyphBitmap as RasterGlyph;

#[derive(Clone, Copy, Debug)]
pub struct GlyphInfo {
    pub face: FaceId,
    pub id: u16,
    /// Advance as a fraction of the em.
    pub adv: f32,
}

/// A face's font data: borrowed for the process lifetime (system and bundled fonts), owned (web
/// fonts, freed with their page), or a tombstone left behind when a web font was dropped.
enum FontKind {
    Borrowed(FontRef<'static>),
    Owned(FontVec),
    Dropped,
}

impl FontKind {
    fn glyph_id(&self, ch: char) -> GlyphId {
        match self {
            FontKind::Borrowed(f) => f.glyph_id(ch),
            FontKind::Owned(f) => f.glyph_id(ch),
            FontKind::Dropped => GlyphId(0),
        }
    }

    fn h_advance_unscaled(&self, g: GlyphId) -> f32 {
        match self {
            FontKind::Borrowed(f) => f.h_advance_unscaled(g),
            FontKind::Owned(f) => f.h_advance_unscaled(g),
            FontKind::Dropped => 0.0,
        }
    }

    fn outline_glyph(&self, g: Glyph) -> Option<OutlinedGlyph> {
        match self {
            FontKind::Borrowed(f) => f.outline_glyph(g),
            FontKind::Owned(f) => f.outline_glyph(g),
            FontKind::Dropped => None,
        }
    }

    fn data(&self) -> &[u8] {
        match self {
            FontKind::Owned(f) => f.as_slice(),
            _ => &[],
        }
    }
}

/// (upem, ascent, descent, line gap, x-height, height) of a font.
fn measure_font<F: Font>(font: &F) -> (f32, f32, f32, f32, f32, f32) {
    let upem = font.units_per_em().unwrap_or(1000.0);
    let height = font.height_unscaled();
    // x-height estimated from the 'x' glyph bounds
    let x_height = {
        let g = font.glyph_id('x').with_scale(PxScale::from(height));
        font.outline_glyph(g).map(|o| -o.px_bounds().min.y).unwrap_or(upem * 0.5)
    };
    (upem, font.ascent_unscaled(), -font.descent_unscaled(), font.line_gap_unscaled(), x_height, height)
}

const MAX_WEB_INPUT: usize = 16 << 20;
const MAX_WEB_DECODED: usize = 64 << 20;
/// Web font bytes one font system (one tab) may hold.
const MAX_WEB_TOTAL: usize = 256 << 20;
const MAX_WEB_FACES_PER_SCOPE: usize = 64;
/// Distinct web faces one font system may hold at a time (a few scopes' worth: a page and its
/// frames; variable fonts' instances count too).
pub const MAX_LIVE_WEB_FACES: usize = MAX_WEB_FACES_PER_SCOPE * 4;
/// Web font bytes the whole process may hold; a new font over it fails, old ones stay.
pub const MAX_WEB_PROCESS: usize = 512 << 20;
/// Tables one WOFF2 file may list (real fonts have a few dozen).
const MAX_WOFF2_TABLES: u16 = 512;

/// What a WOFF2 file's own header and table directory promise, read before the decoder runs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Woff2Plan {
    /// Where the brotli stream lies in the file (header offset 20, totalCompressedSize).
    stream: std::ops::Range<usize>,
    /// Bytes the stream must expand to: the sum of the tables' stored lengths. Read by the
    /// tests only for now: a capped decompression that checks it needs a brotli reader this
    /// crate cannot reach without a new dependency line.
    #[allow(dead_code)]
    decoded: u64,
}

/// Read and bound a WOFF2 file's header and table directory, the way the decoder crate reads
/// them (it sizes its buffer by `decoded` before decompressing). None if the file is malformed,
/// a collection (`ttcf`, which the crate reads through another directory), or promises more
/// than `MAX_WEB_DECODED`. Never panics, whatever the input.
fn woff2_precheck(data: &[u8]) -> Option<Woff2Plan> {
    let u16_at = |o: usize| data.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let u32_at = |o: usize| data.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if !data.starts_with(b"wOF2") || data.len() < 48 {
        return None;
    }
    let flavor = data.get(4..8)?;
    if flavor != [0, 1, 0, 0] && flavor != b"OTTO" && flavor != b"true" {
        return None;
    }
    let num_tables = u16_at(12)?;
    let total_sfnt = u32_at(16)? as u64;
    let compressed = u32_at(20)? as usize;
    if num_tables == 0 || num_tables > MAX_WOFF2_TABLES || total_sfnt > MAX_WEB_DECODED as u64 || compressed == 0 {
        return None;
    }
    // UIntBase128 as the crate reads it: at most 5 bytes, no leading zero byte, no overflow
    fn base128(data: &[u8], pos: &mut usize) -> Option<u32> {
        let mut acc = 0u32;
        for i in 0..5 {
            let b = *data.get(*pos)?;
            *pos += 1;
            if (i == 0 && b == 0x80) || acc >> 25 != 0 {
                return None;
            }
            acc = (acc << 7) | (b & 0x7f) as u32;
            if b & 0x80 == 0 {
                return Some(acc);
            }
        }
        None
    }
    let (mut pos, mut stored, mut original) = (48usize, 0u64, 0u64);
    for _ in 0..num_tables {
        let flags = *data.get(pos)?;
        pos += 1;
        let tag: [u8; 4] = match flags & 0x3f {
            0x3f => {
                let t = data.get(pos..pos + 4)?;
                pos += 4;
                [t[0], t[1], t[2], t[3]]
            }
            10 => *b"glyf",
            11 => *b"loca",
            _ => [0; 4],
        };
        let orig = base128(data, &mut pos)? as u64;
        // glyf and loca: version 3 is the null transform; every other table: version 0
        let transformed = if &tag == b"glyf" || &tag == b"loca" { flags & 0xc0 != 0xc0 } else { flags & 0xc0 != 0 };
        let len = if transformed { base128(data, &mut pos)? as u64 } else { orig };
        stored += len;
        original += orig;
        if stored > MAX_WEB_DECODED as u64 || original > MAX_WEB_DECODED as u64 {
            return None;
        }
    }
    let end = pos.checked_add(compressed)?;
    if end > data.len() {
        return None;
    }
    Some(Woff2Plan { stream: pos..end, decoded: stored })
}
/// Slots a font system's faces may keep retired and not yet reclaimed by the window: a page
/// that cycles frames with web fonts faster than the window reclaims fails its own new fonts,
/// not other tabs'.
pub const MAX_UNRECLAIMED_PER_SYSTEM: usize = 4096;

/// One `@font-face` registered by a page.
struct WebFont {
    scope: u32,
    /// Lower-case CSS family name.
    family: String,
    weight: (u16, u16),
    italic: bool,
    ranges: Rc<[(u32, u32)]>,
    variable: bool,
    /// Face holding the data; for a variable font also the instance at its weight in `instances`.
    base: FaceId,
    /// Variable fonts: (quantised weight, face) instances.
    instances: Vec<(u16, FaceId)>,
}

fn in_ranges(ranges: &[(u32, u32)], ch: char) -> bool {
    let c = ch as u32;
    ranges.is_empty() || ranges.iter().any(|&(a, b)| a <= c && c <= b)
}

struct Face {
    font: FontKind,
    /// Bytes of owned (web font) data this face holds.
    bytes: usize,
    /// The font has a `wght` axis.
    variable: bool,
    upem: f32,
    ascent: f32,
    descent: f32,
    line_gap: f32,
    x_height: f32,
    /// ab_glyph scales by ascent-descent height; this converts an em size to that scale.
    height_ratio: f32,
}

impl Face {
    fn new(font: FontKind, bytes: usize, m: (f32, f32, f32, f32, f32, f32)) -> Face {
        let (upem, ascent, descent, line_gap, x_height, height) = m;
        Face { font, bytes, variable: false, upem, ascent, descent, line_gap, x_height, height_ratio: height / upem }
    }
}

/// What is left of a web font whose page went away: draws nothing, measures nothing.
fn tombstone() -> &'static Arc<Face> {
    static TOMB: OnceLock<Arc<Face>> = OnceLock::new();
    TOMB.get_or_init(|| Arc::new(Face::new(FontKind::Dropped, 0, (1.0, 0.0, 0.0, 0.0, 0.0, 0.0))))
}

/// Identity of a web face's data: two process-keyed hashes of the bytes, their length, and the
/// `wght` instance (0 for a font without that axis). Identical bytes share one face while alive.
type WebKey = (u64, u64, usize, u16);

fn web_key(data: &[u8], wght: u16) -> WebKey {
    use std::hash::BuildHasher;
    static KEYS: OnceLock<(std::collections::hash_map::RandomState, std::collections::hash_map::RandomState)> = OnceLock::new();
    let (a, b) = KEYS.get_or_init(Default::default);
    (a.hash_one(data), b.hash_one(data), data.len(), wght)
}

/// What a slot of the table is used for.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Use {
    /// A system or bundled face: loaded once, never given up.
    Shared,
    /// A web face and the number of font systems' web fonts holding it.
    Web(u32),
    /// A web face nobody holds any more: its bytes are gone, the slot is not reused until the
    /// window has reclaimed it (see `FontSystem::reclaim_faces`).
    Retired,
    Free,
}

struct Slot {
    face: Arc<Face>,
    use_: Use,
    /// Changes whenever the slot is retired or reused, so a reclaim asked for an earlier
    /// retirement never frees a later one.
    gen: u32,
    /// The font system that loaded it (its retired slots count against its budget).
    owner: u32,
    key: Option<WebKey>,
}

/// Every face the process has loaded, shared by all font systems: `FaceId` is the index here.
///
/// System and bundled faces stay for the life of the process. A web face lives while a font
/// system holds it; then it is retired (its bytes freed, the slot draws nothing) and its id is
/// only given out again after the window reclaimed it: the window's renderer caches glyph
/// bitmaps by face id, and the window's frames name faces by id, so it reclaims an id only once
/// no frame it shows or may still receive names it and it has emptied its glyph cache (the
/// hand-shake: `FontSystem::retired_faces`, then `reclaim_faces`). Bounded at `u16::MAX` slots;
/// a face that does not fit is refused (a web font then falls back to the system fonts).
struct Table {
    slots: Vec<Slot>,
    /// Reclaimed slots, ready to be used again.
    free: Vec<FaceId>,
    /// Live web faces by their data, so identical bytes share one face.
    by_web: HashMap<WebKey, FaceId>,
    /// System and bundled faces by (file or bundled key, weight variation), loaded once.
    by_key: HashMap<(String, u16), Option<FaceId>>,
    files: HashMap<String, Option<&'static [u8]>>,
    /// Bundled fonts decoded once: (family, hash and length of the data given) -> TrueType.
    bundled: HashMap<(String, u64, usize), &'static [u8]>,
    fonts_dir: std::path::PathBuf,
    mapped_bytes: usize,
    /// Web font faces still held, and their bytes.
    web_faces: usize,
    web_bytes: usize,
    /// Retired slots waiting for the window, in all and by the font system that loaded them.
    retired: Vec<FaceId>,
    unreclaimed: HashMap<u32, usize>,
    reclaimed: u64,
}

/// Retired slots (kept outside the lock: the window checks it every frame).
static RETIRED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn table() -> &'static RwLock<Table> {
    static TABLE: OnceLock<RwLock<Table>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let windir = std::env::var("WINDIR").or_else(|_| std::env::var("SystemRoot")).unwrap_or_else(|_| "C:\\Windows".into());
        RwLock::new(Table {
            slots: Vec::new(),
            free: Vec::new(),
            by_web: HashMap::new(),
            by_key: HashMap::new(),
            files: HashMap::new(),
            bundled: HashMap::new(),
            fonts_dir: std::path::Path::new(&windir).join("Fonts"),
            mapped_bytes: 0,
            web_faces: 0,
            web_bytes: 0,
            retired: Vec::new(),
            unreclaimed: HashMap::new(),
            reclaimed: 0,
        })
    })
}

// A thread that panicked while holding the table cannot have left it half-changed in a way
// that matters (every change keeps the slots, the free list and the maps consistent before it
// can fail), so a poisoned lock is used as is.
fn read_table() -> RwLockReadGuard<'static, Table> {
    table().read().unwrap_or_else(|e| e.into_inner())
}

fn write_table() -> RwLockWriteGuard<'static, Table> {
    table().write().unwrap_or_else(|e| e.into_inner())
}

impl Table {
    fn file(&mut self, name: &str) -> Option<&'static [u8]> {
        if let Some(d) = self.files.get(name) {
            return *d;
        }
        let path = self.fonts_dir.join(name);
        let data: Option<&'static [u8]> = std::fs::File::open(&path).ok().and_then(|f| {
            // SAFETY: system font files are not modified while the browser runs; the mapping is
            // read-only and lives for the rest of the process.
            let map = unsafe { memmap2::Mmap::map(&f).ok()? };
            let leaked: &'static memmap2::Mmap = Box::leak(Box::new(map));
            Some(&leaked[..])
        });
        if let Some(d) = data {
            self.mapped_bytes += d.len();
        }
        self.files.insert(name.to_string(), data);
        data
    }

    /// Put `face` into a reclaimed slot, or a new one.
    fn push(&mut self, face: Face, use_: Use, owner: u32, key: Option<WebKey>) -> Option<FaceId> {
        let face = Arc::new(face);
        if let Some(id) = self.free.pop() {
            let s = &mut self.slots[id as usize];
            *s = Slot { face, use_, gen: s.gen.wrapping_add(1), owner, key };
            return Some(id);
        }
        if self.slots.len() >= u16::MAX as usize {
            return None;
        }
        self.slots.push(Slot { face, use_, gen: 0, owner, key });
        Some((self.slots.len() - 1) as FaceId)
    }

    fn add_borrowed(&mut self, data: &'static [u8], wght: Option<f32>) -> Option<FaceId> {
        let mut font = FontRef::try_from_slice_and_index(data, 0).ok()?;
        if let Some(w) = wght {
            font.set_variation(b"wght", w);
        }
        let m = measure_font(&font);
        self.push(Face::new(FontKind::Borrowed(font), 0, m), Use::Shared, 0, None)
    }

    /// One more holder of live web face `id`.
    fn hold(&mut self, id: FaceId) -> Option<Arc<Face>> {
        let s = self.slots.get_mut(id as usize)?;
        match &mut s.use_ {
            Use::Web(n) => {
                *n += 1;
                Some(s.face.clone())
            }
            _ => None,
        }
    }

    /// A holder of web face `id` lets go; the last one retires it.
    fn let_go(&mut self, id: FaceId) {
        let Some(s) = self.slots.get_mut(id as usize) else { return };
        let Use::Web(n) = &mut s.use_ else { return };
        *n = n.saturating_sub(1);
        if *n > 0 {
            return;
        }
        let bytes = s.face.bytes;
        let owner = s.owner;
        if let Some(k) = s.key.take() {
            if self.by_web.get(&k) == Some(&id) {
                self.by_web.remove(&k);
            }
        }
        s.use_ = Use::Retired;
        s.gen = s.gen.wrapping_add(1);
        // the bytes go with the last `Arc` (a renderer may be drawing from it right now)
        s.face = tombstone().clone();
        self.web_faces = self.web_faces.saturating_sub(1);
        self.web_bytes = self.web_bytes.saturating_sub(bytes);
        self.retired.push(id);
        *self.unreclaimed.entry(owner).or_insert(0) += 1;
        RETIRED.store(self.retired.len(), std::sync::atomic::Ordering::SeqCst);
    }
}

/// A system or bundled face, loaded by the first font system that needs it.
fn shared_face(key: (String, u16), make: impl FnOnce(&mut Table) -> Option<FaceId>) -> Option<FaceId> {
    if let Some(f) = read_table().by_key.get(&key) {
        return *f;
    }
    let mut t = write_table();
    if let Some(f) = t.by_key.get(&key) {
        return *f;
    }
    let f = make(&mut t);
    t.by_key.insert(key, f);
    f
}

/// Figures of the process-wide face table.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FaceStats {
    /// Slots in use (at most `u16::MAX`), of which web fonts still in use and retired ones
    /// waiting to be reclaimed.
    pub faces: usize,
    pub web_faces: usize,
    pub dropped: usize,
    /// Slots reclaimed and free to be used again, and reclaimed since the start.
    pub free: usize,
    pub reclaimed: u64,
    /// Bytes of web font data held, and of font files mapped.
    pub web_bytes: usize,
    pub mapped_bytes: usize,
}

/// Retired face slots at one moment (`FontSystem::retired_faces`): what the window checks its
/// frames against before it gives them back (`FontSystem::reclaim_faces`).
#[derive(Clone, Default)]
pub struct RetiredFaces {
    ids: Vec<(FaceId, u32)>,
    bits: Vec<u64>,
}

impl RetiredFaces {
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn contains(&self, face: FaceId) -> bool {
        self.bits.get(face as usize / 64).is_some_and(|w| w & (1u64 << (face % 64)) != 0)
    }

    /// Some glyph of `glyphs` is drawn with one of these faces.
    pub fn named_by(&self, glyphs: &[LGlyph]) -> bool {
        !self.ids.is_empty() && glyphs.iter().any(|g| self.contains(g.face))
    }
}

#[derive(Clone, Copy)]
struct Files {
    regular: &'static str,
    bold: &'static str,
    italic: &'static str,
    bold_italic: &'static str,
    light: &'static str,
    semibold: &'static str,
}

const fn fam(regular: &'static str, bold: &'static str, italic: &'static str, bold_italic: &'static str) -> Files {
    Files { regular, bold, italic, bold_italic, light: "", semibold: "" }
}

/// Fonts that ship with every supported Windows release. This list is the complete set of
/// system fonts the engine will ever open.
static SYSTEM_FAMILIES: &[(&str, Files)] = &[
    (
        "segoe ui",
        Files {
            regular: "segoeui.ttf",
            bold: "segoeuib.ttf",
            italic: "segoeuii.ttf",
            bold_italic: "segoeuiz.ttf",
            light: "segoeuil.ttf",
            semibold: "seguisb.ttf",
        },
    ),
    ("arial", fam("arial.ttf", "arialbd.ttf", "ariali.ttf", "arialbi.ttf")),
    ("times new roman", fam("times.ttf", "timesbd.ttf", "timesi.ttf", "timesbi.ttf")),
    ("georgia", fam("georgia.ttf", "georgiab.ttf", "georgiai.ttf", "georgiaz.ttf")),
    ("verdana", fam("verdana.ttf", "verdanab.ttf", "verdanai.ttf", "verdanaz.ttf")),
    ("tahoma", fam("tahoma.ttf", "tahomabd.ttf", "tahoma.ttf", "tahomabd.ttf")),
    ("trebuchet ms", fam("trebuc.ttf", "trebucbd.ttf", "trebucit.ttf", "trebucbi.ttf")),
    ("courier new", fam("cour.ttf", "courbd.ttf", "couri.ttf", "courbi.ttf")),
    ("consolas", fam("consola.ttf", "consolab.ttf", "consolai.ttf", "consolaz.ttf")),
    ("comic sans ms", fam("comic.ttf", "comicbd.ttf", "comici.ttf", "comicz.ttf")),
    ("impact", fam("impact.ttf", "impact.ttf", "impact.ttf", "impact.ttf")),
    ("calibri", fam("calibri.ttf", "calibrib.ttf", "calibrii.ttf", "calibriz.ttf")),
    ("segoe ui symbol", fam("seguisym.ttf", "seguisym.ttf", "seguisym.ttf", "seguisym.ttf")),
    ("segoe ui emoji", fam("seguiemj.ttf", "seguiemj.ttf", "seguiemj.ttf", "seguiemj.ttf")),
    ("segoe mdl2 assets", fam("segmdl2.ttf", "segmdl2.ttf", "segmdl2.ttf", "segmdl2.ttf")),
    ("microsoft yahei", fam("msyh.ttc", "msyhbd.ttc", "msyh.ttc", "msyhbd.ttc")),
    ("yu gothic", fam("YuGothR.ttc", "YuGothB.ttc", "YuGothR.ttc", "YuGothB.ttc")),
    ("malgun gothic", fam("malgun.ttf", "malgunbd.ttf", "malgun.ttf", "malgunbd.ttf")),
    ("nirmala ui", fam("Nirmala.ttf", "NirmalaB.ttf", "Nirmala.ttf", "NirmalaB.ttf")),
    ("leelawadee ui", fam("LeelawUI.ttf", "LeelaUIb.ttf", "LeelawUI.ttf", "LeelaUIb.ttf")),
    ("microsoft sans serif", fam("micross.ttf", "micross.ttf", "micross.ttf", "micross.ttf")),
    ("ebrima", fam("ebrima.ttf", "ebrimabd.ttf", "ebrima.ttf", "ebrimabd.ttf")),
    ("gadugi", fam("gadugi.ttf", "gadugib.ttf", "gadugi.ttf", "gadugib.ttf")),
    ("segoe ui historic", fam("seguihis.ttf", "seguihis.ttf", "seguihis.ttf", "seguihis.ttf")),
];

/// CSS family names (lower-case) mapped to an available family.
fn alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "sans-serif" | "helvetica" | "helvetica neue" | "arial" | "liberation sans" | "nimbus sans" => "arial",
        "serif" | "times" | "times new roman" | "liberation serif" | "nimbus roman" => "times new roman",
        "monospace" | "ui-monospace" | "consolas" => "consolas",
        "courier" | "courier new" | "liberation mono" => "courier new",
        "system-ui" | "ui-sans-serif" | "segoe ui" | "segoe ui variable" | "segoe ui variable text"
        | "segoe ui variable display" | "-apple-system-fallback" => "segoe ui",
        "ui-serif" | "georgia" => "georgia",
        "verdana" => "verdana",
        "tahoma" | "ui-rounded" => "tahoma",
        "trebuchet ms" | "trebuchet" => "trebuchet ms",
        "cursive" | "comic sans ms" | "comic sans" => "comic sans ms",
        "fantasy" | "impact" => "impact",
        "calibri" => "calibri",
        "segoe ui symbol" => "segoe ui symbol",
        "segoe ui emoji" | "emoji" | "apple color emoji" | "noto color emoji" => "segoe ui emoji",
        "segoe mdl2 assets" => "segoe mdl2 assets",
        "microsoft yahei" | "microsoft yahei ui" => "microsoft yahei",
        "yu gothic" | "yu gothic ui" | "meiryo" => "yu gothic",
        "malgun gothic" => "malgun gothic",
        _ => return None,
    })
}

/// Tried in order when the chosen font has no glyph for a character.
static FALLBACKS: &[&str] = &[
    "segoe ui",
    "segoe ui symbol",
    "segoe ui emoji",
    "microsoft yahei",
    "malgun gothic",
    "yu gothic",
    "nirmala ui",
    "leelawadee ui",
    "microsoft sans serif",
    "ebrima",
    "gadugi",
    "segoe ui historic",
];

struct Stack {
    primary: FaceId,
    bold: bool,
    cache: HashMap<char, GlyphInfo>,
    /// Scope the stack was resolved in (0 unless that scope had web fonts).
    scope: u32,
    /// Web faces of the chosen family with their `unicode-range`s, in registration order.
    web: Vec<(FaceId, Rc<[(u32, u32)]>)>,
}

/// A font bundled with the application (variable fonts get one face per weight on demand).
struct Bundled {
    data: &'static [u8],
    variable: bool,
}

pub struct FontSystem {
    /// The faces this font system uses, by `FaceId` (a copy of the table's `Arc`s, so using
    /// one takes no lock).
    faces: Vec<Option<Arc<Face>>>,
    /// (file or bundled key, weight variation) -> face: a cache of the table's `by_key`
    face_by_key: HashMap<(String, u16), Option<FaceId>>,
    bundled: HashMap<Atom, Bundled>,
    stacks: Vec<Stack>,
    /// (scope, family list hash, weight, italic) -> stack
    stack_by_key: HashMap<(u32, u64, u16, bool), FontId>,
    fallback_cache: HashMap<(char, bool), Option<(FaceId, u16, f32)>>,
    /// Page whose web fonts `resolve` sees (0 = none).
    scope: u32,
    web: Vec<WebFont>,
    web_count: HashMap<u32, usize>,
    /// Bytes of the distinct web faces held.
    web_bytes: usize,
    /// Web faces held, and by how many of this system's web fonts (each holds the table's
    /// slot once).
    held: HashMap<FaceId, u32>,
    /// Number of this font system (the owner of the faces it loads).
    uid: u32,
}

fn zero_width(ch: char) -> bool {
    matches!(
        ch,
        '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{feff}' | '\u{ad}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}'
    )
}

impl Default for FontSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl FontSystem {
    pub fn new() -> FontSystem {
        FontSystem {
            faces: Vec::new(),
            face_by_key: HashMap::new(),
            bundled: HashMap::new(),
            stacks: Vec::new(),
            stack_by_key: HashMap::new(),
            fallback_cache: HashMap::new(),
            scope: 0,
            web: Vec::new(),
            web_count: HashMap::new(),
            web_bytes: 0,
            held: HashMap::new(),
            uid: {
                static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
        }
    }

    /// Register a font shipped with the application under a CSS family name. Accepts TTF/OTF or
    /// WOFF2 data. Returns false if the data cannot be decoded. The same data registered by
    /// several font systems (one per thread) is decoded and held once in the process.
    pub fn register_bundled(&mut self, family: &str, data: &[u8]) -> bool {
        use std::hash::{Hash, Hasher};
        let family = family.to_ascii_lowercase();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        data.hash(&mut h);
        let key = (family.clone(), h.finish(), data.len());
        let known = read_table().bundled.get(&key).copied();
        let leaked: &'static [u8] = match known {
            Some(d) => d,
            None => {
                let ttf: Vec<u8> = if data.starts_with(b"wOF2") {
                    let mut input: &[u8] = data;
                    match woff2_patched::convert_woff2_to_ttf(&mut input) {
                        Ok(v) => v,
                        Err(_) => return false,
                    }
                } else {
                    data.to_vec()
                };
                if FontRef::try_from_slice(&ttf).is_err() {
                    return false;
                }
                let mut t = write_table();
                if let Some(d) = t.bundled.get(&key).copied() {
                    d
                } else {
                    let d: &'static [u8] = Box::leak(ttf.into_boxed_slice());
                    t.bundled.insert(key, d);
                    d
                }
            }
        };
        let Ok(font) = FontRef::try_from_slice(leaked) else { return false };
        let variable = font.variations().iter().any(|v| &v.tag == b"wght");
        self.bundled.insert(Atom::new(&family), Bundled { data: leaked, variable });
        self.stack_by_key.clear();
        true
    }

    /// The face `id` as this font system sees it (a dropped or unknown face draws nothing).
    fn face(&self, id: FaceId) -> &Face {
        match self.faces.get(id as usize) {
            Some(Some(f)) => f,
            _ => tombstone(),
        }
    }

    /// Start using table face `id` here (a system or bundled face).
    fn adopt(&mut self, id: FaceId) -> FaceId {
        let i = id as usize;
        if self.faces.len() <= i {
            self.faces.resize(i + 1, None);
        }
        if self.faces[i].is_none() {
            self.faces[i] = read_table().slots.get(i).map(|s| s.face.clone());
        }
        id
    }

    /// One more of this system's web fonts holds `id`, whose face is `face`.
    fn hold_here(&mut self, id: FaceId, face: Arc<Face>) {
        let n = self.held.entry(id).or_insert(0);
        *n += 1;
        if *n == 1 {
            self.web_bytes += face.bytes;
            let i = id as usize;
            if self.faces.len() <= i {
                self.faces.resize(i + 1, None);
            }
            self.faces[i] = Some(face);
        }
    }

    /// One of this system's web fonts lets go of `id` (its last one forgets the face here, and
    /// the last holder in the process retires it).
    fn let_go(&mut self, id: FaceId) {
        let Some(n) = self.held.get_mut(&id) else { return };
        *n -= 1;
        if *n == 0 {
            self.held.remove(&id);
            if let Some(slot) = self.faces.get_mut(id as usize) {
                if let Some(f) = slot.take() {
                    self.web_bytes = self.web_bytes.saturating_sub(f.bytes);
                }
            }
        }
        write_table().let_go(id);
    }

    /// A system or bundled face (shared by every font system), adopted here.
    fn keyed_face(&mut self, key: (String, u16), make: impl FnOnce(&mut Table) -> Option<FaceId>) -> Option<FaceId> {
        if let Some(f) = self.face_by_key.get(&key) {
            return *f;
        }
        let face = shared_face(key.clone(), make).map(|id| self.adopt(id));
        self.face_by_key.insert(key, face);
        face
    }

    /// A live web face with exactly these bytes at weight `wght`, if the process has one.
    fn same_web_face(t: &Table, ttf: &[u8], wght: u16) -> Option<FaceId> {
        [web_key(ttf, 0), web_key(ttf, wght)].into_iter().find_map(|k| {
            let id = *t.by_web.get(&k)?;
            let s = t.slots.get(id as usize)?;
            (matches!(s.use_, Use::Web(_)) && s.face.font.data() == ttf && (k.3 == 0) != s.face.variable).then_some(id)
        })
    }

    /// Add an owned web font face, instanced at `wght` if it is a variable font; counts its
    /// bytes. Identical bytes already loaded in the process are shared, not loaded again.
    /// Returns the face and whether the font has a `wght` axis. Refused over the limits: this
    /// system's bytes (`MAX_WEB_TOTAL`) and live faces (`MAX_LIVE_WEB_FACES`), its retired
    /// slots not yet reclaimed (`MAX_UNRECLAIMED_PER_SYSTEM`), the process's bytes
    /// (`MAX_WEB_PROCESS`), the table's size.
    fn add_owned_face(&mut self, ttf: Vec<u8>, wght: u16) -> Option<(FaceId, bool)> {
        let shared = |t: &mut Table, fs: &mut FontSystem, ttf: &[u8]| -> Option<(FaceId, bool)> {
            let id = Self::same_web_face(t, ttf, wght)?;
            let face = t.hold(id)?;
            let variable = face.variable;
            fs.hold_here(id, face);
            Some((id, variable))
        };
        if Self::same_web_face(&read_table(), &ttf, wght).is_some() {
            if let Some(r) = shared(&mut write_table(), self, &ttf) {
                return Some(r);
            }
        }
        let len = ttf.len();
        let over = |t: &Table, fs: &FontSystem| {
            t.web_bytes + len > MAX_WEB_PROCESS || t.unreclaimed.get(&fs.uid).copied().unwrap_or(0) >= MAX_UNRECLAIMED_PER_SYSTEM
        };
        if self.web_bytes + len > MAX_WEB_TOTAL || self.held.len() >= MAX_LIVE_WEB_FACES || over(&read_table(), self) {
            return None;
        }
        // hostile bytes are parsed outside the lock
        let key_data = (web_key(&ttf, 0), web_key(&ttf, wght));
        let mut font = FontVec::try_from_vec(ttf).ok()?;
        let variable = font.variations().iter().any(|v| &v.tag == b"wght");
        if variable {
            font.set_variation(b"wght", wght as f32);
        }
        let m = measure_font(&font);
        if !(m.0.is_finite() && m.0 > 0.0) {
            return None;
        }
        let bytes = font.as_slice().len();
        let key = if variable { key_data.1 } else { key_data.0 };
        let mut t = write_table();
        // another thread may have loaded the same bytes meanwhile
        if let Some(r) = shared(&mut t, self, font.as_slice()) {
            return Some(r);
        }
        if over(&t, self) {
            return None;
        }
        let mut face = Face::new(FontKind::Owned(font), bytes, m);
        face.variable = variable;
        let id = t.push(face, Use::Web(1), self.uid, Some(key))?;
        t.by_web.insert(key, id);
        t.web_faces += 1;
        t.web_bytes += bytes;
        let face = t.slots[id as usize].face.clone();
        drop(t);
        self.hold_here(id, face);
        Some((id, variable))
    }

    fn system_face(&mut self, file: &str) -> Option<FaceId> {
        if file.is_empty() {
            return None;
        }
        self.keyed_face((file.to_string(), 0u16), |t| t.file(file).and_then(|d| t.add_borrowed(d, None)))
    }

    fn family_face(&mut self, family: &str, weight: u16, italic: bool) -> Option<FaceId> {
        let (_, files) = SYSTEM_FAMILIES.iter().find(|(n, _)| *n == family)?;
        let bold = weight >= 650 || (weight >= 550 && files.semibold.is_empty());
        let file = if italic {
            if bold {
                files.bold_italic
            } else {
                files.italic
            }
        } else if bold {
            files.bold
        } else if weight >= 550 && !files.semibold.is_empty() {
            files.semibold
        } else if weight < 350 && !files.light.is_empty() {
            files.light
        } else {
            files.regular
        };
        self.system_face(file).or_else(|| self.system_face(files.regular))
    }

    fn bundled_face(&mut self, family: Atom, weight: u16) -> Option<FaceId> {
        let (data, variable) = {
            let b = self.bundled.get(&family)?;
            (b.data, b.variable)
        };
        let w = if variable { (weight / 50) * 50 } else { 0 };
        // keyed by the data (decoded once per process), not the name it was registered under
        let key = (format!("bundled:{:p}:{}", data.as_ptr(), data.len()), w);
        self.keyed_face(key, |t| t.add_borrowed(data, if variable { Some(w as f32) } else { None }))
    }

    /// Fonts resolved from now on are looked up for this page. 0 = no page (browser UI).
    pub fn set_scope(&mut self, scope: u32) {
        self.scope = scope;
    }

    /// The page fonts are looked up for now (`set_scope`).
    pub fn scope(&self) -> u32 {
        self.scope
    }

    /// Register a web font for `scope` under a CSS family name (case-insensitive).
    /// `weight` is the inclusive range the face covers (a single weight is (w, w)); `ranges`
    /// are the `unicode-range` code point ranges it is meant for (empty = all). `data` is the
    /// file as downloaded: TrueType/OpenType, or WOFF2. Returns false if it cannot be used.
    pub fn add_web_font(&mut self, scope: u32, family: &str, weight: (u16, u16), italic: bool, ranges: &[(u32, u32)], data: &[u8]) -> bool {
        let family = family.trim().to_ascii_lowercase();
        if scope == 0 || family.is_empty() || data.len() > MAX_WEB_INPUT || data.starts_with(b"wOFF") {
            return false;
        }
        if self.web_count.get(&scope).copied().unwrap_or(0) >= MAX_WEB_FACES_PER_SCOPE {
            return false;
        }
        let ttf: Vec<u8> = if data.starts_with(b"wOF2") {
            // the file's own header and table directory must promise a small result first
            let Some(plan) = woff2_precheck(data) else { return false };
            let decoded = std::panic::catch_unwind(|| {
                let mut input: &[u8] = &data[..plan.stream.end];
                woff2_patched::convert_woff2_to_ttf(&mut input).ok()
            });
            match decoded {
                Ok(Some(v)) => v,
                _ => return false,
            }
        } else {
            data.to_vec()
        };
        if ttf.len() > MAX_WEB_DECODED || self.web_bytes + ttf.len() > MAX_WEB_TOTAL {
            return false;
        }
        let (a, b) = (weight.0.clamp(1, 1000), weight.1.clamp(1, 1000));
        let weight = (a.min(b), a.max(b));
        let q = Self::web_weight(weight, 400);
        let Some((base, variable)) = self.add_owned_face(ttf, q) else { return false };
        let instances = if variable { vec![(q, base)] } else { Vec::new() };
        self.web.push(WebFont { scope, family, weight, italic, ranges: Rc::from(ranges), variable, base, instances });
        *self.web_count.entry(scope).or_insert(0) += 1;
        self.stack_by_key.retain(|k, _| k.0 != scope);
        true
    }

    /// True if `scope` has at least one usable web font for this family name.
    pub fn has_web_family(&self, scope: u32, family: &str) -> bool {
        let family = family.trim();
        scope != 0 && self.web.iter().any(|w| w.scope == scope && w.family.eq_ignore_ascii_case(family))
    }

    /// Forget every web font of `scope` and free its data (a face another scope or font
    /// system still holds stays; the last holder retires it).
    pub fn drop_scope(&mut self, scope: u32) {
        if scope == 0 {
            return;
        }
        let (gone, kept): (Vec<WebFont>, Vec<WebFont>) = std::mem::take(&mut self.web).into_iter().partition(|w| w.scope == scope);
        self.web = kept;
        for w in gone {
            for id in std::iter::once(w.base).chain(w.instances.iter().map(|i| i.1)) {
                self.let_go(id);
            }
        }
        self.web_count.remove(&scope);
        self.stack_by_key.retain(|k, _| k.0 != scope);
        if self.stacks.iter().any(|s| s.scope == scope) {
            // a stale font id of the scope measures and draws with a system face from now on
            // (its web faces' ids may name other faces once the window reclaimed them)
            let plain = self.family_face("times new roman", 400, false).or_else(|| self.family_face("segoe ui", 400, false));
            for s in self.stacks.iter_mut().filter(|s| s.scope == scope) {
                s.web.clear();
                s.cache.clear();
                if let Some(p) = plain {
                    s.primary = p;
                }
            }
        }
    }

    /// Every web font of every scope goes (the font system ends: a page thread that finished
    /// or crashed).
    fn drop_all_scopes(&mut self) {
        let scopes: Vec<u32> = self.web_count.keys().copied().collect();
        for s in scopes {
            self.drop_scope(s);
        }
        // (faces held without a scope cannot exist; this keeps the table right regardless)
        for (id, n) in std::mem::take(&mut self.held) {
            let mut t = write_table();
            for _ in 0..n {
                t.let_go(id);
            }
        }
    }

    /// Retired web face slots right now. The window takes this before it drains the pages'
    /// messages, then checks its frames against it (see `reclaim_faces`).
    pub fn retired_faces() -> RetiredFaces {
        let t = read_table();
        let mut r = RetiredFaces { ids: Vec::with_capacity(t.retired.len()), bits: Vec::new() };
        for &id in &t.retired {
            let gen = t.slots.get(id as usize).map_or(0, |s| s.gen);
            r.ids.push((id, gen));
            let w = id as usize / 64;
            if r.bits.len() <= w {
                r.bits.resize(w + 1, 0);
            }
            r.bits[w] |= 1u64 << (id % 64);
        }
        r
    }

    /// Number of retired slots (cheap: no lock).
    pub fn retired_count() -> usize {
        RETIRED.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The window's half of the hand-shake: it has emptied its renderer's glyph cache, and no
    /// frame it shows or may still receive names these faces, so their ids may name other
    /// faces from now on. Slots retired again after `retired` was taken are kept. Returns the
    /// number of slots freed.
    pub fn reclaim_faces(retired: &RetiredFaces) -> usize {
        if retired.is_empty() {
            return 0;
        }
        let mut t = write_table();
        let mut n = 0;
        for &(id, gen) in &retired.ids {
            let Some(s) = t.slots.get_mut(id as usize) else { continue };
            if s.use_ != Use::Retired || s.gen != gen {
                continue;
            }
            s.use_ = Use::Free;
            let owner = s.owner;
            t.free.push(id);
            if let Some(c) = t.unreclaimed.get_mut(&owner) {
                *c = c.saturating_sub(1);
                if *c == 0 {
                    t.unreclaimed.remove(&owner);
                }
            }
            n += 1;
        }
        if n > 0 {
            let Table { retired, slots, .. } = &mut *t;
            retired.retain(|id| slots.get(*id as usize).is_some_and(|s| s.use_ == Use::Retired));
            t.reclaimed += n as u64;
            RETIRED.store(t.retired.len(), std::sync::atomic::Ordering::SeqCst);
        }
        n
    }

    /// Bytes of web font data currently held (all scopes).
    pub fn web_font_bytes(&self) -> usize {
        self.web_bytes
    }

    /// Requested weight clamped into a face's range, quantised to 50.
    fn web_weight(range: (u16, u16), weight: u16) -> u16 {
        let w = weight.clamp(range.0, range.1);
        ((w / 50) * 50).clamp(range.0, range.1)
    }

    /// Faces of a web family in `scope` for this style, with their ranges; empty if none.
    fn web_faces(&mut self, scope: u32, family: &str, weight: u16, italic: bool) -> Vec<(FaceId, Rc<[(u32, u32)]>)> {
        let all: Vec<usize> = (0..self.web.len()).filter(|&i| self.web[i].scope == scope && self.web[i].family.eq_ignore_ascii_case(family)).collect();
        if all.is_empty() {
            return Vec::new();
        }
        let styled: Vec<usize> = all.iter().copied().filter(|&i| self.web[i].italic == italic).collect();
        let pool = if styled.is_empty() { all } else { styled };
        let dist = |r: (u16, u16)| if weight < r.0 { r.0 - weight } else { weight.saturating_sub(r.1) };
        let best = pool.iter().map(|&i| dist(self.web[i].weight)).min().unwrap_or(0);
        let chosen: Vec<usize> = pool.into_iter().filter(|&i| dist(self.web[i].weight) == best).collect();
        let mut out = Vec::new();
        for i in chosen {
            let face = self.web_instance(i, weight);
            out.push((face, self.web[i].ranges.clone()));
        }
        out
    }

    /// The face of web font `i` to use at `weight` (variable fonts get one instance per weight).
    fn web_instance(&mut self, i: usize, weight: u16) -> FaceId {
        let w = &self.web[i];
        if !w.variable {
            return w.base;
        }
        let q = Self::web_weight(w.weight, weight);
        if let Some(&(_, f)) = w.instances.iter().find(|(iw, _)| *iw == q) {
            return f;
        }
        let base = w.base;
        let data = self.face(base).font.data().to_vec();
        match self.add_owned_face(data, q) {
            Some((f, _)) => {
                self.web[i].instances.push((q, f));
                f
            }
            None => base,
        }
    }

    /// Resolve a CSS font-family list to a font.
    pub fn resolve(&mut self, families: &Rc<[Atom]>, weight: u16, italic: bool) -> FontId {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for f in families.iter() {
            f.0.hash(&mut h);
        }
        // pages without web fonts share the scope-0 stacks
        let scope = if self.scope != 0 && self.web_count.contains_key(&self.scope) { self.scope } else { 0 };
        let key = (scope, h.finish(), weight, italic);
        if let Some(&id) = self.stack_by_key.get(&key) {
            return id;
        }
        let mut primary: Option<FaceId> = None;
        let mut web = Vec::new();
        for f in families.iter() {
            if scope != 0 {
                web = self.web_faces(scope, f.as_str(), weight, italic);
                if !web.is_empty() {
                    let a = web.iter().find(|(_, r)| in_ranges(r, 'a')).unwrap_or(&web[0]);
                    primary = Some(a.0);
                    break;
                }
            }
            if self.bundled.contains_key(f) {
                primary = self.bundled_face(*f, weight);
            } else if let Some(sys) = alias(f.as_str()) {
                primary = self.family_face(sys, weight, italic);
            }
            if primary.is_some() {
                break;
            }
        }
        let primary = primary
            .or_else(|| self.family_face("times new roman", weight, italic))
            .or_else(|| self.family_face("segoe ui", weight, italic))
            .or_else(|| self.family_face("arial", weight, italic))
            .or_else(|| self.faces.iter().position(Option::is_some).map(|i| i as FaceId))
            .expect("no usable system font found");
        self.stacks.push(Stack { primary, bold: weight >= 600, cache: HashMap::new(), scope, web });
        let id = (self.stacks.len() - 1) as FontId;
        self.stack_by_key.insert(key, id);
        id
    }

    /// Convenience: resolve by a single family name.
    pub fn resolve_name(&mut self, family: &str, weight: u16, italic: bool) -> FontId {
        let list: Rc<[Atom]> = Rc::from(vec![Atom::new(&family.to_ascii_lowercase())]);
        self.resolve(&list, weight, italic)
    }

    pub fn metrics(&self, font: FontId, size: f32) -> FontMetrics {
        // a font this system never resolved (a canvas's default before any `font` was set, or
        // an id from elsewhere) has no metrics: nothing is measured or drawn with it
        let Some(stack) = self.stacks.get(font as usize) else { return FontMetrics { ascent: 0.0, descent: 0.0, line_gap: 0.0, x_height: 0.0 } };
        let f = self.face(stack.primary);
        let k = size / f.upem;
        FontMetrics { ascent: f.ascent * k, descent: f.descent * k, line_gap: f.line_gap * k, x_height: f.x_height * k }
    }

    fn fallback(&mut self, ch: char, bold: bool) -> Option<(FaceId, u16, f32)> {
        if let Some(r) = self.fallback_cache.get(&(ch, bold)) {
            return *r;
        }
        let mut found = None;
        for fam in FALLBACKS {
            if let Some(face) = self.family_face(fam, if bold { 700 } else { 400 }, false) {
                let f = self.face(face);
                let gid = f.font.glyph_id(ch);
                if gid.0 != 0 {
                    found = Some((face, gid.0, f.font.h_advance_unscaled(gid) / f.upem));
                    break;
                }
            }
        }
        self.fallback_cache.insert((ch, bold), found);
        found
    }

    pub fn glyph(&mut self, font: FontId, ch: char) -> GlyphInfo {
        // (an unknown font: no width, and glyph 0, which is never drawn)
        let Some(stack) = self.stacks.get(font as usize) else { return GlyphInfo { face: 0, id: 0, adv: 0.0 } };
        if let Some(g) = stack.cache.get(&ch) {
            return *g;
        }
        let (primary, bold) = {
            let s = &self.stacks[font as usize];
            (s.primary, s.bold)
        };
        let info = if zero_width(ch) {
            GlyphInfo { face: primary, id: 0, adv: 0.0 }
        } else {
            // non-breaking and exotic spaces render as a plain space
            let lookup = match ch {
                '\u{a0}' | '\u{2007}' | '\u{202f}' => ' ',
                c => c,
            };
            let own = {
                let web = &self.stacks[font as usize].web;
                // a web stack tries its family's faces whose unicode-range covers the character
                let single = [(primary, Rc::from(&[][..]))];
                let cands = if web.is_empty() { &single[..] } else { &web[..] };
                cands.iter().filter(|(_, r)| in_ranges(r, lookup)).find_map(|&(face, _)| {
                    let f = self.face(face);
                    let gid = f.font.glyph_id(lookup);
                    (gid.0 != 0).then(|| GlyphInfo { face, id: gid.0, adv: f.font.h_advance_unscaled(gid) / f.upem })
                })
            };
            if let Some(g) = own {
                g
            } else if let Some((face, id, adv)) = self.fallback(lookup, bold) {
                GlyphInfo { face, id, adv }
            } else if ch.is_whitespace() {
                let f = self.face(primary);
                let sp = f.font.glyph_id(' ');
                let adv = f.font.h_advance_unscaled(sp) / f.upem;
                let scale = match ch {
                    '\u{2002}' => 0.5 / adv.max(0.01),
                    '\u{2003}' => 1.0 / adv.max(0.01),
                    '\u{2009}' | '\u{200a}' => 0.6,
                    _ => 1.0,
                };
                GlyphInfo { face: primary, id: 0, adv: adv * scale }
            } else {
                // no glyph anywhere: reserve the width of '?' but draw nothing
                let f = self.face(primary);
                let q = f.font.glyph_id('?');
                GlyphInfo { face: primary, id: 0, adv: f.font.h_advance_unscaled(q) / f.upem }
            }
        };
        self.stacks[font as usize].cache.insert(ch, info);
        info
    }

    /// Append the glyphs of `text` to `out`; returns the total advance in pixels.
    pub fn shape(&mut self, font: FontId, size: f32, text: &str, letter_spacing: f32, out: &mut Vec<LGlyph>) -> f32 {
        let mut total = 0.0;
        for ch in text.chars() {
            let g = self.glyph(font, ch);
            let adv = g.adv * size + if g.adv > 0.0 { letter_spacing } else { 0.0 };
            total += adv;
            out.push(LGlyph { face: g.face, id: g.id, adv });
        }
        total
    }

    pub fn measure(&mut self, font: FontId, size: f32, text: &str) -> f32 {
        text.chars().map(|ch| self.glyph(font, ch).adv * size).sum()
    }

    /// Rasterise one glyph at a physical pixel size. `subpx` is the horizontal sub-pixel offset
    /// in quarter pixels (0..=3).
    ///
    /// Any face of the process can be drawn, also one this font system never used: the
    /// window's renderer draws display lists that page threads laid out.
    pub fn rasterize(&self, face: FaceId, glyph: u16, px_size: f32, subpx: u8) -> Option<RasterGlyph> {
        match self.faces.get(face as usize) {
            Some(Some(f)) => rasterize_face(f, glyph, px_size, subpx),
            _ => {
                let f = read_table().slots.get(face as usize)?.face.clone();
                rasterize_face(&f, glyph, px_size, subpx)
            }
        }
    }

    /// (number of faces loaded in the process, bytes of font files mapped)
    pub fn stats(&self) -> (usize, usize) {
        let t = read_table();
        (t.slots.len() - t.free.len(), t.mapped_bytes)
    }

    /// Figures of the process-wide face table.
    pub fn face_stats() -> FaceStats {
        let t = read_table();
        FaceStats {
            faces: t.slots.len() - t.free.len(),
            web_faces: t.web_faces,
            dropped: t.retired.len(),
            free: t.free.len(),
            reclaimed: t.reclaimed,
            web_bytes: t.web_bytes,
            mapped_bytes: t.mapped_bytes,
        }
    }
}

impl Drop for FontSystem {
    fn drop(&mut self) {
        // every web face this system still holds is let go (a page thread that ended or crashed
        // leaves nothing behind in the table)
        self.drop_all_scopes();
    }
}

fn rasterize_face(f: &Face, glyph: u16, px_size: f32, subpx: u8) -> Option<RasterGlyph> {
    let scale = PxScale::from(px_size * f.height_ratio);
    let g = GlyphId(glyph).with_scale_and_position(scale, ab_glyph::point(subpx as f32 * 0.25, 0.0));
    let outline = f.font.outline_glyph(g)?;
    let b = outline.px_bounds();
    let w = (b.max.x - b.min.x).ceil().max(0.0) as u32;
    let h = (b.max.y - b.min.y).ceil().max(0.0) as u32;
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return None;
    }
    let mut data = vec![0u8; (w * h) as usize];
    outline.draw(|x, y, c| {
        if x < w && y < h {
            data[(y * w + x) as usize] = (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    });
    Some(RasterGlyph { width: w, height: h, left: b.min.x.floor() as i32, top: b.min.y.floor() as i32, data })
}

impl invisium_draw::GlyphSource for FontSystem {
    fn rasterize(&self, face: u16, glyph: u16, px_size: f32, subpx: u8) -> Option<RasterGlyph> {
        FontSystem::rasterize(self, face, glyph, px_size, subpx)
    }
}

impl invisium_draw::TextShaper for FontSystem {
    fn font(&mut self, family: &str, weight: u16, italic: bool) -> FontId {
        // the browser UI never sees a page's web fonts
        let scope = std::mem::replace(&mut self.scope, 0);
        let id = self.resolve_name(family, weight, italic);
        self.scope = scope;
        id
    }
    fn metrics(&mut self, font: FontId, size: f32) -> FontMetrics {
        FontSystem::metrics(self, font, size)
    }
    fn shape(&mut self, font: FontId, size: f32, text: &str, out: &mut Vec<LGlyph>) -> f32 {
        FontSystem::shape(self, font, size, text, 0.0, out)
    }
}

#[cfg(test)]
#[path = "text_woff2_tests.rs"]
mod woff2_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use invisium_draw::TextShaper;

    /// A Windows system font read from disk as a stand-in for a downloaded web font.
    fn file(name: &str) -> Option<Vec<u8>> {
        std::fs::read(std::path::Path::new("C:\\Windows\\Fonts").join(name)).ok()
    }

    /// Owned data length of the face that draws `ch` (0 = not a web face).
    fn web_len(fs: &mut FontSystem, font: FontId, ch: char) -> usize {
        let face = fs.glyph(font, ch).face;
        match &fs.face(face).font {
            FontKind::Owned(f) => f.as_slice().len(),
            _ => 0,
        }
    }

    #[test]
    fn web_family_is_scoped() {
        let Some(arial) = file("arial.ttf") else { return };
        let mut fs = FontSystem::new();
        assert!(fs.add_web_font(1, "MyWeb", (400, 400), false, &[], &arial));
        assert!(fs.has_web_family(1, "myweb") && !fs.has_web_family(2, "myweb") && !fs.has_web_family(0, "myweb"));
        fs.set_scope(1);
        let id = fs.resolve_name("myweb", 400, false);
        assert_eq!(web_len(&mut fs, id, 'a'), arial.len());
        for other in [0, 2] {
            fs.set_scope(other);
            let id = fs.resolve_name("myweb", 400, false);
            assert_eq!(web_len(&mut fs, id, 'a'), 0);
        }
    }

    #[test]
    fn web_family_overrides_system_and_changes_layout() {
        let (Some(times), Some(arial)) = (file("times.ttf"), file("arial.ttf")) else { return };
        let mut fs = FontSystem::new();
        let sys = fs.resolve_name("arial", 400, false);
        let sys_w = fs.measure(sys, 16.0, "Hello web fonts");
        assert!(fs.add_web_font(1, "arial", (400, 400), false, &[], &times));
        fs.set_scope(1);
        let web = fs.resolve_name("arial", 400, false);
        assert_eq!(web_len(&mut fs, web, 'a'), times.len());
        assert!((fs.measure(web, 16.0, "Hello web fonts") - sys_w).abs() > 1.0);
        // a web Arial under another name differs from the default (serif) fallback
        assert!(fs.add_web_font(1, "brand", (400, 400), false, &[], &arial));
        let brand = fs.resolve_name("brand", 400, false);
        fs.set_scope(0);
        let fallback = fs.resolve_name("brand", 400, false);
        assert!((fs.measure(brand, 16.0, "eeeeeeeeee") - fs.measure(fallback, 16.0, "eeeeeeeeee")).abs() > 1.0);
    }

    #[test]
    fn weight_and_italic_selection() {
        let (Some(r), Some(b), Some(i)) = (file("arial.ttf"), file("arialbd.ttf"), file("ariali.ttf")) else { return };
        let mut fs = FontSystem::new();
        assert!(fs.add_web_font(3, "w", (400, 400), false, &[], &r));
        assert!(fs.add_web_font(3, "w", (700, 700), false, &[], &b));
        assert!(fs.add_web_font(3, "w", (400, 400), true, &[], &i));
        fs.set_scope(3);
        let cases = [(400, false, r.len()), (700, false, b.len()), (600, false, b.len()), (300, false, r.len()), (400, true, i.len()), (700, true, i.len())];
        for (w, it, want) in cases {
            let id = fs.resolve_name("w", w, it);
            assert_eq!(web_len(&mut fs, id, 'a'), want, "weight {w} italic {it}");
        }
    }

    #[test]
    fn variable_web_font_instances() {
        let Some(v) = file("bahnschrift.ttf") else { return };
        let mut fs = FontSystem::new();
        assert!(fs.add_web_font(1, "var", (300, 700), false, &[], &v));
        fs.set_scope(1);
        let thin = fs.resolve_name("var", 300, false);
        let bold = fs.resolve_name("var", 700, false);
        let (ft, fb) = (fs.glyph(thin, 'a').face, fs.glyph(bold, 'a').face);
        assert_ne!(ft, fb);
        let heavy = fs.resolve_name("var", 900, false);
        assert_eq!(fs.glyph(heavy, 'a').face, fb);
    }

    #[test]
    fn unicode_range_routing() {
        let (Some(arial), Some(times)) = (file("arial.ttf"), file("times.ttf")) else { return };
        let mut fs = FontSystem::new();
        assert!(fs.add_web_font(1, "mix", (400, 400), false, &[(0x41, 0x5A)], &arial));
        assert!(fs.add_web_font(1, "mix", (400, 400), false, &[], &times));
        fs.set_scope(1);
        let id = fs.resolve_name("mix", 400, false);
        assert_eq!(web_len(&mut fs, id, 'A'), arial.len());
        assert_eq!(web_len(&mut fs, id, 'a'), times.len());
        let primary = fs.stacks[id as usize].primary;
        assert_eq!(fs.face(primary).bytes, times.len());
    }

    #[test]
    fn faces_are_shared_across_threads() {
        // two font systems on two threads agree on face ids, and either draws the other's
        let mut here = FontSystem::new();
        let a = here.resolve_name("arial", 700, false);
        let g = here.glyph(a, 'W');
        let there = std::thread::spawn(move || {
            let mut fs = FontSystem::new();
            let id = fs.resolve_name("arial", 700, false);
            let theirs = fs.glyph(id, 'W');
            let drawn = fs.rasterize(g.face, g.id, 20.0, 0).map(|r| r.data);
            (theirs.face, theirs.id, drawn)
        })
        .join()
        .unwrap();
        assert_eq!((there.0, there.1), (g.face, g.id));
        assert_eq!(there.2, here.rasterize(g.face, g.id, 20.0, 0).map(|r| r.data));
        // a web font of a page thread is drawn by a font system that never saw it, and not
        // after its page is gone
        let Some(mut times) = file("times.ttf") else { return };
        // (bytes no other test loads: identical bytes would share one face across tests)
        times.extend_from_slice(b"faces_are_shared_across_threads");
        let (face, id, tx, rx) = {
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let (ftx, frx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut fs = FontSystem::new();
                assert!(fs.add_web_font(9, "w", (400, 400), false, &[], &times));
                fs.set_scope(9);
                let f = fs.resolve_name("w", 400, false);
                let g = fs.glyph(f, 'Q');
                ftx.send((g.face, g.id)).unwrap();
                rx.recv().unwrap();
                fs.drop_scope(9);
                ftx.send((0, 0)).unwrap();
            });
            let (face, id) = frx.recv().unwrap();
            (face, id, tx, frx)
        };
        assert!(here.rasterize(face, id, 24.0, 0).is_some());
        assert!(FontSystem::face_stats().web_faces >= 1);
        tx.send(()).unwrap();
        rx.recv().unwrap();
        assert!(here.rasterize(face, id, 24.0, 0).is_none());
    }

    #[test]
    fn drop_scope_frees_data() {
        let Some(mut arial) = file("arial.ttf") else { return };
        arial.extend_from_slice(b"drop_scope_frees_data");
        let mut fs = FontSystem::new();
        let before = fs.web_font_bytes();
        assert!(fs.add_web_font(5, "gone", (400, 400), false, &[], &arial));
        assert!(fs.web_font_bytes() >= before + arial.len());
        fs.set_scope(5);
        let id = fs.resolve_name("gone", 400, false);
        let g = fs.glyph(id, 'a');
        fs.drop_scope(5);
        assert_eq!(fs.web_font_bytes(), before);
        assert!(!fs.has_web_family(5, "gone"));
        // stale ids are harmless
        assert!(fs.rasterize(g.face, g.id, 16.0, 0).is_none());
        let _ = fs.metrics(id, 16.0);
        let mut out = Vec::new();
        fs.shape(id, 16.0, "abc", 0.0, &mut out);
        let again = fs.resolve_name("gone", 400, false);
        assert_eq!(web_len(&mut fs, again, 'a'), 0);
    }

    #[test]
    fn bad_web_font_data_is_rejected() {
        let mut fs = FontSystem::new();
        assert!(!fs.add_web_font(1, "x", (400, 400), false, &[], b"not a font at all"));
        let mut woff1 = b"wOFF".to_vec();
        woff1.extend_from_slice(&[0u8; 60]);
        assert!(!fs.add_web_font(1, "x", (400, 400), false, &[], &woff1));
        let mut woff2 = b"wOF2".to_vec();
        woff2.extend_from_slice(&[0xffu8; 60]);
        assert!(!fs.add_web_font(1, "x", (400, 400), false, &[], &woff2));
        assert!(!fs.add_web_font(1, "x", (400, 400), false, &[], &vec![0u8; MAX_WEB_INPUT + 1]));
        assert!(!fs.has_web_family(1, "x"));
        assert_eq!(fs.web_font_bytes(), 0);
        if let Some(arial) = file("arial.ttf") {
            assert!(!fs.add_web_font(0, "x", (400, 400), false, &[], &arial));
            for _ in 0..MAX_WEB_FACES_PER_SCOPE {
                assert!(fs.add_web_font(2, "x", (400, 400), false, &[], &arial));
            }
            assert!(!fs.add_web_font(2, "x", (400, 400), false, &[], &arial));
            fs.drop_scope(2);
            assert_eq!(fs.web_font_bytes(), 0);
        }
    }

    #[test]
    fn ui_path_ignores_web_fonts() {
        let Some(times) = file("times.ttf") else { return };
        let mut fs = FontSystem::new();
        assert!(fs.add_web_font(1, "Segoe UI", (400, 400), false, &[], &times));
        fs.set_scope(1);
        let ui = TextShaper::font(&mut fs, "segoe ui", 400, false);
        assert_eq!(web_len(&mut fs, ui, 'a'), 0);
        assert_eq!(fs.scope, 1);
        let page = fs.resolve_name("segoe ui", 400, false);
        assert_eq!(web_len(&mut fs, page, 'a'), times.len());
    }

    /// The smallest font the parser takes (head, hhea, maxp), made distinct by `n`.
    fn tiny_font(n: u32) -> Vec<u8> {
        let mut head = vec![0u8; 54];
        head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
        hhea[34..36].copy_from_slice(&1u16.to_be_bytes());
        let mut maxp = vec![0u8; 6];
        maxp[0..4].copy_from_slice(&0x0000_5000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&1u16.to_be_bytes());
        let tables: [(&[u8; 4], Vec<u8>); 3] = [(b"head", head), (b"hhea", hhea), (b"maxp", maxp)];
        let mut out = Vec::new();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&3u16.to_be_bytes());
        out.extend_from_slice(&[0, 32, 0, 1, 0, 16]);
        let mut offset = 12 + 16 * tables.len();
        for (tag, data) in &tables {
            out.extend_from_slice(*tag);
            out.extend_from_slice(&0u32.to_be_bytes());
            out.extend_from_slice(&(offset as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            offset += data.len().next_multiple_of(4);
        }
        for (_, data) in &tables {
            out.extend_from_slice(data);
            out.resize(out.len().next_multiple_of(4), 0);
        }
        out.extend_from_slice(&n.to_be_bytes());
        out
    }

    /// The faces `fs` holds for `scope`.
    fn scope_faces(fs: &FontSystem, scope: u32) -> Vec<FaceId> {
        fs.web.iter().filter(|w| w.scope == scope).flat_map(|w| std::iter::once(w.base).chain(w.instances.iter().map(|i| i.1))).collect()
    }

    /// The window's view of the retired slots, narrowed to `ids` (tests run alongside each
    /// other in one process: each reclaims only its own faces).
    fn retired_of(ids: &[FaceId]) -> RetiredFaces {
        let all = FontSystem::retired_faces();
        let mut r = RetiredFaces::default();
        for &(id, gen) in all.ids.iter().filter(|(id, _)| ids.contains(id)) {
            r.ids.push((id, gen));
            let w = id as usize / 64;
            if r.bits.len() <= w {
                r.bits.resize(w + 1, 0);
            }
            r.bits[w] |= 1u64 << (id % 64);
        }
        r
    }

    #[test]
    fn face_slots_are_reused_after_reclaim() {
        // a frame with 64 web fonts, loaded and dropped 5,000 times (320,000 faces: far more
        // than the table's 65,535 slots) leaves the table usable for another font system
        let mut fs = FontSystem::new();
        let mut seen = std::collections::HashSet::new();
        for cycle in 0..5000u32 {
            let scope = 0x4000_0000 + cycle;
            for i in 0..64 {
                assert!(fs.add_web_font(scope, "frame", (400, 400), false, &[], &tiny_font(i)), "cycle {cycle} font {i}");
            }
            let ids = scope_faces(&fs, scope);
            assert_eq!(ids.len(), 64);
            seen.extend(ids.iter().copied());
            fs.drop_scope(scope);
            let r = retired_of(&ids);
            assert_eq!(r.len(), 64);
            // the window found no frame naming them and emptied its glyph cache
            assert_eq!(FontSystem::reclaim_faces(&r), 64);
            assert_eq!(FontSystem::reclaim_faces(&r), 0, "a reclaim is done once");
        }
        // (other tests load faces into the slots this one frees meanwhile, so it sees more
        // than 64 ids; without reuse the 1,025th cycle could not have loaded its fonts)
        assert!(seen.len() < 20_000, "slots were reused ({} distinct ids)", seen.len());
        let mut other = FontSystem::new();
        assert!(other.add_web_font(3, "after", (400, 400), false, &[], &tiny_font(7777)));
        assert_eq!(other.web_font_bytes(), tiny_font(7777).len());
    }

    #[test]
    fn retired_slots_wait_for_the_window() {
        let mut fs = FontSystem::new();
        assert!(fs.add_web_font(1, "a", (400, 400), false, &[], &tiny_font(0x5100)));
        let old = scope_faces(&fs, 1);
        fs.drop_scope(1);
        // not reused before the window reclaimed it
        assert!(fs.add_web_font(2, "b", (400, 400), false, &[], &tiny_font(0x5101)));
        assert!(!old.contains(&scope_faces(&fs, 2)[0]));
        let snap = retired_of(&old);
        assert!(snap.contains(old[0]));
        let glyphs = [LGlyph { face: old[0], id: 3, adv: 1.0 }];
        assert!(snap.named_by(&glyphs) && !snap.named_by(&[LGlyph { face: 0, id: 3, adv: 1.0 }]));
        assert_eq!(FontSystem::reclaim_faces(&snap), 1);
    }

    #[test]
    fn unreclaimed_slots_are_bounded_per_font_system() {
        // a page that cycles fonts faster than the window reclaims fails its own new fonts
        let mut fs = FontSystem::new();
        let mut mine = Vec::new();
        let mut refused = false;
        for cycle in 0..(MAX_UNRECLAIMED_PER_SYSTEM as u32 / 64 + 4) {
            let scope = 0x5000_0000 + cycle;
            for i in 0..64 {
                if !fs.add_web_font(scope, "f", (400, 400), false, &[], &tiny_font(0x10_0000 + i)) {
                    refused = true;
                }
            }
            mine.extend(scope_faces(&fs, scope));
            fs.drop_scope(scope);
        }
        assert!(refused);
        let mut other = FontSystem::new();
        assert!(other.add_web_font(1, "g", (400, 400), false, &[], &tiny_font(0x20_0000)), "another tab is not hurt");
        // once the window reclaims, this system loads again
        assert!(FontSystem::reclaim_faces(&retired_of(&mine)) >= MAX_UNRECLAIMED_PER_SYSTEM);
        assert!(fs.add_web_font(9, "f", (400, 400), false, &[], &tiny_font(0x10_0001)));
    }

    #[test]
    fn identical_bytes_share_one_face() {
        let mut a = FontSystem::new();
        let mut b = FontSystem::new();
        let font = tiny_font(0x6000);
        assert!(a.add_web_font(1, "x", (400, 400), false, &[], &font));
        assert!(a.add_web_font(2, "y", (400, 400), false, &[], &font));
        assert!(b.add_web_font(1, "z", (400, 400), false, &[], &font));
        let id = scope_faces(&a, 1)[0];
        assert_eq!(scope_faces(&a, 2), vec![id]);
        assert_eq!(scope_faces(&b, 1), vec![id]);
        assert_eq!(a.web_font_bytes(), font.len());
        a.drop_scope(1);
        a.drop_scope(2);
        assert!(!retired_of(&[id]).contains(id), "b still holds it");
        drop(b);
        let r = retired_of(&[id]);
        assert!(r.contains(id), "the last holder retired it");
        FontSystem::reclaim_faces(&r);
    }

    #[test]
    fn live_web_faces_are_bounded_per_font_system() {
        let mut fs = FontSystem::new();
        let mut n = 0;
        for scope in 1..=8u32 {
            for i in 0..MAX_WEB_FACES_PER_SCOPE as u32 {
                n += fs.add_web_font(scope, "f", (400, 400), false, &[], &tiny_font(0x30_0000 + scope * 1000 + i)) as usize;
            }
        }
        assert_eq!(n, MAX_LIVE_WEB_FACES);
        drop(fs);
    }

    #[test]
    fn a_dropped_font_system_retires_its_faces() {
        let mut fs = FontSystem::new();
        assert!(fs.add_web_font(4, "x", (400, 400), false, &[], &tiny_font(0x7000)));
        let ids = scope_faces(&fs, 4);
        drop(fs);
        let r = retired_of(&ids);
        assert!(r.contains(ids[0]));
        FontSystem::reclaim_faces(&r);
    }

    #[test]
    fn a_panic_holding_the_table_leaves_it_usable() {
        let r = std::thread::spawn(|| {
            let _t = write_table();
            panic!("a thread dies holding the face table");
        })
        .join();
        assert!(r.is_err());
        let mut fs = FontSystem::new();
        assert!(fs.add_web_font(1, "p", (400, 400), false, &[], &tiny_font(0x8000)));
        let a = fs.resolve_name("arial", 400, false);
        let _ = fs.glyph(a, 'a');
        let _ = FontSystem::face_stats();
    }
}
