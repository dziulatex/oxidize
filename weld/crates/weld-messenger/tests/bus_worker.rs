//! Bus, middleware, routing, handlers, retries and the failure transport, on in-memory
//! transports.

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use weld_messenger::*;

fn options(limit: u64) -> WorkerOptions {
    WorkerOptions {
        limit: Some(limit),
        time_limit: Some(Duration::from_secs(10)),
        sleep: Duration::from_millis(5),
        ..WorkerOptions::default()
    }
}

#[tokio::test]
async fn unrouted_messages_are_handled_synchronously_with_results() {
    let m = Messenger::builder()
        .handlers(HandlersLocator::new())
        .handler(HandlerDescriptor::new(
            "total",
            |o: OrderPlaced| async move { Ok::<_, HandlerError>(o.amount_cents * 2) },
        ))
        .build()
        .unwrap();
    let env = m.dispatch(order("o-1"), vec![]).await.unwrap();
    let handled = env.last::<HandledStamp>().unwrap();
    assert_eq!(
        (handled.handler_name.as_str(), &handled.result),
        ("total", &serde_json::json!(8500))
    );
    assert_eq!(env.last::<BusNameStamp>().unwrap().bus_name, DEFAULT_BUS);
}

#[tokio::test]
async fn missing_handler_is_an_error_unless_allowed() {
    let m = Messenger::builder()
        .handlers(HandlersLocator::new())
        .build()
        .unwrap();
    assert!(matches!(
        m.dispatch(order("o"), vec![]).await,
        Err(MessengerError::NoHandler { .. })
    ));
    let m = Messenger::builder()
        .handlers(HandlersLocator::new())
        .allow_no_handlers(DEFAULT_BUS)
        .build()
        .unwrap();
    assert!(m.dispatch(order("o"), vec![]).await.is_ok());
}

#[tokio::test]
async fn routed_messages_are_sent_not_handled() {
    let q = InMemoryTransport::new();
    let other = InMemoryTransport::new();
    let m = Messenger::builder()
        .handlers(HandlersLocator::new())
        .transport("orders", q.clone())
        .transport("other", other.clone())
        .route("App\\Message\\Interop\\*", ["orders"])
        .build()
        .unwrap();
    let env = m
        .dispatch(order("o-1"), vec![DelayStamp::new(10).into()])
        .await
        .unwrap();
    assert_eq!(
        env.last::<SentStamp>().unwrap().sender_alias.as_deref(),
        Some("orders")
    );
    assert!(env.last::<HandledStamp>().is_none());
    assert_eq!(q.sent().len(), 1);
    // TransportNamesStamp overrides the routing
    m.dispatch(
        order("o-2"),
        vec![TransportNamesStamp::new(["other"]).into()],
    )
    .await
    .unwrap();
    assert_eq!((q.sent().len(), other.sent().len()), (1, 1));
    // unknown transport in a stamp
    let err = m
        .dispatch(
            order("o-3"),
            vec![TransportNamesStamp::new(["nope"]).into()],
        )
        .await;
    assert!(matches!(err, Err(MessengerError::Config(_))));
}

#[tokio::test]
async fn sync_transport_handles_immediately() {
    let m = Messenger::builder()
        .handlers(HandlersLocator::new())
        .handler(HandlerDescriptor::new("h", |_: OrderPlaced| async {
            Ok::<_, HandlerError>("done")
        }))
        .transport_dsn("sync", "sync://")
        .route_type::<OrderPlaced, _, _>(["sync"])
        .build()
        .unwrap();
    let env = m.dispatch(order("o"), vec![]).await.unwrap();
    assert_eq!(env.last::<ReceivedStamp>().unwrap().transport_name, "sync");
    assert_eq!(env.last::<HandledStamp>().unwrap().result, "done");
}

#[tokio::test]
async fn routing_to_an_unknown_transport_fails_at_build() {
    let err = Messenger::builder()
        .route("X", ["missing"])
        .build()
        .err()
        .unwrap();
    assert!(err.to_string().contains("missing"));
}

