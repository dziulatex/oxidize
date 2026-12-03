//! Talking to php-fpm over FastCGI: proxying requests and calling the
//! bundle's internal service endpoint.

use axum::body::Body;
use axum::http::{HeaderValue, Response as HttpResponse, StatusCode};
use fastcgi_client::{io, Client, Params, Request as FcgiRequest};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use tokio::net::TcpStream;

/// Where and how to reach the Symfony front controller.
#[derive(Clone, Debug)]
pub struct Fpm {
    pub addr: SocketAddr,
    /// Absolute path of `public/index.php` as php-fpm sees it.
    pub front_controller: String,
    /// Absolute path of `public/` as php-fpm sees it.
    pub document_root: String,
    /// Request scopes over FastCGI (`fpm_scope.rs`); `None` = every PHP call
    /// of a native route is its own internal request.
    pub scopes: Option<std::sync::Arc<crate::fpm_scope::FpmScopes>>,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How the Rust server reaches PHP: php-fpm over FastCGI, or an embedded engine.
/// Proxying, authorization replays and service calls all go through it.
pub trait PhpTransport: Send + Sync + std::fmt::Debug {
    fn send<'a>(
        &'a self,
        method: &'a str,
        uri: &'a str,
        headers: &'a [(String, String)],
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<FpmReply, String>>;

    /// For the startup log line.
    fn describe(&self) -> String;

    /// Keeps one PHP request open for a whole native Rust request (see
    /// `scope.rs`). `None` = not supported: every PHP call is its own request.
    fn open_scope(&self, _parts: crate::scope::ScopeParts) -> Option<Box<dyn crate::scope::PhpScope>> {
        None
    }

    /// Runs a PHP control operation (`scope::CONTROL_OPS`).
    fn control<'a>(&'a self, op: &'a str, _ctx: &'a crate::scope::ControlContext) -> crate::scope::ControlResult<'a> {
        Box::pin(async move { Err(format!("{op} is not supported by {}", self.describe())) })
    }
}

impl PhpTransport for Fpm {
    fn send<'a>(
        &'a self,
        method: &'a str,
        uri: &'a str,
        headers: &'a [(String, String)],
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<FpmReply, String>> {
        Box::pin(Fpm::send(self, method, uri, headers, body))
    }

    fn describe(&self) -> String {
        match &self.scopes {
            Some(s) => format!(
                "php-fpm {} (request scopes: up to {}, open timeout {} ms, limit {} ms)",
                self.addr,
                s.max_scopes,
                s.open_timeout.as_millis(),
                s.max_duration.as_millis()
            ),
            None => format!("php-fpm {}", self.addr),
        }
    }

    /// A lazily opened FastCGI request held for the native request; it falls
    /// back to per-call requests when it cannot be opened.
    fn open_scope(&self, parts: crate::scope::ScopeParts) -> Option<Box<dyn crate::scope::PhpScope>> {
        let scopes = self.scopes.clone()?;
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        Some(Box::new(crate::fpm_scope::FpmScope::new(self.clone(), scopes, parts, runtime)))
    }

    /// php-fpm: `reset_services`, `opcache_reset` and `clear_cache` run in one
    /// php-fpm worker through the internal endpoint (OPcache's memory is shared
    /// by the pool; a services reset only concerns that worker, and every
    /// php-fpm request starts with fresh services anyway). `reboot_kernel` and
    /// `restart_engine` become a graceful reload of the pool (USR2 to the
    /// master) when `OXIDIZE_FPM_PID_FILE` is set.
    fn control<'a>(&'a self, op: &'a str, ctx: &'a crate::scope::ControlContext) -> crate::scope::ControlResult<'a> {
        Box::pin(async move {
            match op {
                "reset_services" | "opcache_reset" | "clear_cache" => {
                    let secret = ctx.service_secret.as_deref().ok_or("php-fpm control needs OXIDIZE_SERVICE_SECRET")?;
                    let headers = vec![
                        ("content-type".to_string(), "application/json".to_string()),
                        (crate::services::SECRET_HEADER.to_string(), secret.to_string()),
                    ];
                    let payload = serde_json::json!({ "op": "control", "id": "php", "name": op }).to_string();
                    let reply = self.send("POST", crate::services::ENDPOINT, &headers, payload.into_bytes()).await?;
                    let v: serde_json::Value = serde_json::from_slice(&reply.body)
                        .map_err(|_| format!("service endpoint answered HTTP {}: {}", reply.status, String::from_utf8_lossy(&reply.body)))?;
                    match v["ok"].as_bool() {
                        Some(true) => Ok(vec![v["value"].as_str().map_or_else(|| v["value"].to_string(), str::to_string)]),
                        _ => Err(v["error"].as_str().unwrap_or("unknown error").to_string()),
                    }
                }
                "reboot_kernel" | "restart_engine" => {
                    let file = ctx.fpm_pid_file.as_deref().ok_or_else(|| {
                        format!("{op} with php-fpm needs OXIDIZE_FPM_PID_FILE (the master's pid file) for a graceful reload")
                    })?;
                    let pid = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
                    let pid: i32 = pid.trim().parse().map_err(|_| format!("{file} does not hold a pid"))?;
                    // SAFETY: plain syscall; a wrong pid only fails with ESRCH/EPERM.
                    if unsafe { libc::kill(pid, libc::SIGUSR2) } != 0 {
                        return Err(format!("cannot signal php-fpm master {pid}: {}", std::io::Error::last_os_error()));
                    }
                    Ok(vec![format!("graceful reload (USR2) sent to the php-fpm master, pid {pid}")])
                }
                other => Err(format!("unknown control operation \"{other}\"")),
            }
        })
    }
}

