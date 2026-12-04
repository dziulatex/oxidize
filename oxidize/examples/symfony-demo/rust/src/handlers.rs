//! The ported Symfony Demo endpoints. Compiled into the PHP extension (mode A,
//! `lib.rs`) and into the native server (mode B, `bin/server.rs`) unchanged.
//!
//! Each one has a PHP twin that stays in the app, so both can be compared
//! (tests/parity.php):
//!
//! | Rust route                         | PHP route (unchanged)            |
//! |------------------------------------|----------------------------------|
//! | `/{_locale}/rust/blog/search.json` | `/{_locale}/blog/search.json` (*) |
//! | `/{_locale}/rust/blog/rss.xml`     | `/{_locale}/blog/rss.xml`        |
//! | `/{_locale}/rust/blog/page/{page}` | `/{_locale}/blog/page/{page}`    |
//! | `/{_locale}/rust/admin/post/`      | `/{_locale}/admin/post/`         |
//!
//! (*) added by the overlay: the JSON search of earlier Symfony Demo versions.

use crate::dates::DateTime;
use crate::store::{db, Db};
use oxidize::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

/// `App\Pagination\Paginator::PAGE_SIZE`.
const PAGE_SIZE: i64 = 10;

/// The locale is the first path segment. Route placeholders starting with `_`
/// never reach Rust in mode A (the bundle drops them), so `{_locale}` is read
/// from the path, the same way in both modes.
fn locale(req: &Request) -> String {
    req.path
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or("en")
        .to_string()
}

/// `Symfony\Component\HttpFoundation\Request::getSchemeAndHttpHost()` for an app
/// without trusted proxies: the Rust `Request` carries no scheme, and the demo is
/// served over plain HTTP here.
fn base_url(req: &Request) -> String {
    format!("http://{}", req.header("host").unwrap_or("localhost"))
}

/// Twig's `html` escaping strategy (`htmlspecialchars(ENT_QUOTES | ENT_SUBSTITUTE)`),
/// which also applies to `*.xml.twig` templates.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#039;"),
            c => out.push(c),
        }
    }
    out
}

/// Translations do not change without a deploy: each process asks Symfony's
/// translator once per (locale, id) and keeps the answer. In mode A that is
/// once per php-fpm worker; in mode B once per server.
fn trans(ctx: &Ctx, locale: &str, id: &str) -> Result<String, HttpError> {
    static CACHE: Mutex<Option<HashMap<(String, String), String>>> = Mutex::new(None);
    let key = (locale.to_string(), id.to_string());
    if let Some(hit) = CACHE
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(&key).cloned())
    {
        return Ok(hit);
    }
    let text: String = ctx
        .service("translator")?
        .call("trans", (id, json!({}), Value::Null, locale))?;
    CACHE
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(key, text.clone());
    Ok(text)
}

/// Workaround for a mode B gap (see the case study, "Bugs and gaps"): the
/// php-fpm request scope presets `_controller` and `_route`, so Symfony's router
/// never matches and the request has no `_route_params` and no `_locale`.
/// Templates that link to the current route (`path(app.current_route,
/// app.current_route_parameters)`, the Demo's language selector) then fail, and
/// Twig renders in the default locale. Before rendering, a small PHP service of
/// the app (`App\Oxidize\ScopeRouteAttributes`) puts back what the router and
/// the LocaleListener would have set. In mode A it returns at once (the router
/// ran as usual): one PHP call.
#[php_service("App\\Oxidize\\ScopeRouteAttributes")]
pub trait ScopeRouteAttributes: Send + Sync {
    fn restore(&self, locale: &str, params: &Value) -> Result<bool, ServiceError>;
}

fn restore_route_attributes(ctx: &Ctx, req: &Request, params: Value) -> Result<(), HttpError> {
    let fixer: ScopeRouteAttributesService = ctx.get()?;
    fixer.restore(&locale(req), &params)?;
    Ok(())
}

fn date(s: &str) -> Result<DateTime, HttpError> {
    DateTime::parse(s).ok_or_else(|| HttpError::new(500, format!("bad timestamp {s:?}")))
}

// ---------------------------------------------------------------------------
// Queries: the SQL Doctrine runs for PostRepository::findLatest() and
// findBySearchQuery(), written out.

