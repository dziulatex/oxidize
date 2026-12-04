//! The native request pipeline shared by mode B (oxidize-server) and the mode
//! A fast path: Rust request listeners, the handler, Rust response listeners,
//! in Symfony's order (higher priority first). Symfony's own listeners do not
//! run here.

use crate::listeners::{self, ListenerFn, ResponseEvent};
use crate::registry::{self, Route};
use crate::{Request, Response, ServiceBackend};
use std::collections::BTreeMap;

pub fn run(route_name: &str, req: Request, backend: &dyn ServiceBackend) -> Response {
    let mut all = listeners::listeners();
    all.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.name.cmp(b.name)));
    for l in all
        .iter()
        .filter(|l| matches!(l.handler, ListenerFn::Request(_)))
    {
        match listeners::on_request(l.name, &req, backend) {
            Ok(Some(res)) => return response_listeners(&all, req, res, backend),
            Ok(None) => {}
            Err(e) => return error_response(&e),
        }
    }
    let res = match registry::dispatch(route_name, req.clone(), backend) {
        Ok(res) => res,
        Err(e) => error_response(&e.to_string()),
    };
    response_listeners(&all, req, res, backend)
}

fn response_listeners(
    all: &[&'static listeners::Listener],
    req: Request,
    res: Response,
    backend: &dyn ServiceBackend,
) -> Response {
    let mut res = res;
    for l in all
        .iter()
        .filter(|l| matches!(l.handler, ListenerFn::Response(_)))
    {
        match listeners::on_response(
            l.name,
            ResponseEvent {
                request: req.clone(),
                response: res.clone(),
            },
            backend,
        ) {
            Ok(next) => res = next,
            Err(e) => return error_response(&e),
        }
    }
    res
}

/// A generic 500; the detail goes to stderr (the PHP/server log), not to the client.
pub fn error_response(message: &str) -> Response {
    crate::log::error(message);
    Response::new(500, r#"{"error":"Internal Server Error"}"#)
        .with_header("content-type", "application/json")
}

/// Matches `path` against a route pattern; `{name}` captures one segment.
pub fn match_path(pattern: &str, path: &str) -> Option<BTreeMap<String, String>> {
    let mut params = BTreeMap::new();
    let mut p = pattern.trim_matches('/').split('/');
    let mut s = path.trim_matches('/').split('/');
    loop {
        match (p.next(), s.next()) {
            (None, None) => return Some(params),
            (Some(pat), Some(seg)) => {
                if let Some(name) = pat.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
                    if seg.is_empty() {
                        return None;
                    }
                    params.insert(name.to_string(), percent_decode_segment(seg));
                } else if pat != seg {
                    return None;
                }
            }
            _ => return None,
        }
    }
}

fn percent_decode_segment(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) =
                u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16)
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn method_allowed(route: &Route, method: &str) -> bool {
    route.methods.is_empty()
        || route.methods.iter().any(|m| m.eq_ignore_ascii_case(method))
        || (method.eq_ignore_ascii_case("HEAD")
            && route.methods.iter().any(|m| m.eq_ignore_ascii_case("GET")))
}

/// The fast route for a request, if any: routes marked `fast`, method allowed,
/// the most specific pattern (most literal segments) wins.
pub fn match_fast(method: &str, path: &str) -> Option<(&'static Route, BTreeMap<String, String>)> {
    registry::routes()
        .into_iter()
        .filter(|r| r.fast && method_allowed(r, method))
        .filter_map(|r| match_path(r.path, path).map(|params| (r, params)))
        .max_by_key(|(r, _)| {
            r.path
                .split('/')
                .filter(|seg| !seg.starts_with('{'))
                .count()
        })
}