/// Raw result of a FastCGI exchange, split into status, headers and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FpmReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Fpm {
    fn params<'a>(&'a self, method: &'a str, uri: &'a str, query: &'a str) -> Params<'a> {
        Params::default()
            .request_method(method)
            .script_filename(self.front_controller.as_str())
            .script_name("/index.php")
            .document_root(self.document_root.as_str())
            .request_uri(uri)
            .document_uri("/index.php")
            .query_string(query)
            .server_name("localhost")
            .server_port(80)
            .remote_addr("127.0.0.1")
            .remote_port(0)
    }

    /// Sends one request; `headers` are HTTP request headers (name, value).
    pub async fn send(
        &self,
        method: &str,
        uri: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<FpmReply, String> {
        let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
        let _ = path;
        let mut params = self.params(method, uri, query).content_length(body.len());
        // Repeated headers become one param (cookies joined with "; ", as PHP expects).
        let mut merged: Vec<(String, String)> = Vec::new();
        for (name, value) in headers {
            let lower = name.to_ascii_lowercase();
            match merged.iter_mut().find(|(n, _)| *n == lower) {
                Some((_, v)) => {
                    v.push_str(if lower == "cookie" { "; " } else { ", " });
                    v.push_str(value);
                }
                None => merged.push((lower, value.clone())),
            }
        }
        for (lower, value) in merged {
            if lower == "content-type" {
                params = params.content_type(value);
            } else if lower != "content-length" && lower != "proxy" {
                // httpoxy: never forward a Proxy header as HTTP_PROXY.
                params = params.custom(format!("HTTP_{}", lower.replace('-', "_").to_ascii_uppercase()), value);
            }
        }
        let stream = TcpStream::connect(self.addr).await.map_err(|e| format!("cannot connect to php-fpm at {}: {e}", self.addr))?;
        let reply = Client::new_tokio(stream)
            .execute_once(FcgiRequest::new(params, io::Cursor::new(body)))
            .await
            .map_err(|e| format!("FastCGI request failed: {e}"))?;
        if let Some(err) = reply.stderr.as_ref().filter(|e| !e.is_empty()) {
            eprintln!("php-fpm stderr: {}", String::from_utf8_lossy(err));
        }
        Ok(parse_cgi(&reply.stdout.unwrap_or_default()))
    }
}

/// Parses CGI output: headers (with an optional `Status:`), a blank line, the body.
pub fn parse_cgi(raw: &[u8]) -> FpmReply {
    let (head, body) = match find_subsequence(raw, b"\r\n\r\n") {
        Some(i) => (&raw[..i], raw[i + 4..].to_vec()),
        None => match find_subsequence(raw, b"\n\n") {
            Some(i) => (&raw[..i], raw[i + 2..].to_vec()),
            None => (&raw[..0], raw.to_vec()),
        },
    };
    let mut status = 200;
    let mut headers = Vec::new();
    for line in String::from_utf8_lossy(head).lines() {
        let Some((name, value)) = line.split_once(':') else { continue };
        let (name, value) = (name.trim(), value.trim());
        if name.eq_ignore_ascii_case("status") {
            status = value.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(200);
        } else {
            headers.push((name.to_string(), value.to_string()));
        }
    }
    FpmReply { status, headers, body }
}

fn find_subsequence(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

impl FpmReply {
    pub fn into_http(self) -> HttpResponse<Body> {
        let mut res = HttpResponse::new(Body::from(self.body));
        *res.status_mut() = StatusCode::from_u16(self.status).unwrap_or(StatusCode::BAD_GATEWAY);
        for (name, value) in self.headers {
            if let (Ok(n), Ok(v)) = (axum::http::HeaderName::try_from(name), HeaderValue::from_str(&value)) {
                res.headers_mut().append(n, v);
            }
        }
        res
    }
}
