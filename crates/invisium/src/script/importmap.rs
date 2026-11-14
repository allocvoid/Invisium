//! Import maps as the HTML standard defines them: parsing `<script type="importmap">` text
//! ("parse an import map string"), merging a later map into the page's map ("merge existing
//! and new import maps", which ignores rules that would change a resolution already made), and
//! resolving a module specifier ("resolve a module specifier"). Resolution is a single lookup
//! per map: it never recurses, so it cannot loop. `integrity` is parsed and validated, but
//! not enforced (scripts are not checked against integrity metadata here).

use super::importmap_json::{self, Json};
use std::collections::{HashMap, HashSet};

/// Largest import map text accepted, and most entries (all maps of a page together).
pub(crate) const MAX_BYTES: usize = 1 << 20;
pub(crate) const MAX_ENTRIES: usize = 10_000;
/// Resolutions remembered for merging later maps.
const MAX_RESOLVED: usize = 10_000;

/// Specifier key -> address (`None`: the entry is invalid and blocks the specifier), sorted
/// by key in descending code-unit order so the longest prefix comes first.
type SpecMap = Vec<(String, Option<String>)>;

/// `(base, reference) -> absolute serialized URL`.
pub(crate) type Join<'a> = &'a dyn Fn(&str, &str) -> Option<String>;

#[derive(Default)]
pub(crate) struct ImportMap {
    imports: SpecMap,
    scopes: Vec<(String, SpecMap)>,
    integrity: Vec<(String, String)>,
    /// The resolved module set: (serialized base URL, normalized specifier).
    resolved: HashSet<(String, String)>,
    /// `<script type="importmap">` elements this document has processed (see `MAX_MAPS`).
    pub(crate) maps: u32,
}

/// Import map elements processed per document; later ones are refused unread.
pub(crate) const MAX_MAPS: u32 = 64;

fn desc(a: &str, b: &str) -> std::cmp::Ordering {
    b.encode_utf16().cmp(a.encode_utf16())
}

fn has_scheme(s: &str) -> bool {
    let Some(colon) = s.find(':') else { return false };
    let sch = &s.as_bytes()[..colon];
    !sch.is_empty() && sch[0].is_ascii_alphabetic() && sch.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
}

fn is_special(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
    matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp" | "file")
}

/// "Resolve a URL-like module specifier": relative to `base` when it starts with `/`, `./` or
/// `../`, otherwise only an absolute URL.
pub(crate) fn url_like(spec: &str, base: &str, join: Join) -> Option<String> {
    if spec.starts_with('/') || spec.starts_with("./") || spec.starts_with("../") {
        return join(base, spec);
    }
    if !has_scheme(spec) {
        return None;
    }
    join("about:blank", spec)
}

/// A map that parsed, with the warnings the standard says to report.
pub(crate) struct Parsed {
    pub map: ImportMap,
    pub warnings: Vec<String>,
}

fn object<'a>(v: &'a Json, what: &str) -> Result<&'a [(String, Json)], String> {
    match v {
        Json::Obj(o) => Ok(o),
        _ => Err(format!("Failed to parse import map: {what} must be a JSON object")),
    }
}

fn sort_and_normalize(map: &[(String, Json)], base: &str, join: Join, warnings: &mut Vec<String>) -> SpecMap {
    let mut out: SpecMap = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for (key, value) in map {
        if key.is_empty() {
            warnings.push("Ignored an empty specifier key in the import map".into());
            continue;
        }
        let norm = url_like(key, base, join).unwrap_or_else(|| key.clone());
        let addr = match value {
            Json::Str(s) => match url_like(s, base, join) {
                Some(a) if key.ends_with('/') && !a.ends_with('/') => {
                    warnings.push(format!("Invalid address \"{s}\" for package specifier key \"{key}\": it must end with \"/\""));
                    None
                }
                Some(a) => Some(a),
                None => {
                    warnings.push(format!("Ignored the import map entry \"{key}\": \"{s}\" is not a valid address"));
                    None
                }
            },
            _ => {
                warnings.push(format!("Ignored the import map entry \"{key}\": its address is not a string"));
                None
            }
        };
        match index.get(&norm) {
            Some(&at) => out[at].1 = addr,
            None => {
                index.insert(norm.clone(), out.len());
                out.push((norm, addr));
            }
        }
    }
    out.sort_by(|a, b| desc(&a.0, &b.0));
    out
}

