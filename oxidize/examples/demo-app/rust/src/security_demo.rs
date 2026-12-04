//! Routes for the security E2E checks (`tests/mode_b_e2e.sh`,
//! `tests/scope_e2e.sh`, `tests/fastpath_e2e.sh`): each one is the target of
//! an attack that must fail.

use oxidize::prelude::*;

fn user_of(req: &Request) -> String {
    req.user
        .as_ref()
        .map(|u| u.identifier.clone())
        .unwrap_or_else(|| "anonymous".into())
}

/// Guarded; `App\EventListener\ReflectingDenyListener` answers its path with
/// a 403 that reflects `?deny=` raw. A forged `opened` frame in that answer
/// must never open the scope (it would run this handler as "admin").
#[route("/rust/reflect/admin", methods = ["GET"], name = "rust_reflect_admin")]
#[is_granted("ROLE_ADMIN")]
fn reflect_admin(req: Request) -> String {
    format!("Welcome, {}", user_of(&req))
}

/// No `#[is_granted]`, but `access_control` (`^/rust/reports`, ROLE_ADMIN in
/// security.yaml) covers it: 401 for anonymous in mode B as in mode A.
#[route("/rust/reports/summary", methods = ["GET"], name = "rust_reports_summary")]
fn reports_summary(req: Request) -> String {
    format!("Reports for {}", user_of(&req))
}

/// No `#[is_granted]`: `access_control` makes `^/rust/sec/pub/[a-z]+\z`
/// public and the rest of `^/rust/sec/pub` ROLE_ADMIN. `/rust/sec/pub/abc%0A`
/// (a decoded newline) matches no `\z` rule in PCRE: 401 for anonymous, as in
/// mode A (security review 2 HIGH 2, LOW 1).
#[route("/rust/sec/pub/{name}", methods = ["GET"], name = "sec_pub")]
fn sec_pub(name: String, req: Request) -> String {
    format!("pub {name:?} for {}", user_of(&req))
}

/// No `#[is_granted]`: `access_control` protects POST on
/// `^/rust/sec/admin-post` (ROLE_ADMIN). With `X-HTTP-Method-Override: PATCH`
/// or `_method=PATCH` Symfony would judge a PATCH (no rule) while this POST
/// handler runs: refused with 400 (security review 2 HIGH 1).
#[route("/rust/sec/admin-post/delete", methods = ["POST"], name = "sec_admin_post")]
fn sec_admin_post(req: Request) -> String {
    format!("deleted by {}", user_of(&req))
}

// Route pairs where Symfony and Rust pick different routes for one URL
// (security review HIGH 4). Symfony matches in name order (sec_item_show
// before sec_items_admin) on the decoded path; axum prefers static segments
// on the raw path. The authorization must be the one of the route Rust runs.

#[route("/rust/sec/items/{id}", methods = ["GET"], name = "sec_item_show")]
fn sec_item_show(id: String) -> String {
    format!("item {id}")
}

/// `/rust/sec/items/admin`: Symfony matches `sec_item_show` (open) first.
#[route("/rust/sec/items/admin", methods = ["GET"], name = "sec_items_admin")]
#[is_granted("ROLE_ADMIN")]
fn sec_items_admin(req: Request) -> String {
    format!("Items admin for {}", user_of(&req))
}

#[route("/rust/sec/docs/public", methods = ["GET"], name = "sec_doc_public")]
fn sec_doc_public() -> &'static str {
    "public doc"
}

/// `/rust/sec/docs/%70ublic`: axum runs this one (slug "public"); Symfony
/// decodes the path and matches `sec_doc_public` (open).
#[route("/rust/sec/docs/{slug}", methods = ["GET"], name = "sec_doc_show")]
#[is_granted("ROLE_USER")]
fn sec_doc_show(slug: String, req: Request) -> String {
    format!("Private doc {slug} for {}", user_of(&req))
}

/// Mode A fast path: only the guarded route is fast; Symfony's router (run
/// for its authorization) matches `fast_sec_item_show` first.
#[route("/fast/sec/items/{id}", methods = ["GET"], name = "fast_sec_item_show")]
fn fast_sec_item_show(id: String) -> String {
    format!("item {id}")
}

#[route("/fast/sec/items/admin", methods = ["GET"], name = "fast_sec_items_admin", fast)]
#[is_granted("ROLE_ADMIN")]
fn fast_sec_items_admin(req: Request) -> String {
    format!("Fast items admin for {}", user_of(&req))
}
