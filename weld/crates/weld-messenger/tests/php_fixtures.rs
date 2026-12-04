//! Envelopes encoded by PHP (tests/fixtures/generate.php, run against the demo app) must
//! decode in Rust, and Rust must re-encode them to the very same bytes.

mod common;

use chrono::DateTime;
use common::*;
use proptest::prelude::*;
use weld_messenger::*;

fn serializer() -> SymfonySerializer {
    SymfonySerializer::new(MessageRegistry::from_inventory())
}

#[test]
fn decodes_php_message_and_stamps() {
    let env = serializer().decode(&fixture("all_stamps")).unwrap();
    assert_eq!(env.message_as::<OrderPlaced>(), Some(&order("o-42")));
    assert_eq!(env.last::<DelayStamp>(), Some(&DelayStamp::new(1500)));
    assert_eq!(
        env.last::<TransportNamesStamp>().unwrap().transport_names,
        ["interop_rust", "audit"]
    );
    let redeliveries = env.all::<RedeliveryStamp>();
    assert_eq!(redeliveries.len(), 2);
    assert_eq!(redeliveries[1].retry_count, 2);
    assert_eq!(
        redeliveries[0].redelivered_at,
        DateTime::parse_from_rfc3339("2026-12-03T10:20:30+00:00").unwrap()
    );
    assert_eq!(env.retry_count(), 2);
    assert_eq!(
        env.last::<HandledStamp>().unwrap().handler_name,
        "App\\MessageHandler\\Audit::__invoke"
    );
    assert_eq!(
        env.last::<SentToFailureTransportStamp>()
            .unwrap()
            .original_receiver_name,
        "interop_rust"
    );
    assert_eq!(env.last::<TransportMessageIdStamp>().unwrap().id, "17");
    assert_eq!(
        env.last::<BusNameStamp>().unwrap().bus_name,
        "messenger.bus.default"
    );
    // non-sendable stamps never reach the wire
    assert!(env.last::<SentStamp>().is_none());
    assert!(env.last::<ReceivedStamp>().is_none());
}

#[test]
fn reencodes_every_php_fixture_byte_for_byte() {
    for name in [
        "order_plain",
        "order_null_note",
        "invoice",
        "all_stamps",
        "error_details",
        "error_details_recoverable",
    ] {
        let php = fixture(name);
        let env = serializer().decode(&php).unwrap();
        assert_eq!(serializer().encode(&env).unwrap(), php, "fixture {name}");
    }
}

#[test]
fn a_fresh_rust_message_encodes_like_php() {
    // no serialized body to reuse: the body comes from serde + the PHP-style formatter
    let env = Envelope::new(order("o-42")).with(BusNameStamp {
        bus_name: "messenger.bus.default".into(),
    });
    assert_eq!(serializer().encode(&env).unwrap(), fixture("order_plain"));
    let env = Envelope::new(OrderPlaced {
        order_id: "o-43".into(),
        amount_cents: 0,
        items: vec![],
        note: None,
    });
    assert_eq!(
        serializer().encode(&env).unwrap(),
        fixture("order_null_note")
    );
}

#[test]
fn error_details_keep_php_flatten_exception() {
    let env = serializer().decode(&fixture("error_details")).unwrap();
    let e = env.last::<ErrorDetailsStamp>().unwrap();
    assert_eq!(e.exception_class, "RuntimeException");
    assert_eq!(e.exception_code, 42);
    assert_eq!(e.exception_message, "handler exploded");
    let flat: serde_json::Value =
        serde_json::from_str(e.flatten_exception.as_ref().unwrap().get()).unwrap();
    assert_eq!(flat["previous"]["message"], "root cause");

    let env = serializer()
        .decode(&fixture("error_details_recoverable"))
        .unwrap();
    assert!(env
        .last::<ErrorDetailsStamp>()
        .unwrap()
        .flatten_exception
        .is_none());
}