/// Every key of `map`, for lookups while merging into it.
fn keys(map: &[(String, impl Sized)]) -> HashSet<String> {
    map.iter().map(|(k, _)| k.clone()).collect()
}

/// Adds the entries of `new` whose key `old` does not have (the existing rule wins).
fn add_missing<T>(old: &mut Vec<(String, T)>, new: Vec<(String, T)>) {
    let have = keys(old);
    old.extend(new.into_iter().filter(|(k, _)| !have.contains(k)));
}

/// "Parse an import map string". `Err` is the TypeError to report; the map is then ignored.
pub(crate) fn parse(text: &str, base: &str, join: Join) -> Result<Parsed, String> {
    if text.len() > MAX_BYTES {
        return Err(format!("Import map is larger than {MAX_BYTES} bytes"));
    }
    // every entry is an object member; the top level adds at most "imports", "scopes" and
    // "integrity" (other top-level keys count against the limit too)
    let json = importmap_json::parse(text, MAX_ENTRIES + 3).map_err(|e| match e.as_str() {
        importmap_json::TOO_MANY => format!("Import map has more than {MAX_ENTRIES} entries"),
        _ => format!("Failed to parse import map: invalid JSON ({e})"),
    })?;
    let top = object(&json, "the top level")?;
    let mut warnings = Vec::new();
    let mut map = ImportMap::default();
    for (key, value) in top {
        match key.as_str() {
            "imports" => map.imports = sort_and_normalize(object(value, "\"imports\"")?, base, join, &mut warnings),
            "scopes" => {
                let mut index: HashMap<String, usize> = HashMap::new();
                for (prefix, inner) in object(value, "\"scopes\"")? {
                    let inner = object(inner, &format!("the value for scope \"{prefix}\""))?;
                    let Some(p) = join(base, prefix) else {
                        warnings.push(format!("Ignored the scope \"{prefix}\": it is not a valid address"));
                        continue;
                    };
                    let m = sort_and_normalize(inner, base, join, &mut warnings);
                    match index.get(&p) {
                        Some(&at) => map.scopes[at].1 = m,
                        None => {
                            index.insert(p.clone(), map.scopes.len());
                            map.scopes.push((p, m));
                        }
                    }
                }
                map.scopes.sort_by(|a, b| desc(&a.0, &b.0));
            }
            "integrity" => {
                for (url, v) in object(value, "\"integrity\"")? {
                    match (url_like(url, base, join), v) {
                        (Some(u), Json::Str(s)) => map.integrity.push((u, s.clone())),
                        _ => warnings.push(format!("Ignored the integrity entry \"{url}\"")),
                    }
                }
            }
            other => warnings.push(format!("Ignored the unknown import map key \"{other}\"")),
        }
    }
    if map.entries() > MAX_ENTRIES {
        return Err(format!("Import map has more than {MAX_ENTRIES} entries"));
    }
    Ok(Parsed { map, warnings })
}

/// True if a rule for `key` would have changed how `spec` resolved.
fn affects(key: &str, spec: &str) -> bool {
    key == spec || (key.ends_with('/') && spec.starts_with(key))
}

fn imports_match(norm: &str, as_url: Option<&str>, map: &SpecMap, join: Join) -> Result<Option<String>, String> {
    for (key, addr) in map {
        if key == norm {
            return addr.clone().map(Some).ok_or_else(|| format!("Import of \"{norm}\" is blocked by the import map"));
        }
        if key.ends_with('/') && norm.starts_with(key.as_str()) && as_url.is_none_or(is_special) {
            let Some(addr) = addr else { return Err(format!("Import of \"{norm}\" is blocked by the import map")) };
            let after = &norm[key.len()..];
            let url = join(addr, after).ok_or_else(|| format!("\"{norm}\" could not be resolved through \"{key}\""))?;
            if !url.starts_with(addr.as_str()) {
                return Err(format!("\"{norm}\" leaves the address \"{addr}\" its prefix maps to"));
            }
            return Ok(Some(url));
        }
    }
    Ok(None)
}

impl ImportMap {
    pub(crate) fn entries(&self) -> usize {
        self.imports.len() + self.scopes.iter().map(|s| 1 + s.1.len()).sum::<usize>() + self.integrity.len()
    }

