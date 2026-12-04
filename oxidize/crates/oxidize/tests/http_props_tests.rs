//! Property tests for the transport-agnostic HTTP types.

use oxidize::{HttpError, IntoResponse, Json, Request};
use proptest::prelude::*;

proptest! {
    // Header lookup ignores the case of the queried name.
    #[test]
    fn header_lookup_is_case_insensitive(name in "[a-z][a-z0-9-]{0,20}", value in ".*") {
        let mut r = Request::default();
        r.headers.insert(name.clone(), value.clone());
        prop_assert_eq!(r.header(&name.to_ascii_uppercase()), Some(value.as_str()));
    }

    // Every integer placeholder round-trips through `param`.
    #[test]
    fn param_parses_any_u64(n: u64) {
        let mut r = Request::default();
        r.params.insert("id".into(), n.to_string());
        prop_assert_eq!(r.param::<u64>("id").unwrap(), n);
    }

    // A JSON response body always decodes back to the original value.
    #[test]
    fn json_response_roundtrips(v in proptest::collection::vec(any::<i64>(), 0..20)) {
        let res = Json(v.clone()).into_response();
        prop_assert_eq!(res.status, 200);
        prop_assert_eq!(serde_json::from_slice::<Vec<i64>>(&res.body).unwrap(), v);
    }

    // Errors keep their status and always produce valid JSON with the message.
    #[test]
    fn http_error_body_is_valid_json(status in 400u16..600, msg in ".*") {
        let res = HttpError::new(status, msg.clone()).into_response();
        prop_assert_eq!(res.status, status);
        let v: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        prop_assert_eq!(v["error"].as_str().unwrap(), msg.as_str());
    }
}

// Regression: the Symfony demo app sent `'query' => []` (an empty PHP array),
// which arrives as a JSON list; every Rust route failed with
// "invalid type: sequence, expected a map" (5 of 9 E2E tests red → 0).
#[test]
fn empty_php_arrays_deserialize_as_empty_maps() {
    let r: Request = serde_json::from_value(serde_json::json!({
        "method": "GET", "path": "/", "query": [], "headers": [], "params": []
    }))
    .unwrap();
    assert!(r.query.is_empty() && r.headers.is_empty() && r.params.is_empty());
}

#[test]
fn non_empty_list_is_still_rejected_for_maps() {
    let r = serde_json::from_value::<Request>(
        serde_json::json!({ "method": "GET", "path": "/", "query": ["a"] }),
    );
    assert!(r.unwrap_err().to_string().contains("non-empty list"));
}