#[tokio::test]
async fn handlers_respect_priority_bus_and_from_transport() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let rec = |name: &'static str| {
        let calls = Arc::clone(&calls);
        HandlerDescriptor::new(name, move |_: OrderPlaced| {
            let calls = Arc::clone(&calls);
            async move {
                calls.lock().unwrap().push(name);
            }
        })
    };
    let q = InMemoryTransport::new();
    let m = Arc::new(
        Messenger::builder()
            .handlers(HandlersLocator::new())
            .handler(rec("low").priority(-5))
            .handler(rec("high").priority(10))
            .handler(rec("only_from_q").from_transport("q"))
            .handler(rec("other_bus").bus("command.bus"))
            .bus("command.bus", vec![])
            .transport("q", q.clone())
            .build()
            .unwrap(),
    );
    m.dispatch(order("a"), vec![]).await.unwrap();
    assert_eq!(*calls.lock().unwrap(), ["high", "low"]);
    calls.lock().unwrap().clear();

    m.dispatch(order("b"), vec![TransportNamesStamp::new(["q"]).into()])
        .await
        .unwrap();
    Worker::new(Arc::clone(&m), ["q"], options(1))
        .run()
        .await
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), ["high", "only_from_q", "low"]);
    calls.lock().unwrap().clear();

    m.bus_named("command.bus")
        .unwrap()
        .dispatch(order("c"), vec![])
        .await
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), ["high", "other_bus", "low"]);
}

#[tokio::test]
async fn worker_retries_then_moves_to_the_failure_transport() {
    let attempts = Arc::new(AtomicU32::new(0));
    let a = Arc::clone(&attempts);
    let q = InMemoryTransport::with_serializer(Arc::new(SymfonySerializer::default()));
    let failed = InMemoryTransport::with_serializer(Arc::new(SymfonySerializer::default()));
    let m = Arc::new(
        Messenger::builder()
            .handlers(HandlersLocator::new())
            .handler(HandlerDescriptor::new("boom", move |_: FailingTask| {
                a.fetch_add(1, Ordering::SeqCst);
                async { Err::<(), _>(HandlerError::new("always fails").with_code(3)) }
            }))
            .transport("q", q.clone())
            .transport("failed", failed.clone())
            .retry_strategy("q", MultiplierRetryStrategy::new(2, 10, 2.0, 0))
            .failure_transport("failed")
            .route_type::<FailingTask, _, _>(["q"])
            .build()
            .unwrap(),
    );
    m.dispatch(FailingTask { id: "f".into() }, vec![])
        .await
        .unwrap();
    let stats = Worker::new(Arc::clone(&m), ["q"], options(3))
        .run()
        .await
        .unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    assert_eq!(
        stats,
        WorkerStats {
            handled: 0,
            failed: 3,
            retried: 2,
            sent_to_failure_transport: 1
        }
    );
    assert!(q.queued().is_empty());
    assert_eq!(q.rejected().len(), 3);

    let dead = failed.queued();
    assert_eq!(dead.len(), 1);
    let env = &dead[0];
    assert_eq!(
        env.last::<SentToFailureTransportStamp>()
            .unwrap()
            .original_receiver_name,
        "q"
    );
    assert_eq!(env.last::<DelayStamp>().unwrap().delay, 0);
    // retries 1 and 2, then the failure transport's RedeliveryStamp(0)
    let counts: Vec<u32> = env
        .all::<RedeliveryStamp>()
        .iter()
        .map(|s| s.retry_count)
        .collect();
    assert_eq!(counts, [1, 2, 0]);
    let delays: Vec<i64> = env.all::<DelayStamp>().iter().map(|s| s.delay).collect();
    assert_eq!(delays, [10, 20, 0]);
    // the same error is recorded once
    let errors = env.all::<ErrorDetailsStamp>();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].exception_message, "always fails");
    assert_eq!(errors[0].exception_code, 3);
}

#[tokio::test]
async fn unrecoverable_errors_skip_retries_and_recoverable_ones_ignore_the_limit() {
    let q = InMemoryTransport::new();
    let failed = InMemoryTransport::new();
    let attempts = Arc::new(AtomicU32::new(0));
    let a = Arc::clone(&attempts);
    let m = Arc::new(
        Messenger::builder()
            .handlers(HandlersLocator::new())
            .handler(HandlerDescriptor::new("never", |_: FailingTask| async {
                Err::<(), _>(HandlerError::unrecoverable("bad input"))
            }))
            .handler(HandlerDescriptor::new(
                "again",
                move |_: InvoiceRequested| {
                    let n = a.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if n < 3 {
                            Err(HandlerError::recoverable("busy").with_retry_delay(1))
                        } else {
                            Ok(())
                        }
                    }
                },
            ))
            .transport("q", q.clone())
            .transport("failed", failed.clone())
            .retry_strategy("q", MultiplierRetryStrategy::new(1, 1, 1.0, 0))
            .failure_transport("failed")
            .route("*", ["q"])
            .build()
            .unwrap(),
    );
    m.dispatch(FailingTask { id: "x".into() }, vec![])
        .await
        .unwrap();
    let stats = Worker::new(Arc::clone(&m), ["q"], options(1))
        .run()
        .await
        .unwrap();
    assert_eq!((stats.retried, stats.sent_to_failure_transport), (0, 1));

    let invoice = InvoiceRequested {
        order_id: "o".into(),
        total_cents: 1,
        currency: "EUR".into(),
    };
    m.dispatch(invoice, vec![]).await.unwrap();
    let stats = Worker::new(Arc::clone(&m), ["q"], options(4))
        .run()
        .await
        .unwrap();
    assert_eq!(
        stats,
        WorkerStats {
            handled: 1,
            failed: 3,
            retried: 3,
            sent_to_failure_transport: 0
        }
    );
    assert_eq!(failed.queued().len(), 1);
}