    /// "Merge existing and new import maps": rules of `new` that would change a resolution
    /// already made are dropped (with a warning); where both maps have a rule, the existing
    /// one stays. `Err` if the result would exceed the entry limit (`new` is then ignored).
    ///
    /// Once the resolved module set is full (`MAX_RESOLVED`), resolutions are no longer
    /// recorded, so a later map could no longer be checked against all of them: from then on
    /// every further map is refused (one warning) instead of merged.
    pub(crate) fn merge(&mut self, new: ImportMap) -> Result<Vec<String>, String> {
        if self.entries() + new.entries() > MAX_ENTRIES {
            return Err(format!("Import map ignored: the page's import maps would have more than {MAX_ENTRIES} entries"));
        }
        if self.resolved.len() >= MAX_RESOLVED {
            return Ok(vec![format!("Import map ignored: more than {MAX_RESOLVED} modules have resolved, so a new map can no longer be checked against them")]);
        }
        let mut warnings = Vec::new();
        // the resolutions sorted by base (a scope's bases are one range of them); for a map,
        // its specifiers sorted, so a prefix key finds its range by binary search
        let mut records: Vec<(&str, &str)> = self.resolved.iter().map(|(b, s)| (b.as_str(), s.as_str())).collect();
        records.sort_unstable();
        let mut drop_resolved = |map: &mut SpecMap, mut specs: Vec<&str>| {
            specs.sort_unstable();
            specs.dedup();
            map.retain(|(key, _)| {
                let at = specs.partition_point(|s| *s < key.as_str());
                let hit = specs.get(at).is_some_and(|s| affects(key, s));
                if hit {
                    warnings.push(format!("Ignored the import map rule \"{key}\": it would change a module that is already loaded"));
                }
                !hit
            });
        };
        let mut index: HashMap<String, usize> = self.scopes.iter().enumerate().map(|(i, (k, _))| (k.clone(), i)).collect();
        for (prefix, mut scope) in new.scopes {
            // bases equal to the prefix, or (a "/" prefix) starting with it
            let from = records.partition_point(|r| r.0 < prefix.as_str());
            let specs = records[from..]
                .iter()
                .take_while(|r| r.0 == prefix || (prefix.ends_with('/') && r.0.starts_with(prefix.as_str())))
                .map(|r| r.1)
                .collect();
            drop_resolved(&mut scope, specs);
            match index.get(&prefix) {
                Some(&at) => add_missing(&mut self.scopes[at].1, scope),
                None => {
                    index.insert(prefix.clone(), self.scopes.len());
                    self.scopes.push((prefix, scope));
                }
            }
        }
        for (_, m) in self.scopes.iter_mut() {
            m.sort_by(|a, b| desc(&a.0, &b.0));
        }
        self.scopes.sort_by(|a, b| desc(&a.0, &b.0));
        add_missing(&mut self.integrity, new.integrity);
        let mut imports = new.imports;
        drop_resolved(&mut imports, records.iter().map(|r| r.1).collect());
        add_missing(&mut self.imports, imports);
        self.imports.sort_by(|a, b| desc(&a.0, &b.0));
        Ok(warnings)
    }

    /// "Resolve a module specifier" for a script whose base URL is `base`.
    pub(crate) fn resolve(&mut self, spec: &str, base: &str, join: Join) -> Result<String, String> {
        let as_url = url_like(spec, base, join);
        let norm = as_url.clone().unwrap_or_else(|| spec.to_string());
        let mut result = None;
        for (prefix, scope) in &self.scopes {
            if prefix == base || (prefix.ends_with('/') && base.starts_with(prefix.as_str())) {
                if let Some(r) = imports_match(&norm, as_url.as_deref(), scope, join)? {
                    result = Some(r);
                    break;
                }
            }
        }
        if result.is_none() {
            result = imports_match(&norm, as_url.as_deref(), &self.imports, join)?;
        }
        let Some(url) = result.or(as_url) else {
            return Err(format!("Failed to resolve module specifier '{spec}'"));
        };
        if self.resolved.len() < MAX_RESOLVED {
            self.resolved.insert((base.to_string(), norm));
        }
        Ok(url)
    }
}
