//! Native primitives behind `URL.createObjectURL` / `revokeObjectURL` and `<a download>`
//! (see `page_blobs.rs` for the registry and `page_downloads.rs` for the download rules).

use super::host::{HostState, NavRequest};
use super::natives::{arg, def, Cx, NRes, Native};
use super::natives_env::os_random;
use super::ConsoleLevel;
use crate::atom::a;
use crate::dom::NodeId;
use crate::page::blobs::{is_blob, uuid, BlobEntry, MAX_BLOB_URLS};
use crate::page::PageAction;
use invisium_js::{Runtime, Value};
use std::rc::Rc;

/// Register `entry` under a fresh address of this document; `None` once it holds the most
/// addresses it may.
fn register(st: &HostState, entry: BlobEntry) -> Option<String> {
    let mut reg = st.page.blob.registry.borrow_mut();
    if reg.len() >= MAX_BLOB_URLS {
        return None;
    }
    // an opaque document's addresses say so ("blob:null/...")
    let origin = st.page.blob_origin().unwrap_or_else(|| "null".to_string());
    // no system randomness: no address (createObjectURL fails as when the table is full)
    let url = format!("blob:{origin}/{}", uuid(os_random(16)?));
    reg.insert(url.clone(), entry);
    Some(url)
}

fn url_or_null(rt: &mut Runtime, url: Option<String>) -> Value {
    match url {
        Some(u) => rt.string(&u),
        None => Value::Null,
    }
}

/// `blobUrl(fileId, start, end, type)`: an address for a range of a file the user picked.
fn n_blob_url(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = rt.to_number(arg(args, 0));
    let start = rt.to_number(arg(args, 1)).max(0.0) as usize;
    let end = rt.to_number(arg(args, 2)).max(0.0) as usize;
    let mime = rt.to_string_lossy(arg(args, 3));
    let url = {
        let st = cx.st.borrow();
        let file = st.page.picked.get(id as usize).filter(|_| id >= 0.0).cloned();
        file.and_then(|f| register(&st, BlobEntry::picked(f, start, end, mime)))
    };
    Ok(url_or_null(rt, url))
}

/// `blobUrlHeld(heldId, type)`: another address for bytes the engine already holds for a
/// blob; `null` if nothing holds them any more (or the document is full).
fn n_blob_url_held(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = rt.to_number(arg(args, 0));
    let mime = rt.to_string_lossy(arg(args, 1));
    let url = {
        let st = cx.st.borrow();
        let entry = if id >= 1.0 && id <= u32::MAX as f64 { st.page.blob.held_entry(id as u32, mime) } else { None };
        entry.and_then(|e| register(&st, e))
    };
    Ok(url_or_null(rt, url))
}

/// `blobUrlBytes(buffer, type, length)`: the engine keeps a copy of a blob's bytes under a
/// new address; returns `[heldId, address]`, or `null` if the document may not hold more
/// addresses or bytes (checked before anything is copied).
fn n_blob_url_bytes(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let len = rt.to_number(arg(args, 2)).max(0.0);
    {
        let st = cx.st.borrow();
        if st.page.blob.registry.borrow().len() >= MAX_BLOB_URLS || len > st.page.blob.room() as f64 {
            return Ok(Value::Null);
        }
    }
    let Some(bytes) = rt.buffer_bytes(arg(args, 0)) else {
        return Err(rt.throw_error("TypeError", "argument is not a buffer"));
    };
    let mime = rt.to_string_lossy(arg(args, 1));
    let made = {
        let mut st = cx.st.borrow_mut();
        if bytes.len() > st.page.blob.room() {
            None
        } else {
            let (id, entry) = st.page.blob.hold(bytes, mime);
            register(&st, entry).map(|u| (id, u))
        }
    };
    Ok(match made {
        Some((id, url)) => {
            let u = rt.string(&url);
            rt.array(&[Value::Number(id as f64), u])
        }
        None => Value::Null,
    })
}

/// `revokeBlobUrl(url)`: the address no longer names anything (loads that already started
/// keep what they resolved).
fn n_revoke_blob_url(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let url = rt.to_string_lossy(arg(args, 0));
    let removed = {
        let st = cx.st.borrow();
        let r = st.page.blob.registry.borrow_mut().remove(url.split('#').next().unwrap_or(""));
        r
    };
    // the bytes go (outside the borrow) unless a load or another address still holds them
    drop(removed);
    Ok(Value::Undefined)
}

/// `download(href, name)`: script activated a link that has a `download` attribute.
fn n_download(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let href = rt.to_string_lossy(arg(args, 0));
    let name = match arg(args, 1) {
        Value::Null | Value::Undefined => String::new(),
        v => rt.to_string_lossy(v),
    };
    let mut st = cx.st.borrow_mut();
    let Some(url) = st.resolve(&href) else { return Ok(Value::Undefined) };
    let (now, user) = (st.page.clock_ms, st.user_gesture);
    match st.page.link_download(url, name, false, now, user) {
        Ok(PageAction::Navigate { url, .. }) => st.fx.navigate = Some(NavRequest { url, replace: false }),
        Ok(PageAction::None) => {}
        Ok(a) => st.fx.downloads.push(a),
        Err(text) => st.log(ConsoleLevel::Warn, text),
    }
    Ok(Value::Undefined)
}

/// Script pointed `n` at an address or attached it (with `deep`, its subtree too): the
/// `blob:` addresses its loads will use are resolved now (see `BlobState::pins`).
pub(crate) fn pin_loads(st: &mut HostState, n: NodeId, deep: bool) {
    if !st.page.blobs_reachable() {
        return;
    }
    let nodes: Vec<NodeId> = if deep { std::iter::once(n).chain(st.page.doc.descendants(n)).collect() } else { vec![n] };
    for d in nodes {
        // an image loads when it is given its address; the others when they are (or while
        // they are) in the document
        let attr = match st.page.doc.tag(d) {
            a::IMG | a::INPUT => a::SRC,
            a::SCRIPT | a::IFRAME if st.page.doc.is_connected(d) => a::SRC,
            a::LINK if st.page.doc.is_connected(d) => a::HREF,
            _ => continue,
        };
        let Some(v) = st.page.doc.attr(d, attr).map(|v| v.trim().to_string()) else { continue };
        if is_blob(&v) {
            if let Some(abs) = st.resolve(&v) {
                st.page.pin_blob(&abs);
            }
        }
    }
}

/// `imgState(img)`: `[state, naturalWidth, naturalHeight, address, load]` of an image element;
/// state 0 = no address, 1 = loading, 2 = loaded, 3 = broken (see `page_images.rs`); `load`
/// numbers its current load (a new one for every new attempt).
fn n_img_state(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let n = super::natives::node(rt, cx, arg(args, 0))?;
    let ((state, w, h, url), seq) = {
        let st = cx.st.borrow();
        (st.page.image_state(n), st.page.image_load_seq(n))
    };
    let u = rt.string(&url);
    Ok(rt.array(&[Value::Number(state as f64), Value::Number(w.round() as f64), Value::Number(h.round() as f64), u, Value::Number(seq as f64)]))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("imgState", 1, n_img_state),
        ("blobUrl", 4, n_blob_url),
        ("blobUrlHeld", 2, n_blob_url_held),
        ("blobUrlBytes", 3, n_blob_url_bytes),
        ("revokeBlobUrl", 1, n_revoke_blob_url),
        ("download", 2, n_download),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
