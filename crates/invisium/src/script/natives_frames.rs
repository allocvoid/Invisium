//! Native primitives behind the windows of other documents (`window.parent`, `window.top`,
//! `iframe.contentWindow`, a message's `source`): they can be sent messages, and asked whether
//! they are closed and how many frames they have, and nothing else. See `page_frame_msgs.rs`.

use super::natives::{arg, def, opt_node, Cx, NRes, Native};
use super::natives_clone::ports::port_chan;
use super::natives_clone::{clone_out, refusal};
use crate::dom::{NodeId, NO_NODE};
use crate::page::frame_msgs::{parse_target, Dest, FrameMsg, Target, FLOOD_WARNING, MAX_OUT_BYTES, MAX_ROUTE};
use crate::page::Page;
use invisium_js::{Runtime, Value};
use std::rc::Rc;

/// `frameDepth()`: how many documents this one is framed in (0 for a tab's own document).
fn n_frame_depth(_rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    Ok(Value::Number(cx.st.borrow().page.frame_depth as f64))
}

/// A route down from script: [frame element of this document, node ids below it ...].
/// `None` if it is not one.
fn route(rt: &mut Runtime, cx: &Cx, v: Value) -> Option<Vec<NodeId>> {
    let len = rt.get(v, "length").map(|l| rt.to_number(l)).unwrap_or(0.0);
    if !(len >= 1.0 && len <= MAX_ROUTE as f64) {
        return None;
    }
    let first = rt.get_index(v, 0).ok()?;
    let first = opt_node(rt, cx, first).ok().filter(|n| *n != NO_NODE)?;
    let mut out = vec![first];
    for i in 1..len as u32 {
        let x = rt.get_index(v, i).map(|x| rt.to_number(x)).unwrap_or(f64::NAN);
        if !(x.is_finite() && x >= 0.0 && x < u32::MAX as f64) {
            return None;
        }
        out.push(x as NodeId);
    }
    Some(out)
}

/// The document a route leads to, if it is there now.
fn walk<'p>(page: &'p Page, path: &[NodeId]) -> Option<&'p Page> {
    let mut p = page;
    for &n in path {
        if !p.document().is_valid(n) || !p.document().is_connected(n) {
            return None;
        }
        p = &p.frames.get(&n)?.page;
    }
    Some(p)
}

/// `frameTarget(text)`: the `targetOrigin` of a `postMessage` checked: the text, or null if it
/// is not `*`, `/` or an absolute address (script throws a `SyntaxError` then).
fn n_frame_target(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let t = rt.to_string_lossy(arg(args, 0));
    let ok = {
        let st = cx.st.borrow();
        parse_target(&st.page.join, &t, "null").is_some()
    };
    Ok(if ok { rt.string(&t) } else { Value::Null })
}

/// The window `up` levels above this document, or (`up` 0) the one down the route `path`.
fn dest(rt: &mut Runtime, cx: &Cx, up: Value, path: Value) -> Option<Dest> {
    let up = rt.to_number(up);
    if up >= 1.0 && up <= 255.0 {
        Some(Dest::Up(up as u8))
    } else {
        route(rt, cx, path).map(Dest::Down)
    }
}

/// What a message to `dest` for target text `text` would meet now: `Err` with a refusal to
/// throw, `Ok(None)` if it is not sent at all (nobody there, a target nobody can have, or no
/// room: then the flood warning is given once), else the sender's origin, the target, whether
/// the sender is one of the browser's own documents, its port key, and the bytes it may hold.
type Plan = (String, Target, bool, u32, usize);
fn plan(cx: &Cx, d: &Dest, text: &str) -> Result<Option<Plan>, String> {
    let mut st = cx.st.borrow_mut();
    let st = &mut *st;
    let p = &mut st.page;
    // the sender's origin is what this side knows of its document, never what script says
    let origin = p.origin();
    let Some(target) = parse_target(&p.join, text, &origin) else {
        return Err(format!("Failed to execute 'postMessage' on 'Window': Invalid target origin '{text}' in a call to 'postMessage'."));
    };
    let reachable = match d {
        Dest::Up(k) => *k <= p.frame_depth,
        Dest::Down(path) => p.document().is_valid(path[0]) && p.document().is_connected(path[0]),
    };
    if !reachable || target == Target::Never {
        return Ok(None);
    }
    let Some(room) = p.msg_room() else {
        if p.flood_warned() {
            st.log(super::ConsoleLevel::Warn, FLOOD_WARNING.to_string());
        }
        return Ok(None);
    };
    Ok(Some((origin, target, p.is_internal(), st.clone.ports.key, room)))
}

