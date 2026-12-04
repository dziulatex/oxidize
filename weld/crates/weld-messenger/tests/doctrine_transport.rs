//! The Doctrine transport on SQLite (always) and PostgreSQL (when
//! `WELD_MESSENGER_PG_URL=postgres://user:pass@127.0.0.1:port/db` is set).

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use weld_messenger::transport::doctrine::{DoctrineOptions, DoctrineTransport};
use weld_messenger::*;

fn sqlite_url(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("weld-messenger-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("db.sqlite");
    let _ = std::fs::remove_file(&path);
    // the DBAL flavour, as %kernel.project_dir% expands it
    format!("sqlite:///{}", path.display())
}

fn transport(url: &str, queue: &str, redeliver: i64) -> DoctrineTransport {
    let o = DoctrineOptions {
        queue_name: queue.into(),
        redeliver_timeout: redeliver,
        ..DoctrineOptions::default()
    };
    DoctrineTransport::from_url(url, o, Arc::new(SymfonySerializer::default())).unwrap()
}

async fn send_get_ack_reject(url: &str) {
    let t = transport(url, "q1", 3600);
    let other = transport(url, "q2", 3600);
    t.setup().await.unwrap();
    let sent = t.send(Envelope::new(order("o-1"))).await.unwrap();
    let id = sent.last::<TransportMessageIdStamp>().unwrap().id.clone();
    assert!(id.is_string(), "PHP's lastInsertId() is a string");
    assert_eq!(t.message_count().await.unwrap(), Some(1));
    assert!(other.get().await.unwrap().is_empty(), "queues are isolated");

    let got = t.get().await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].message_as::<OrderPlaced>(), Some(&order("o-1")));
    assert_eq!(
        got[0]
            .last::<TransportMessageIdStamp>()
            .unwrap()
            .id
            .to_string(),
        id.as_str().unwrap()
    );
    // delivered: not handed out again before redeliver_timeout
    assert!(t.get().await.unwrap().is_empty());
    assert_eq!(t.message_count().await.unwrap(), Some(0));
    t.ack(&got[0]).await.unwrap();

    t.send(Envelope::new(order("o-2"))).await.unwrap();
    let got = t.get().await.unwrap();
    t.reject(&got[0]).await.unwrap();
    assert!(t.get().await.unwrap().is_empty());
    assert!(
        t.ack(&Envelope::new(order("x"))).await.is_err(),
        "no DoctrineReceivedStamp"
    );
}