#[derive(Deserialize)]
struct PostRow {
    id: i64,
    title: String,
    slug: String,
    summary: String,
    published_at: String,
    author_name: String,
    author_email: String,
}

#[derive(Deserialize)]
struct TagRow {
    post_id: i64,
    name: String,
}

#[derive(Deserialize)]
struct Count {
    n: i64,
}

#[derive(Deserialize)]
struct IdRow {
    id: i64,
}

const POST_COLUMNS: &str = "SELECT p.id, p.title, p.slug, p.summary, p.published_at, \
     u.full_name AS author_name, u.email AS author_email \
     FROM symfony_demo_post p INNER JOIN symfony_demo_user u ON u.id = p.author_id";

struct Latest {
    posts: Vec<(PostRow, Vec<String>)>,
    total: i64,
    tag_name: Option<String>,
}

/// `PostRepository::findLatest($page, $tag)` + `App\Pagination\Paginator`.
fn find_latest(db: &Db, page: i64, tag: Option<&str>) -> Result<Latest, HttpError> {
    // BlogController::index(): an unknown tag means no tag filter.
    let tag = match tag {
        Some(name) => db
            .rows::<IdRow>(
                "SELECT id FROM symfony_demo_tag WHERE name = ? LIMIT 1",
                &[name.into()],
            )?
            .into_iter()
            .next()
            .map(|r| (r.id, name.to_string())),
        None => None,
    };
    let now = DateTime::now_utc().sql();
    let (filter, mut params): (&str, Vec<Value>) = match &tag {
        Some((id, _)) => (
            " WHERE p.published_at <= ? AND EXISTS (SELECT 1 FROM symfony_demo_post_tag pt \
             WHERE pt.post_id = p.id AND pt.tag_id = ?)",
            vec![now.into(), (*id).into()],
        ),
        None => (" WHERE p.published_at <= ?", vec![now.into()]),
    };
    let total = db
        .rows::<Count>(
            &format!("SELECT COUNT(*) AS n FROM symfony_demo_post p{filter}"),
            &params,
        )?
        .first()
        .map_or(0, |c| c.n);
    params.push(((page - 1) * PAGE_SIZE).into());
    let rows: Vec<PostRow> = db.rows(
        &format!("{POST_COLUMNS}{filter} ORDER BY p.published_at DESC LIMIT {PAGE_SIZE} OFFSET ?"),
        &params,
    )?;
    let mut tags = tags_of(db, &rows)?;
    let posts = rows
        .into_iter()
        .map(|p| {
            let t = tags.remove(&p.id).unwrap_or_default();
            (p, t)
        })
        .collect();
    Ok(Latest {
        posts,
        total,
        tag_name: tag.map(|(_, name)| name),
    })
}

/// Tag names per post, ordered by name (`#[ORM\OrderBy(['name' => 'ASC'])]`).
fn tags_of(db: &Db, posts: &[PostRow]) -> Result<HashMap<i64, Vec<String>>, HttpError> {
    let mut out: HashMap<i64, Vec<String>> = HashMap::new();
    if posts.is_empty() {
        return Ok(out);
    }
    let marks = vec!["?"; posts.len()].join(", ");
    let ids: Vec<Value> = posts.iter().map(|p| p.id.into()).collect();
    let rows: Vec<TagRow> = db.rows(
        &format!(
            "SELECT pt.post_id, t.name FROM symfony_demo_post_tag pt \
             INNER JOIN symfony_demo_tag t ON t.id = pt.tag_id \
             WHERE pt.post_id IN ({marks}) ORDER BY t.name ASC"
        ),
        &ids,
    )?;
    for r in rows {
        out.entry(r.post_id).or_default().push(r.name);
    }
    Ok(out)
}

/// `PostRepository::extractSearchTerms()`: whitespace runs collapsed, split on
/// spaces, duplicates removed, terms shorter than 2 characters ignored. (PHP
/// counts grapheme clusters, this counts code points: they differ only for
/// combining characters.)
fn search_terms(q: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for t in q.split_ascii_whitespace() {
        if !terms.iter().any(|x| x == t) {
            terms.push(t.to_string());
        }
    }
    terms.retain(|t| t.chars().count() >= 2);
    terms
}

// ---------------------------------------------------------------------------
// 1. The JSON search (`GET /{_locale}/rust/blog/search.json?q=...`).

#[derive(Serialize)]
struct Hit {
    title: String,
    date: String,
    author: String,
    summary: String,
    url: String,
}

