//! Native primitives behind a page's `Worker` objects (`js/49_workers.js`; the page's side
//! of it is `page_workers.rs`).

use super::natives::{arg, def, Cx, NRes, Native};
use invisium_js::{Runtime, Value};
use std::rc::Rc;

/// The text of a `data:` address, if it is one that decodes.
fn data_text(url: &str) -> Option<String> {
    let rest = url.get(5..)?;
    let (meta, body) = rest.split_once(',')?;
    let body = body.split('#').next().unwrap_or("");
    let bytes = if meta.to_ascii_lowercase().trim_end().ends_with(";base64") {
        let clean: String = percent_decode(body).iter().map(|&b| b as char).filter(|c| !c.is_ascii_whitespace()).collect();
        super::natives_env::base64_decode(&clean)?
    } else {
        percent_decode(body)
    };
    Some(crate::page::decode_text(&bytes, Some("utf-8")))
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// `workerNew(url, module, name)`: [id, null], [0, reason] for a worker whose script is
/// already known to be missing (it fails with an `error` event), or [exception name, text].
fn n_worker_new(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let reference = rt.to_string_lossy(arg(args, 0));
    let module = rt.to_boolean(arg(args, 1));
    let name = rt.to_string_lossy(arg(args, 2));
    let r: Result<(u32, Option<String>), (&str, String)> = {
        let mut st = cx.st.borrow_mut();
        let page = &mut st.page;
        match page.resolve(&reference) {
            None => Err(("SyntaxError", format!("Failed to construct 'Worker': The URL '{reference}' is invalid."))),
            Some(url) => {
                let low = url.to_ascii_lowercase();
                // the document's real origin: None for an opaque one (a sandboxed frame
                // without allow-same-origin), whatever its address says
                let mine = page.blob_origin();
                let shown = mine.clone().unwrap_or_else(|| "null".to_string());
                let (source, origin, missing) = if crate::page::blobs::is_blob(&url) {
                    // what the address names right now, read from the document's registry
                    match page.find_blob(&url) {
                        Some(e) => (Some(crate::page::decode_text(e.bytes(), Some("utf-8"))), shown.clone(), None),
                        None => (Some(String::new()), shown.clone(), Some("the blob: address names nothing".to_string())),
                    }
                } else if low.starts_with("data:") {
                    match data_text(&url) {
                        Some(t) => (Some(t), "null".to_string(), None),
                        None => (Some(String::new()), "null".to_string(), Some("the data: address does not decode".to_string())),
                    }
                } else if (low.starts_with("http://") || low.starts_with("https://")) && mine.as_ref().is_some_and(|m| crate::page::frames::origin_of(&page.join, &url) == *m) {
                    (None, shown.clone(), None)
                } else {
                    let text = format!("Failed to construct 'Worker': Script at '{url}' cannot be accessed from origin '{shown}'.");
                    return Ok(err_pair(rt, "SecurityError", &text));
                };
                match missing {
                    // nothing to start: the worker fails as a load would
                    Some(m) => Ok((0, Some(m))),
                    None => page.worker_add(url, source, module, name, origin).map(|id| (id, None)),
                }
            }
        }
    };
    match r {
        Ok((id, missing)) => {
            let why = match missing {
                Some(m) => rt.string(&m),
                None => Value::Null,
            };
            Ok(rt.array(&[Value::Number(id as f64), why]))
        }
        Err((name, text)) => Ok(err_pair(rt, name, &text)),
    }
}

fn err_pair(rt: &mut Runtime, name: &str, text: &str) -> Value {
    let a = rt.string(name);
    let b = rt.string(text);
    rt.array(&[a, b])
}

/// `workerPost(id, value, transfer, tok, transferBytes)`: null, or [exception name, text] to
/// throw. The room left for the worker is checked before the value is cloned, so a refused
/// message detaches nothing. A message to a worker that is over (id 0, or one that ended)
/// is cloned (its transfers detached) and dropped.
fn n_worker_post(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = rt.to_number(arg(args, 0)) as u32;
    let tok = rt.to_number(arg(args, 3)) as u32;
    let tbytes = rt.to_number(arg(args, 4));
    let tbytes = if tbytes.is_finite() && tbytes > 0.0 { tbytes as usize } else { 0 };
    let room = if id == 0 { None } else { cx.st.borrow().page.worker_room(id) };
    let limit = match room {
        Some(Err(text)) => return Ok(err_pair(rt, "QuotaExceededError", &text)),
        Some(Ok(room)) if tbytes > room => {
            let text = format!("Failed to execute 'postMessage': the messages waiting for this worker would hold more than {} bytes.", super::natives_worker::MAX_FLIGHT_BYTES);
            return Ok(err_pair(rt, "QuotaExceededError", &text));
        }
        // (what is transferred is added to the clone after its size limit was checked)
        Some(Ok(room)) => room - tbytes,
        None => super::natives_clone::CLONE_LIMIT,
    };
    let chan = super::natives_clone::Channel { worker: id, to_worker: true };
    match super::natives_clone::clone_out(rt, cx, arg(args, 1), arg(args, 2), tok, chan, limit, 0) {
        Ok(d) => {
            let key = cx.st.borrow().clone.ports.key;
            cx.st.borrow_mut().page.worker_post(id, d, key);
            Ok(Value::Null)
        }
        Err((name, text)) => Ok(err_pair(rt, name, &text)),
    }
}

/// `workerEnded()`: ids of workers that ended by themselves since the last call.
fn n_worker_ended(rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    let ids = cx.st.borrow_mut().page.take_workers_ended();
    let vals: Vec<Value> = ids.into_iter().map(|i| Value::Number(i as f64)).collect();
    Ok(rt.array(&vals))
}

/// `workerStop(id)`: `terminate()`.
fn n_worker_stop(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let id = rt.to_number(arg(args, 0)) as u32;
    cx.st.borrow_mut().page.worker_terminate(id);
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[("workerNew", 3, n_worker_new), ("workerPost", 5, n_worker_post), ("workerStop", 1, n_worker_stop), ("workerEnded", 0, n_worker_ended)];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
