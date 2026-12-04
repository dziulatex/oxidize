//! Transport-agnostic HTTP types. The same values are produced by the PHP
//! extension backend (mode A) and by a native Rust server (mode B).

use crate::Body;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The authenticated Symfony user, as seen by the firewall.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub identifier: String,
    #[serde(default)]
    pub roles: Vec<String>,
}

/// An incoming request. Header names are lower-cased.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub method: String,
    pub path: String,
    #[serde(default, deserialize_with = "php_map")]
    pub query: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "php_map")]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Body,
    /// Route placeholders, e.g. `{id}`.
    #[serde(default, deserialize_with = "php_map")]
    pub params: BTreeMap<String, String>,
    #[serde(default)]
    pub user: Option<User>,
}

/// PHP has a single array type: an empty `[]` cannot be told apart from an
/// empty list, so it arrives as a JSON array. Accept that as an empty map.
fn php_map<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum MapOrSeq {
        Map(BTreeMap<String, String>),
        Seq(Vec<serde::de::IgnoredAny>),
    }
    match MapOrSeq::deserialize(d)? {
        MapOrSeq::Map(m) => Ok(m),
        MapOrSeq::Seq(v) if v.is_empty() => Ok(BTreeMap::new()),
        MapOrSeq::Seq(_) => Err(serde::de::Error::custom(
            "expected a map of strings, got a non-empty list",
        )),
    }
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn query(&self, name: &str) -> Option<&str> {
        self.query.get(name).map(String::as_str)
    }

    /// Decodes the body as JSON.
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, HttpError> {
        serde_json::from_slice(self.body.as_bytes())
            .map_err(|e| HttpError::new(400, format!("Invalid JSON body: {e}")))
    }

    /// Parses a route placeholder. Used by `#[route]` for typed handler arguments.
    pub fn param<T: std::str::FromStr>(&self, name: &str) -> Result<T, HttpError> {
        let raw = self
            .params
            .get(name)
            .ok_or_else(|| HttpError::new(500, format!("Route parameter \"{name}\" is missing")))?;
        raw.parse().map_err(|_| {
            HttpError::new(404, format!("Invalid value for route parameter \"{name}\""))
        })
    }
}

/// An outgoing response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    pub status: u16,
    #[serde(default, deserialize_with = "php_map")]
    pub headers: BTreeMap<String, String>,
    pub body: Body,
}

impl Response {
    pub fn new(status: u16, body: impl Into<Body>) -> Self {
        Self {
            status,
            headers: BTreeMap::new(),
            body: body.into(),
        }
    }

    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.insert(name.to_ascii_lowercase(), value.into());
        self
    }
}

/// A JSON response body.
#[derive(Debug, Clone)]
pub struct Json<T>(pub T);

/// An error that becomes an HTTP response with the given status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError {
    pub status: u16,
    pub message: String,
}

impl HttpError {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, message)
    }
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status, self.message)
    }
}

impl std::error::Error for HttpError {}

/// Whether internal error details (PHP exception messages, SQL, transport
/// errors) may be sent to clients: `OXIDIZE_DEBUG_ERRORS` set to `1`, `true`,
/// `yes` or `on` in the process environment. Off by default; the detail is
/// always written to stderr (the PHP/server log).
pub fn debug_errors() -> bool {
    std::env::var("OXIDIZE_DEBUG_ERRORS")
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

impl HttpError {
    /// A 500 for a failed service call: the detail is logged and only sent to
    /// the client when `debug` is set (see [`debug_errors`]).
    pub fn from_service_error(e: &crate::ServiceError, debug: bool) -> Self {
        let detail = e.to_string();
        // A PHP fatal error or exit() is reported by PHP itself, and the
        // handler's response is discarded anyway: logging it again is noise.
        if !matches!(e, crate::ServiceError::Fatal(_)) {
            crate::log::error(&detail);
        }
        HttpError::new(
            500,
            if debug {
                detail
            } else {
                "Internal Server Error".to_string()
            },
        )
    }
}

/// `?` on a service call in a handler: a generic 500 unless
/// `OXIDIZE_DEBUG_ERRORS` is on, so Doctrine SQL, file paths or internal
/// endpoint replies never reach the client.
impl From<crate::ServiceError> for HttpError {
    fn from(e: crate::ServiceError) -> Self {
        HttpError::from_service_error(&e, debug_errors())
    }
}

/// Anything a handler may return.
pub trait IntoResponse {
    fn into_response(self) -> Response;
}

impl IntoResponse for Response {
    fn into_response(self) -> Response {
        self
    }
}

impl IntoResponse for String {
    fn into_response(self) -> Response {
        Response::new(200, self).with_header("content-type", "text/plain; charset=utf-8")
    }
}

impl IntoResponse for Vec<u8> {
    fn into_response(self) -> Response {
        Response::new(200, self).with_header("content-type", "application/octet-stream")
    }
}

impl IntoResponse for &'static str {
    fn into_response(self) -> Response {
        self.to_string().into_response()
    }
}

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        match serde_json::to_string(&self.0) {
            Ok(body) => Response::new(200, body).with_header("content-type", "application/json"),
            Err(e) => HttpError::new(500, format!("JSON encoding failed: {e}")).into_response(),
        }
    }
}

impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        let body = serde_json::json!({ "error": self.message }).to_string();
        Response::new(self.status, body).with_header("content-type", "application/json")
    }
}

impl<T: IntoResponse, E: Into<HttpError>> IntoResponse for Result<T, E> {
    fn into_response(self) -> Response {
        match self {
            Ok(v) => v.into_response(),
            Err(e) => e.into().into_response(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServiceError;

    fn failed_call() -> ServiceError {
        ServiceError::Call {
            id: "App\\Repo".into(),
            method: "find".into(),
            message: "Doctrine\\DBAL\\Exception: SQLSTATE[42S02]: SELECT * FROM secret_table"
                .into(),
        }
    }

    #[test]
    fn service_error_body_is_generic_without_debug() {
        let res = HttpError::from_service_error(&failed_call(), false).into_response();
        assert_eq!(res.status, 500);
        assert_eq!(
            res.body.as_str(),
            Some(r#"{"error":"Internal Server Error"}"#)
        );
    }

    #[test]
    fn service_error_body_carries_the_detail_with_debug() {
        let res = HttpError::from_service_error(&failed_call(), true).into_response();
        assert_eq!(res.status, 500);
        assert!(
            res.body.as_str().unwrap().contains("SQLSTATE[42S02]"),
            "{:?}",
            res.body
        );
    }

    #[test]
    fn explicit_http_errors_keep_their_message() {
        let res = HttpError::new(422, "name is required").into_response();
        assert_eq!(res.body.as_str(), Some(r#"{"error":"name is required"}"#));
    }
}
