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
        MapOrSeq::Seq(_) => Err(serde::de::Error::custom("expected a map of strings, got a non-empty list")),
    }
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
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
        raw.parse()
            .map_err(|_| HttpError::new(404, format!("Invalid value for route parameter \"{name}\"")))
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
        Self { status, headers: BTreeMap::new(), body: body.into() }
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
        Self { status, message: message.into() }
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

impl From<crate::ServiceError> for HttpError {
    fn from(e: crate::ServiceError) -> Self {
        HttpError::new(500, e.to_string())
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
