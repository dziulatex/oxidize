//! The Redis transport, against a live server when `WELD_MESSENGER_REDIS_DSN` is set
//! (e.g. `redis://127.0.0.1:56391`); skipped otherwise.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use weld_messenger::transport::dsn::Dsn;
use weld_messenger::transport::redis::RedisTransport;
use weld_messenger::*;

fn base() -> Option<String> {
    let v = std::env::var("WELD_MESSENGER_REDIS_DSN").ok();
    if v.is_none() {
        eprintln!("skipped: set WELD_MESSENGER_REDIS_DSN");
    }
    v
}

fn transport(base: &str, path_and_query: &str) -> RedisTransport {
    let dsn = Dsn::parse(&format!("{base}/{path_and_query}")).unwrap();
    RedisTransport::from_dsn(
        &dsn,
        &BTreeMap::new(),
        Arc::new(SymfonySerializer::default()),
    )
    .unwrap()
}

fn unique(name: &str) -> String {
    format!(
        "{name}_{}_{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    )
}

async fn raw(base: &str, args: &[&str]) -> redis::Value {
    let client = redis::Client::open(base).unwrap();
    let mut c = client.get_multiplexed_async_connection().await.unwrap();
    let mut cmd = redis::cmd(args[0]);
    for a in &args[1..] {
        cmd.arg(*a);
    }
    cmd.query_async(&mut c).await.unwrap()
}

#[tokio::test]
async fn stream_entries_use_symfonys_layout() {
    let Some(base) = base() else { return };
    let stream = unique("layout");
    let t = transport(&base, &stream);
    let sent = t.send(Envelope::new(order("r-1"))).await.unwrap();
    let id = sent
        .last::<TransportMessageIdStamp>()
        .unwrap()
        .id
        .as_str()
        .unwrap()
        .to_owned();
    // XRANGE: one field "message", PHP-serialized JSON {"body":..,"headers":..}
    let redis::Value::Array(entries) = raw(&base, &["XRANGE", &stream, "-", "+"]).await else {
        panic!()
    };
    let redis::Value::Array(entry) = &entries[0] else {
        panic!()
    };
    let redis::Value::Array(fields) = &entry[1] else {
        panic!()
    };
    let redis::Value::BulkString(value) = &fields[1] else {
        panic!()
    };
    let value = String::from_utf8(value.clone()).unwrap();
    assert!(value.starts_with("s:") && value.ends_with("\";"), "{value}");
    assert!(
        value.contains(r#"{"body":"{\"orderId\":\"r-1\""#),
        "{value}"
    );

    let got = t.get().await.unwrap();
    assert_eq!(got[0].last::<RedisReceivedStamp>().unwrap().id, id);
    assert_eq!(got[0].message_as::<OrderPlaced>(), Some(&order("r-1")));
    t.ack(&got[0]).await.unwrap();
    // delete_after_ack
    assert_eq!(raw(&base, &["XLEN", &stream]).await, redis::Value::Int(0));
    assert!(t.get().await.unwrap().is_empty());
}

#[tokio::test]
async fn serializer_zero_stores_plain_json() {
    let Some(base) = base() else { return };
    let stream = unique("plain");
    let t = transport(&base, &format!("{stream}?serializer=0"));
    t.send(Envelope::new(order("p"))).await.unwrap();
    let redis::Value::Array(entries) = raw(&base, &["XRANGE", &stream, "-", "+"]).await else {
        panic!()
    };
    let redis::Value::Array(entry) = &entries[0] else {
        panic!()
    };
    let redis::Value::Array(fields) = &entry[1] else {
        panic!()
    };
    assert!(matches!(&fields[1], redis::Value::BulkString(b) if b.starts_with(b"{\"body\"")));
    let got = t.get().await.unwrap();
    t.reject(&got[0]).await.unwrap();
}

#[tokio::test]
async fn delayed_messages_wait_in_the_sorted_set() {
    let Some(base) = base() else { return };
    let stream = unique("delay");
    let t = transport(&base, &stream);
    t.send(Envelope::new(order("later")).with(DelayStamp::new(400)))
        .await
        .unwrap();
    assert_eq!(
        raw(&base, &["ZCARD", &format!("{stream}__queue")]).await,
        redis::Value::Int(1)
    );
    assert!(t.get().await.unwrap().is_empty());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let got = t.get().await.unwrap();
    assert_eq!(
        got[0].message_as::<OrderPlaced>().unwrap().order_id,
        "later"
    );
    assert_eq!(
        raw(&base, &["ZCARD", &format!("{stream}__queue")]).await,
        redis::Value::Int(0)
    );
    t.ack(&got[0]).await.unwrap();
}

#[tokio::test]
async fn abandoned_pending_messages_are_claimed() {
    let Some(base) = base() else { return };
    let stream = unique("claim");
    let crashed = transport(&base, &format!("{stream}/g/crashed"));
    let rescuer = transport(
        &base,
        &format!("{stream}/g/rescuer?redeliver_timeout=1&claim_interval=0"),
    );
    crashed.send(Envelope::new(order("orphan"))).await.unwrap();
    let taken = crashed.get().await.unwrap();
    assert_eq!(taken.len(), 1);
    // never acked; once idle past redeliver_timeout, another consumer claims it
    assert!(rescuer.get().await.unwrap().is_empty());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let mut got = rescuer.get().await.unwrap();
    if got.is_empty() {
        got = rescuer.get().await.unwrap();
    }
    assert_eq!(
        got[0].message_as::<OrderPlaced>().unwrap().order_id,
        "orphan"
    );
    rescuer.ack(&got[0]).await.unwrap();
}

#[tokio::test]
async fn worker_over_redis_with_retry_and_failure_transport() {
    let Some(base) = base() else { return };
    let (work, failed) = (unique("work"), unique("failed"));
    let m = Arc::new(
        Messenger::builder()
            .handlers(HandlersLocator::new())
            .handler(HandlerDescriptor::new("fail", |_: FailingTask| async {
                Err::<(), _>(HandlerError::new("nope"))
            }))
            .transport_dsn("work", &format!("{base}/{work}"))
            .transport_dsn("failed", &format!("{base}/{failed}"))
            .retry_strategy("work", MultiplierRetryStrategy::new(1, 50, 1.0, 0))
            .failure_transport("failed")
            .route("*", ["work"])
            .build()
            .unwrap(),
    );
    m.dispatch(FailingTask { id: "f".into() }, vec![])
        .await
        .unwrap();
    let opts = WorkerOptions {
        limit: Some(2),
        time_limit: Some(Duration::from_secs(10)),
        sleep: Duration::from_millis(20),
        ..Default::default()
    };
    let stats = Worker::new(Arc::clone(&m), ["work"], opts)
        .run()
        .await
        .unwrap();
    assert_eq!(
        (stats.failed, stats.retried, stats.sent_to_failure_transport),
        (2, 1, 1)
    );
    let dead = m.transport("failed").unwrap().get().await.unwrap();
    assert_eq!(dead[0].retry_count(), 0);
    assert_eq!(dead[0].all::<RedeliveryStamp>().len(), 2);
}