#[test]
fn unknown_stamps_and_extra_properties_survive_a_roundtrip() {
    let mut php = fixture("order_plain");
    php.headers.insert(
        "X-Message-Stamp-App\\Stamp\\TenantStamp".into(),
        r#"[{"tenant":"acme","since":"2026-01-01T00:00:00+01:00"}]"#.into(),
    );
    php.body = php
        .body
        .replace("\"note\"", "\"addedInPhpOnly\":[1,2],\"note\"");
    let env = serializer().decode(&php).unwrap();
    let raw = env.stamps().group("App\\Stamp\\TenantStamp").unwrap();
    assert_eq!(raw.len(), 1);
    let again = serializer().encode(&env).unwrap();
    assert_eq!(again.body, php.body);
    assert_eq!(
        again.headers["X-Message-Stamp-App\\Stamp\\TenantStamp"],
        php.headers["X-Message-Stamp-App\\Stamp\\TenantStamp"]
    );
}

#[test]
fn decoding_errors_match_symfony() {
    let s = serializer();
    let mut no_type = fixture("order_plain");
    no_type.headers.shift_remove("type");
    assert!(
        matches!(s.decode(&no_type), Err(MessengerError::Decoding(m)) if m.contains("\"type\""))
    );

    let mut unknown = fixture("order_plain");
    unknown
        .headers
        .insert("type".into(), "App\\Message\\Nope".into());
    let err = s.decode(&unknown).unwrap_err().to_string();
    assert!(err.contains("App\\Message\\Nope"), "{err}");

    let mut empty = fixture("order_plain");
    empty.body.clear();
    assert!(s.decode(&empty).is_err());

    let mut bad_stamp = fixture("order_plain");
    bad_stamp.headers.insert(
        "X-Message-Stamp-Symfony\\Component\\Messenger\\Stamp\\DelayStamp".into(),
        "[{\"delay\":\"soon\"}]".into(),
    );
    assert!(s.decode(&bad_stamp).is_err());
}

#[test]
fn handled_stamp_results_do_not_travel() {
    let env = Envelope::new(order("o-1")).with(HandledStamp {
        result: serde_json::json!({"big": "result"}),
        handler_name: "h".into(),
    });
    let enc = serializer().encode(&env).unwrap();
    assert_eq!(
        enc.headers["X-Message-Stamp-Symfony\\Component\\Messenger\\Stamp\\HandledStamp"],
        r#"[{"result":null,"handlerName":"h"}]"#
    );
}

fn arb_order() -> impl Strategy<Value = OrderPlaced> {
    (
        any::<String>(),
        any::<i64>(),
        proptest::collection::vec(any::<String>(), 0..4),
        proptest::option::of(any::<String>()),
    )
        .prop_map(|(order_id, amount_cents, items, note)| OrderPlaced {
            order_id,
            amount_cents,
            items,
            note,
        })
}

proptest! {
    /// encode → decode → encode is stable and keeps the message and every stamp.
    #[test]
    fn roundtrip(msg in arb_order(), delay in any::<i64>(), retries in 0u32..20,
                 transports in proptest::collection::vec("[a-z_]{1,12}", 1..4),
                 raw in "[ -~]{0,20}") {
        let s = serializer();
        let env = Envelope::new(msg.clone())
            .with(DelayStamp::new(delay))
            .with(RedeliveryStamp::new(retries))
            .with(TransportNamesStamp::new(transports.clone()))
            .with(ErrorDetailsStamp::new("E", 7, raw.clone()))
            .with(ReceivedStamp { transport_name: "x".into() });
        let enc = s.encode(&env).unwrap();
        let back = s.decode(&enc).unwrap();
        prop_assert_eq!(back.message_as::<OrderPlaced>(), Some(&msg));
        prop_assert_eq!(back.last::<DelayStamp>().unwrap().delay, delay);
        prop_assert_eq!(back.retry_count(), retries);
        prop_assert_eq!(&back.last::<TransportNamesStamp>().unwrap().transport_names, &transports);
        prop_assert_eq!(&back.last::<ErrorDetailsStamp>().unwrap().exception_message, &raw);
        prop_assert!(back.last::<ReceivedStamp>().is_none());
        prop_assert_eq!(s.encode(&back).unwrap(), enc);
    }
}