#[route("/{_locale}/rust/blog/search.json", methods = ["GET"], name = "rust_blog_search")]
fn search(req: Request, ctx: &Ctx) -> Result<Json<Vec<Hit>>, HttpError> {
    let terms = search_terms(req.query("q").unwrap_or(""));
    if terms.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let locale = locale(&req);
    let filter = vec!["p.title LIKE ?"; terms.len()].join(" OR ");
    let params: Vec<Value> = terms.iter().map(|t| format!("%{t}%").into()).collect();
    let rows: Vec<PostRow> = db(ctx).rows(
        &format!("{POST_COLUMNS} WHERE {filter} ORDER BY p.published_at DESC LIMIT {PAGE_SIZE}"),
        &params,
    )?;
    let hits = rows
        .into_iter()
        .map(|p| {
            Ok(Hit {
                date: date(&p.published_at)?.short(),
                url: format!("/{locale}/blog/posts/{}", p.slug),
                title: p.title,
                author: p.author_name,
                summary: p.summary,
            })
        })
        .collect::<Result<_, HttpError>>()?;
    Ok(Json(hits))
}

// ---------------------------------------------------------------------------
// 2. The RSS feed (`GET /{_locale}/rust/blog/rss.xml`), built in Rust:
//    the same document as templates/blog/index.xml.twig.

#[route("/{_locale}/rust/blog/rss.xml", methods = ["GET"], name = "rust_blog_rss")]
fn rss(req: Request, ctx: &Ctx) -> Result<Response, HttpError> {
    let locale = locale(&req);
    let db = db(ctx);
    let latest = find_latest(&db, 1, req.query("tag"))?;
    let base = base_url(&req);
    let now = DateTime::now_utc();
    let last_build = match latest.posts.last() {
        Some((p, _)) => date(&p.published_at)?,
        None => now,
    };
    let mut x = String::with_capacity(8 * 1024);
    x.push_str(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<rss version=\"2.0\">\n    <channel>\n",
    );
    let field = |x: &mut String, indent: &str, tag: &str, value: &str| {
        x.push_str(&format!("{indent}<{tag}>{}</{tag}>\n", escape(value)));
    };
    field(
        &mut x,
        "        ",
        "title",
        &trans(ctx, &locale, "rss.title")?,
    );
    field(
        &mut x,
        "        ",
        "description",
        &trans(ctx, &locale, "rss.description")?,
    );
    field(&mut x, "        ", "pubDate", &now.rfc2822());
    field(&mut x, "        ", "lastBuildDate", &last_build.rfc2822());
    field(
        &mut x,
        "        ",
        "link",
        &format!("{base}/{locale}/blog/"),
    );
    field(&mut x, "        ", "language", &locale);
    for (p, tags) in &latest.posts {
        let link = format!("{base}/{locale}/blog/posts/{}", p.slug);
        x.push_str("\n            <item>\n");
        let i = "                ";
        field(&mut x, i, "title", &p.title);
        field(&mut x, i, "description", &p.summary);
        field(&mut x, i, "link", &link);
        field(&mut x, i, "guid", &link);
        field(&mut x, i, "pubDate", &date(&p.published_at)?.rfc2822());
        field(&mut x, i, "author", &p.author_email);
        for t in tags {
            field(&mut x, "                    ", "category", t);
        }
        x.push_str("            </item>\n");
    }
    x.push_str("    </channel>\n</rss>\n");
    Ok(Response::new(200, x)
        .with_header("content-type", "text/xml; charset=UTF-8")
        .with_header("cache-control", "public, s-maxage=10"))
}

// ---------------------------------------------------------------------------
// 3. The paginated post list (`GET /{_locale}/rust/blog/page/{page}`): the query
//    in Rust, the page rendered by the app's own Twig template.

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PaginatorView {
    results: Vec<Value>,
    current_page: i64,
    last_page: i64,
    page_size: i64,
    num_results: i64,
    has_previous_page: bool,
    previous_page: i64,
    has_next_page: bool,
    next_page: i64,
    has_to_paginate: bool,
}

fn post_view(p: &PostRow, tags: &[String]) -> Value {
    json!({
        "id": p.id,
        "title": p.title,
        "slug": p.slug,
        "summary": p.summary,
        "publishedAt": p.published_at,
        "author": { "fullName": p.author_name, "email": p.author_email },
        "tags": tags.iter().map(|t| json!({ "name": t })).collect::<Vec<_>>(),
    })
}