#[tokio::test]
async fn a_retry_skips_handlers_that_already_succeeded() {
    let ok_calls = Arc::new(AtomicU32::new(0));
    let fail_calls = Arc::new(AtomicU32::new(0));
    let (o, f) = (Arc::clone(&ok_calls), Arc::clone(&fail_calls));
    let q = InMemoryTransport::with_serializer(Arc::new(SymfonySerializer::default()));
    let m = Arc::new(
        Messenger::builder()
            .handlers(HandlersLocator::new())
            .handler(HandlerDescriptor::new("ok", move |_: OrderPlaced| {
                o.fetch_add(1, Ordering::SeqCst);
                async {}
            }))
            .handler(HandlerDescriptor::new("flaky", move |_: OrderPlaced| {
                let n = f.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n == 0 {
                        Err(HandlerError::new("first time"))
                    } else {
                        Ok(())
                    }
                }
            }))
            .transport("q", q.clone())
            .retry_strategy("q", MultiplierRetryStrategy::new(3, 1, 1.0, 0))
            .route("*", ["q"])
            .build()
            .unwrap(),
    );
    m.dispatch(order("o"), vec![]).await.unwrap();
    let stats = Worker::new(Arc::clone(&m), ["q"], options(2))
        .run()
        .await
        .unwrap();
    assert_eq!((stats.handled, stats.failed), (1, 1));
    assert_eq!(
        (
            ok_calls.load(Ordering::SeqCst),
            fail_calls.load(Ordering::SeqCst)
        ),
        (1, 2)
    );
}

#[tokio::test]
async fn worker_honours_the_delay_and_receiver_priority() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = Arc::clone(&seen);
    let (high, low) = (InMemoryTransport::new(), InMemoryTransport::new());
    let m = Arc::new(
        Messenger::builder()
            .handlers(HandlersLocator::new())
            .handler(HandlerDescriptor::new("rec", move |o: OrderPlaced| {
                s.lock().unwrap().push(o.order_id);
                async {}
            }))
            .transport("high", high.clone())
            .transport("low", low.clone())
            .build()
            .unwrap(),
    );
    let to = |t: &str| vec![TransportNamesStamp::new([t]).into()];
    m.dispatch(order("low-1"), to("low")).await.unwrap();
    m.dispatch(order("high-1"), to("high")).await.unwrap();
    let mut delayed = to("high");
    delayed.push(DelayStamp::new(150).into());
    m.dispatch(order("high-delayed"), delayed).await.unwrap();
    let started = std::time::Instant::now();
    Worker::new(Arc::clone(&m), ["high", "low"], options(3))
        .run()
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), ["high-1", "low-1", "high-delayed"]);
    assert!(started.elapsed() >= Duration::from_millis(150));
}

#[tokio::test]
async fn stop_handle_and_time_limit_end_the_worker() {
    let m = Arc::new(
        Messenger::builder()
            .transport("q", InMemoryTransport::new())
            .build()
            .unwrap(),
    );
    let w = Worker::new(
        Arc::clone(&m),
        ["q"],
        WorkerOptions {
            sleep: Duration::from_secs(60),
            ..Default::default()
        },
    );
    let stop = w.stop_handle();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        stop.stop();
    });
    tokio::time::timeout(Duration::from_secs(5), w.run())
        .await
        .unwrap()
        .unwrap();

    let w = Worker::new(
        m,
        ["q"],
        WorkerOptions {
            time_limit: Some(Duration::from_millis(30)),
            sleep: Duration::from_millis(5),
            ..Default::default()
        },
    );
    tokio::time::timeout(Duration::from_secs(5), w.run())
        .await
        .unwrap()
        .unwrap();
}

#[test]
fn limited_history_keeps_the_first_and_the_newest() {
    let mut env = Envelope::new(order("o"));
    for i in 0..15 {
        env = worker::with_limited_history(env, DelayStamp::new(i), 10);
    }
    let delays: Vec<i64> = env.all::<DelayStamp>().iter().map(|d| d.delay).collect();
    assert_eq!(delays, [0, 6, 7, 8, 9, 10, 11, 12, 13, 14]);
}