/// `frameRoom(up, path, targetOrigin)`: true if a message there would be sent now. Checked
/// before anything is cloned; false (nothing cloned, nothing transferred) when it would not.
fn n_frame_room(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(d) = dest(rt, cx, arg(args, 0), arg(args, 1)) else { return Ok(Value::Bool(false)) };
    let text = rt.to_string_lossy(arg(args, 2));
    Ok(Value::Bool(matches!(plan(cx, &d, &text), Ok(Some(_)))))
}

/// `framePost(up, path, value, transfer, tok, transferBytes, targetOrigin)`: a message to the
/// document `up` levels above this one, or (`up` 0) down the frame route `path`. Cloned now
/// (under clone token `tok`, its MessagePorts listed already), queued for the documents' pumps.
/// Null; false if it was not sent (nothing transferred); or [exception name, text].
fn n_frame_post(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(d) = dest(rt, cx, arg(args, 0), arg(args, 1)) else {
        return Ok(refusal(rt, "DataCloneError", "The window is not one a message can be sent to."));
    };
    let tbytes = rt.to_number(arg(args, 5));
    let tbytes = if tbytes.is_finite() && tbytes > 0.0 { tbytes as usize } else { 0 };
    let text = rt.to_string_lossy(arg(args, 6));
    let (origin, target, internal, key, room) = match plan(cx, &d, &text) {
        Err(t) => return Ok(refusal(rt, "SyntaxError", &t)),
        Ok(None) => return Ok(Value::Bool(false)),
        Ok(Some(p)) => p,
    };
    let limit = room.min(MAX_OUT_BYTES);
    // too big for what may still wait: a flood (dropped, warned); too big ever: refused
    let flooded = |cx: &Cx| {
        let mut st = cx.st.borrow_mut();
        if st.page.flood_warned() {
            st.log(super::ConsoleLevel::Warn, FLOOD_WARNING.to_string());
        }
    };
    let too_big = "The message is too large to be sent to another document.";
    if tbytes >= limit {
        if limit < MAX_OUT_BYTES {
            flooded(cx);
            return Ok(Value::Bool(false));
        }
        return Ok(refusal(rt, "DataCloneError", too_big));
    }
    let tok = rt.to_number(arg(args, 4)) as u32;
    let msg = match clone_out(rt, cx, arg(args, 2), arg(args, 3), tok, port_chan(key), limit - tbytes, 0) {
        Ok(m) => m,
        Err(("QuotaExceededError", _)) if limit < MAX_OUT_BYTES => {
            flooded(cx);
            return Ok(Value::Bool(false));
        }
        Err(("QuotaExceededError", _)) => return Ok(refusal(rt, "DataCloneError", too_big)),
        Err((name, text)) => return Ok(refusal(rt, name, &text)),
    };
    let m = FrameMsg { dest: d, down: 0, up_path: Vec::new(), msg, origin, target, from: key, internal, charge: None };
    let mut st = cx.st.borrow_mut();
    if !st.page.queue_out(m) && st.page.flood_warned() {
        st.log(super::ConsoleLevel::Warn, FLOOD_WARNING.to_string());
    }
    Ok(Value::Null)
}

/// `frameSameOrigin(up, path)`: the document at the other end is of this document's own
/// (non-opaque) origin: where a browser would give full access, which this engine cannot.
fn n_frame_same_origin(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(d) = dest(rt, cx, arg(args, 0), arg(args, 1)) else { return Ok(Value::Bool(false)) };
    let st = cx.st.borrow();
    let p = &st.page;
    let own = p.origin();
    let other = match &d {
        Dest::Up(k) => p.xdoc.above.get(*k as usize - 1).cloned(),
        Dest::Down(path) => walk(p, path).map(|q| q.origin()).or_else(|| initial_blank_origin(p, path)),
    };
    Ok(Value::Bool(own != "null" && other.as_deref() == Some(own.as_str())))
}

/// A frame of this document whose document is not there yet (script has just inserted it, or
/// its address is still loading) shows the initial blank document, which has the origin of
/// the document that made it unless a sandbox makes it opaque: what a browser gives script
/// that reads the frame's window at once.
fn initial_blank_origin(p: &Page, path: &[NodeId]) -> Option<String> {
    use crate::page::frame_msgs::{parse_sandbox, sandbox_allows, sandbox_join, SB_SAME_ORIGIN};
    let &[n] = path else { return None };
    let doc = p.document();
    if !doc.is_valid(n) || !doc.is_connected(n) || doc.tag(n) != crate::atom::a::IFRAME || p.frames.contains_key(&n) {
        return None;
    }
    let sandbox = sandbox_join(p.xdoc.sandbox, doc.attr(n, crate::atom::Atom::new("sandbox")).map(parse_sandbox));
    sandbox_allows(sandbox, SB_SAME_ORIGIN).then(|| p.origin())
}

