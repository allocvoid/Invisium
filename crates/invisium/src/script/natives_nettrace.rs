//! `INVIS_NET_TRACE=1`: one line on stderr for every response body script reads, and for
//! every binary request body it sends (`js/45_nettrace.js` builds the line: how it was read,
//! method, host and path without the query, status, types, lengths). Here the line gets the
//! length and the first 16 bytes of the body. Off by default.

use super::natives::{arg, def, Cx, NRes, Native};
use invisium_js::{Runtime, Value};
use std::rc::Rc;
use std::sync::OnceLock;

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("INVIS_NET_TRACE").is_ok_and(|v| v.trim() == "1"))
}

/// ` len=N first=hex...` for a body (at most 16 bytes shown), or ` len=- (text)` for a string.
pub(crate) fn body_note(bytes: Option<&[u8]>) -> String {
    match bytes {
        Some(b) => {
            let mut s = format!(" len={} first=", b.len());
            for x in &b[..b.len().min(16)] {
                s.push_str(&format!("{x:02x}"));
            }
            s
        }
        None => " len=- (text)".to_string(),
    }
}

fn n_trace_on(_rt: &mut Runtime, _cx: &Cx, _args: &[Value]) -> NRes {
    Ok(Value::Bool(on()))
}

/// netTrace(line, body): prints the line and a note on the body (an ArrayBuffer, a view or
/// anything else).
fn n_trace(rt: &mut Runtime, _cx: &Cx, args: &[Value]) -> NRes {
    if on() {
        let line = rt.to_string_lossy(arg(args, 0));
        let note = rt.with_bytes(arg(args, 1), |b| body_note(Some(b))).unwrap_or_else(|| body_note(None));
        eprintln!("[net-trace] {line}{note}");
    }
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[("netTraceOn", 0, n_trace_on), ("netTrace", 2, n_trace)];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
