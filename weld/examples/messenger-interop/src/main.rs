//! `messenger-interop` — the Rust side of the weld-messenger interop E2E.
//!
//! ```text
//! messenger-interop consume <transport>... [--limit N] [--time-limit SECONDS] [--sleep-ms MS]
//! messenger-interop dispatch <order|invoice|failing> <id> [--delay MS] [--transport NAME]
//! messenger-interop failed:show [--limit N]     prints and removes failure-transport messages
//! messenger-interop setup                        messenger:setup-transports
//! ```
//!
//! Configuration comes from the env vars the PHP app reads: `DATABASE_URL`,
//! `INTEROP_RUST_DSN`, `INTEROP_PHP_DSN`, `INTEROP_FAILED_DSN`.

use std::process::ExitCode;
use std::time::Duration;

use messenger_interop::messages::{FailingTask, InvoiceRequested, OrderPlaced};
use messenger_interop::Container;
use weld_messenger::{
    DelayStamp, Envelope, ErrorDetailsStamp, SentToFailureTransportStamp, StampBox,
    TransportMessageIdStamp, TransportNamesStamp, Worker, WorkerOptions,
};

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn positional(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if a.starts_with("--") {
            skip = true;
        } else {
            out.push(a.clone());
        }
    }
    out
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_ansi(false)
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let container = Container::new();
    let messenger = container.messenger();
    let pos = positional(args);
    match pos.first().map(String::as_str) {
        Some("consume") => {
            let receivers = &pos[1..];
            let options = WorkerOptions {
                limit: flag(args, "--limit").map(|v| v.parse()).transpose()?,
                time_limit: flag(args, "--time-limit")
                    .map(|v| v.parse().map(Duration::from_secs))
                    .transpose()?,
                sleep: Duration::from_millis(
                    flag(args, "--sleep-ms")
                        .map(|v| v.parse())
                        .transpose()?
                        .unwrap_or(200),
                ),
                ..WorkerOptions::default()
            };
            let stats = Worker::new(messenger, receivers.iter().cloned(), options)
                .run_until_signal()
                .await?;
            println!(
                "consumed handled={} failed={} retried={} sent_to_failure_transport={}",
                stats.handled, stats.failed, stats.retried, stats.sent_to_failure_transport
            );
        }
        Some("dispatch") => {
            let (kind, id) = match (pos.get(1), pos.get(2)) {
                (Some(k), Some(i)) => (k.as_str(), i.clone()),
                _ => return Err("usage: dispatch <order|invoice|failing> <id>".into()),
            };
            let mut stamps: Vec<StampBox> = Vec::new();
            if let Some(d) = flag(args, "--delay") {
                stamps.push(DelayStamp::new(d.parse()?).into());
            }
            if let Some(t) = flag(args, "--transport") {
                stamps.push(TransportNamesStamp::new(t.split(',')).into());
            }
            let envelope: Envelope = match kind {
                "order" => OrderPlaced {
                    order_id: id.clone(),
                    amount_cents: 4250,
                    items: vec!["book".into(), "pen / ink".into(), "zażółć".into()],
                    note: Some("gift \"wrap\"".into()),
                }
                .into(),
                "invoice" => InvoiceRequested {
                    order_id: id.clone(),
                    total_cents: 4250,
                    currency: "EUR".into(),
                }
                .into(),
                "failing" => FailingTask { id: id.clone() }.into(),
                other => return Err(format!("unknown message type \"{other}\"").into()),
            };
            let class = envelope.message().php_class().to_owned();
            let sent = messenger.dispatch(envelope, stamps).await?;
            let tid = sent
                .last::<TransportMessageIdStamp>()
                .map(|s| s.id.to_string())
                .unwrap_or_else(|| "-".into());
            println!("dispatched {class} {id} id={tid}");
        }
        Some("failed:show") => {
            let limit: usize = flag(args, "--limit")
                .map(|v| v.parse())
                .transpose()?
                .unwrap_or(usize::MAX);
            let failed = messenger.transport("failed")?;
            let mut n = 0;
            while n < limit {
                let Some(env) = failed.get().await?.pop() else {
                    break;
                };
                let err = env.last::<ErrorDetailsStamp>();
                println!(
                    "failed message class={} from={} retries={} error_class={} error=\"{}\" php_trace={}",
                    env.message().php_class(),
                    env.last::<SentToFailureTransportStamp>().map_or("-", |s| s.original_receiver_name.as_str()),
                    env.all::<weld_messenger::RedeliveryStamp>().len(),
                    err.map_or("-", |e| e.exception_class.as_str()),
                    err.map_or("-", |e| e.exception_message.as_str()),
                    err.is_some_and(|e| e.flatten_exception.is_some()),
                );
                failed.ack(&env).await?;
                n += 1;
            }
            println!("failed:show listed {n}");
        }
        Some("setup") => {
            messenger.setup_transports().await?;
            println!("transports set up");
        }
        _ => {
            return Err(
                "usage: consume | dispatch | failed:show | setup (see the source header)".into(),
            )
        }
    }
    Ok(())
}