/// `frameChild(path, i)`: the node id (in its own document) of the `i`-th frame, in tree
/// order, of the document at the end of the route; -1 if there is none.
fn n_frame_child(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(path) = route(rt, cx, arg(args, 0)) else { return Ok(Value::Number(-1.0)) };
    let i = rt.to_number(arg(args, 1));
    if !(i >= 0.0 && i < 4096.0) {
        return Ok(Value::Number(-1.0));
    }
    let st = cx.st.borrow();
    let Some(q) = walk(&st.page, &path) else { return Ok(Value::Number(-1.0)) };
    let doc = q.document();
    let found = doc.descendants(doc.document_element()).filter(|n| q.frames.contains_key(n)).nth(i as usize);
    Ok(Value::Number(found.map_or(-1.0, |n| n as f64)))
}

/// `frameNavigate(up, path, url)`: script set the location of another document's window. A
/// frame of this document is navigated as its `src` would be (web addresses only); every
/// other window is left where it is, said once on the console. True if it navigates.
fn n_frame_navigate(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let d = dest(rt, cx, arg(args, 0), arg(args, 1));
    let url = rt.to_string_lossy(arg(args, 2));
    let mut st = cx.st.borrow_mut();
    let st = &mut *st;
    let p = &mut st.page;
    if let Some(Dest::Down(path)) = &d {
        let n = path[0];
        let abs = p.resolve(&url).filter(|u| u.starts_with("http://") || u.starts_with("https://"));
        if let (1, Some(abs)) = (path.len(), abs) {
            if p.document().is_valid(n) && p.document().is_connected(n) && p.document().tag(n) == crate::atom::a::IFRAME {
                let by = p.origin();
                // (the frame's caps and the bound on queued requests hold: `navigate_frame`)
                return Ok(Value::Bool(p.navigate_frame(n, abs, None, by, None, None)));
            }
        }
    }
    if !std::mem::replace(&mut p.xdoc.nav_told, true) {
        st.log(super::ConsoleLevel::Warn, "A script tried to navigate a window of another document; it stays where it is.".to_string());
    }
    Ok(Value::Bool(false))
}

/// `frameOrigin()`: this document's serialized origin (`null` if opaque).
fn n_frame_origin(rt: &mut Runtime, cx: &Cx, _args: &[Value]) -> NRes {
    let o = cx.st.borrow().page.origin();
    Ok(rt.string(&o))
}

/// `frameSelfMeant(targetOrigin)`: a message this document posts to its own window is for it
/// (`*`, `/`, or its own non-opaque origin).
fn n_frame_self_meant(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let text = rt.to_string_lossy(arg(args, 0));
    let st = cx.st.borrow();
    let own = st.page.origin();
    let meant = text == "/" || matches!(parse_target(&st.page.join, &text, &own), Some(Target::Any)) || matches!(parse_target(&st.page.join, &text, &own), Some(Target::Origin(o)) if own != "null" && o == own);
    Ok(Value::Bool(meant))
}

/// `frameClosed(path)`: true if the frame route leads nowhere (its element left the document,
/// or a document on the way went away). A connected frame element whose document has not
/// arrived yet is not closed.
fn n_frame_closed(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(path) = route(rt, cx, arg(args, 0)) else { return Ok(Value::Bool(true)) };
    let st = cx.st.borrow();
    let p = &st.page;
    let (last, before) = path.split_last().unwrap_or((&NO_NODE, &[]));
    let closed = match walk(p, before) {
        Some(q) => !q.document().is_valid(*last) || !q.document().is_connected(*last),
        None => true,
    };
    Ok(Value::Bool(closed))
}

/// `frameLength(path)`: how many frames the document at the end of the route shows.
fn n_frame_length(rt: &mut Runtime, cx: &Cx, args: &[Value]) -> NRes {
    let Some(path) = route(rt, cx, arg(args, 0)) else { return Ok(Value::Number(0.0)) };
    let st = cx.st.borrow();
    Ok(Value::Number(walk(&st.page, &path).map_or(0, |q| q.frames.len()) as f64))
}

pub(crate) fn install(rt: &mut Runtime, n: Value, cx: &Rc<Cx>) {
    let table: &[(&str, u32, Native)] = &[
        ("frameDepth", 0, n_frame_depth),
        ("framePost", 7, n_frame_post),
        ("frameTarget", 1, n_frame_target),
        ("frameClosed", 1, n_frame_closed),
        ("frameLength", 1, n_frame_length),
        ("frameRoom", 3, n_frame_room),
        ("frameSameOrigin", 2, n_frame_same_origin),
        ("frameChild", 2, n_frame_child),
        ("frameNavigate", 3, n_frame_navigate),
        ("frameOrigin", 0, n_frame_origin),
        ("frameSelfMeant", 1, n_frame_self_meant),
    ];
    for &(name, arity, f) in table {
        def(rt, n, cx, name, arity, f);
    }
}