/// Polls `get()` until it returns something or `limit` passes. Doctrine stores
/// available_at/delivered_at with one-second precision, so fixed sleeps are
/// flaky (a 1200 ms delay can become available only after ~2.2 s).
async fn get_within(t: &DoctrineTransport, limit: Duration) -> Vec<Envelope> {
    let deadline = std::time::Instant::now() + limit;
    loop {
        let got = t.get().await.unwrap();
        if !got.is_empty() || std::time::Instant::now() >= deadline {
            return got;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn delay_and_redelivery(url: &str) {
    let t = transport(url, "delayed", 0);
    let sent = std::time::Instant::now();
    t.send(Envelope::new(order("later")).with(DelayStamp::new(1200)))
        .await
        .unwrap();
    assert!(t.get().await.unwrap().is_empty(), "not before the delay");
    let got = get_within(&t, Duration::from_secs(6)).await;
    assert_eq!(
        got[0].message_as::<OrderPlaced>().unwrap().order_id,
        "later"
    );
    assert!(
        sent.elapsed() >= Duration::from_millis(1000),
        "the delay was honoured"
    );
    // redeliver_timeout = 0: an unacknowledged message comes back after a moment
    assert!(t.get().await.unwrap().is_empty() || sent.elapsed() >= Duration::from_secs(1));
    let again = get_within(&t, Duration::from_secs(6)).await;
    assert_eq!(again.len(), 1, "redelivered");
    t.ack(&again[0]).await.unwrap();
}

async fn undecodable_rows_are_rejected(url: &str) {
    let t = transport(url, "bad", 3600);
    let mut enc = SymfonySerializer::default()
        .encode(&Envelope::new(order("o")))
        .unwrap();
    enc.headers
        .insert("type".into(), "App\\Message\\Unknown".into());
    t.insert(&enc, 0).await.unwrap();
    assert!(matches!(t.get().await, Err(MessengerError::Decoding(_))));
    assert_eq!(t.message_count().await.unwrap(), Some(0));
    assert!(t.take().await.unwrap().is_none(), "the row was deleted");
}

async fn worker_over_doctrine(url: &str) {
    let m = Arc::new(
        Messenger::builder()
            .handlers(HandlersLocator::new())
            .handler(HandlerDescriptor::new("fail", |_: FailingTask| async {
                Err::<(), _>(HandlerError::new("nope"))
            }))
            .handler(HandlerDescriptor::new("ok", |_: OrderPlaced| async {}))
            .doctrine_connection("default", url)
            .transport_dsn("work", "doctrine://default?queue_name=work")
            .transport_dsn("failed", "doctrine://default?queue_name=failed")
            .retry_strategy("work", MultiplierRetryStrategy::new(1, 10, 1.0, 0))
            .failure_transport("failed")
            .route("*", ["work"])
            .build()
            .unwrap(),
    );
    m.dispatch(order("o"), vec![]).await.unwrap();
    m.dispatch(FailingTask { id: "f".into() }, vec![])
        .await
        .unwrap();
    let opts = WorkerOptions {
        limit: Some(3),
        time_limit: Some(Duration::from_secs(15)),
        sleep: Duration::from_millis(50),
        ..Default::default()
    };
    let stats = Worker::new(Arc::clone(&m), ["work"], opts)
        .run()
        .await
        .unwrap();
    assert_eq!(
        stats,
        WorkerStats {
            handled: 1,
            failed: 2,
            retried: 1,
            sent_to_failure_transport: 1
        }
    );
    let failed = m.transport("failed").unwrap().get().await.unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(
        failed[0]
            .last::<SentToFailureTransportStamp>()
            .unwrap()
            .original_receiver_name,
        "work"
    );
    assert_eq!(
        m.transport("work").unwrap().message_count().await.unwrap(),
        Some(0)
    );
}

#[tokio::test]
async fn sqlite_send_get_ack_reject() {
    send_get_ack_reject(&sqlite_url("basic")).await;
}

#[tokio::test]
async fn sqlite_delay_and_redelivery() {
    delay_and_redelivery(&sqlite_url("delay")).await;
}

#[tokio::test]
async fn sqlite_undecodable_rows_are_rejected() {
    undecodable_rows_are_rejected(&sqlite_url("bad")).await;
}

#[tokio::test]
async fn sqlite_worker() {
    worker_over_doctrine(&sqlite_url("worker")).await;
}

#[tokio::test]
async fn sqlite_concurrent_consumers_never_share_a_message() {
    let url = sqlite_url("concurrent");
    let t = Arc::new(transport(&url, "c", 3600));
    for i in 0..40 {
        t.send(Envelope::new(order(&format!("o-{i}"))))
            .await
            .unwrap();
    }
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let t = Arc::new(transport(&url, "c", 3600));
        tasks.push(tokio::spawn(async move {
            let mut ids = Vec::new();
            while let Some(e) = t.get().await.unwrap().pop() {
                ids.push(e.message_as::<OrderPlaced>().unwrap().order_id.clone());
                t.ack(&e).await.unwrap();
            }
            ids
        }));
    }
    let mut all = Vec::new();
    for t in tasks {
        all.extend(t.await.unwrap());
    }
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 40);
}

#[test]
fn dsn_options_and_connections() {
    let err = Messenger::builder()
        .transport_dsn("x", "doctrine://missing?queue_name=q")
        .build()
        .err()
        .unwrap();
    assert!(err.to_string().contains("missing"));
    let err = Messenger::builder()
        .doctrine_connection("default", "sqlite:///tmp/x.db")
        .transport_dsn_with(
            "x",
            "doctrine://default",
            BTreeMap::from([("nope".into(), "1".into())]),
        )
        .build()
        .err()
        .unwrap();
    assert!(err.to_string().contains("nope"));
}

fn pg_url() -> Option<String> {
    std::env::var("WELD_MESSENGER_PG_URL").ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postgres_transport() {
    let Some(url) = pg_url() else {
        eprintln!("skipped: set WELD_MESSENGER_PG_URL");
        return;
    };
    // a fresh table per run
    let table = format!("messenger_messages_t{}", std::process::id());
    let mk = |queue: &str, redeliver: i64| {
        let o = DoctrineOptions {
            table_name: table.clone(),
            queue_name: queue.into(),
            redeliver_timeout: redeliver,
            ..Default::default()
        };
        DoctrineTransport::from_url(&url, o, Arc::new(SymfonySerializer::default())).unwrap()
    };
    let t = mk("pg", 3600);
    t.setup().await.unwrap();
    t.send(Envelope::new(order("pg-1"))).await.unwrap();
    let got = t.get().await.unwrap();
    assert_eq!(got[0].message_as::<OrderPlaced>().unwrap().order_id, "pg-1");
    assert!(t.get().await.unwrap().is_empty());
    t.ack(&got[0]).await.unwrap();

    let d = mk("pg-delay", 0);
    d.send(Envelope::new(order("later")).with(DelayStamp::new(1200)))
        .await
        .unwrap();
    assert!(d.get().await.unwrap().is_empty());
    tokio::time::sleep(Duration::from_millis(2100)).await;
    let got = d.get().await.unwrap();
    assert_eq!(got.len(), 1);
    d.reject(&got[0]).await.unwrap();

    // SKIP LOCKED: concurrent consumers split the queue
    let c = Arc::new(mk("pg-c", 3600));
    for i in 0..30 {
        c.send(Envelope::new(order(&format!("o-{i}"))))
            .await
            .unwrap();
    }
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let t = Arc::new(mk("pg-c", 3600));
        tasks.push(tokio::spawn(async move {
            let mut n = Vec::new();
            while let Some(e) = t.get().await.unwrap().pop() {
                n.push(e.message_as::<OrderPlaced>().unwrap().order_id.clone());
                t.ack(&e).await.unwrap();
            }
            n
        }));
    }
    let mut all = Vec::new();
    for t in tasks {
        all.extend(t.await.unwrap());
    }
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 30);
}