fn blog_page(req: &Request, ctx: &Ctx, page: Option<i64>) -> Result<Response, HttpError> {
    let route_params = match page {
        Some(p) => json!({ "page": p.to_string() }),
        None => json!({}),
    };
    let page = page.unwrap_or(1);
    let latest = find_latest(&db(ctx), page, req.query("tag"))?;
    let last_page = (latest.total + PAGE_SIZE - 1) / PAGE_SIZE;
    let paginator = PaginatorView {
        results: latest.posts.iter().map(|(p, t)| post_view(p, t)).collect(),
        current_page: page,
        last_page,
        page_size: PAGE_SIZE,
        num_results: latest.total,
        has_previous_page: page > 1,
        previous_page: (page - 1).max(1),
        has_next_page: page < last_page,
        next_page: last_page.min(page + 1),
        has_to_paginate: latest.total > PAGE_SIZE,
    };
    restore_route_attributes(ctx, req, route_params)?;
    let html = ctx.render(
        "blog/index.html.twig",
        &json!({ "paginator": paginator, "tagName": latest.tag_name }),
    )?;
    Ok(Response::new(200, html)
        .with_header("content-type", "text/html; charset=UTF-8")
        .with_header("cache-control", "public, s-maxage=10"))
}

#[route("/{_locale}/rust/blog/page/{page}", methods = ["GET"], name = "rust_blog_page")]
fn blog_index_paginated(page: u32, req: Request, ctx: &Ctx) -> Result<Response, HttpError> {
    // Requirement::POSITIVE_INT on the PHP route.
    if page == 0 {
        return Err(HttpError::not_found("No route found"));
    }
    blog_page(&req, ctx, Some(page as i64))
}

#[route("/{_locale}/rust/blog/", methods = ["GET"], name = "rust_blog_index")]
fn blog_index(req: Request, ctx: &Ctx) -> Result<Response, HttpError> {
    blog_page(&req, ctx, None)
}

// ---------------------------------------------------------------------------
// 4. The admin post list (`GET /{_locale}/rust/admin/post/`): guarded by the
//    app's `access_control` (ROLE_ADMIN), not by an attribute, so the same rule
//    protects it in mode A (Symfony's firewall) and in mode B (the server reads
//    the rules from the bundle).

#[derive(Deserialize, Serialize)]
struct AdminPostRow {
    id: i64,
    title: String,
    #[serde(rename(serialize = "publishedAt"))]
    published_at: String,
}

#[route("/{_locale}/rust/admin/post/", methods = ["GET"], name = "rust_admin_post_index")]
fn admin_post_index(req: Request, ctx: &Ctx) -> Result<Response, HttpError> {
    let user = ctx
        .current_user()?
        .ok_or_else(|| HttpError::new(401, "Full authentication is required"))?;
    // PostRepository::findBy(['author' => $user], ['publishedAt' => 'DESC']).
    let posts: Vec<AdminPostRow> = db(ctx).rows(
        "SELECT p.id, p.title, p.published_at FROM symfony_demo_post p \
         INNER JOIN symfony_demo_user u ON u.id = p.author_id \
         WHERE u.username = ? ORDER BY p.published_at DESC",
        &[user.identifier.into()],
    )?;
    restore_route_attributes(ctx, &req, json!({}))?;
    let html = ctx.render("admin/blog/index.html.twig", &json!({ "posts": posts }))?;
    Ok(Response::new(200, html).with_header("content-type", "text/html; charset=UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_terms_like_the_repository() {
        assert_eq!(
            search_terms("  lorem   ipsum lorem a "),
            vec!["lorem", "ipsum"]
        );
        assert!(search_terms(" a b ").is_empty());
        assert_eq!(search_terms("zé"), vec!["zé"]);
    }

    #[test]
    fn escapes_like_twig() {
        assert_eq!(
            escape(r#"a&b<c>"d"'e"#),
            "a&amp;b&lt;c&gt;&quot;d&quot;&#039;e"
        );
    }

    #[test]
    fn locale_is_the_first_segment() {
        let req = Request {
            path: "/fr/rust/blog/rss.xml".into(),
            ..Default::default()
        };
        assert_eq!(locale(&req), "fr");
    }
}
