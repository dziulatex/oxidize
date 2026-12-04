//! `#[message]` and `#[as_message_handler]` on functions and impl blocks.

mod common;

use std::sync::Arc;

use common::*;
use weld_messenger::*;

#[as_message_handler(priority = 5)]
async fn on_order(msg: OrderPlaced) -> Result<i64, HandlerError> {
    Ok(msg.amount_cents)
}

#[as_message_handler(from_transport = "invoices")]
fn on_invoice_sync(msg: InvoiceRequested, env: &Envelope) -> Result<String, std::io::Error> {
    Ok(format!("{} retry {}", msg.order_id, env.retry_count()))
}

pub struct Greeter {
    prefix: String,
}

#[as_message_handler]
impl Greeter {
    pub async fn __invoke(&self, msg: OrderPlaced) -> Result<String, HandlerError> {
        Ok(format!("{} {}", self.prefix, msg.order_id))
    }
}

pub struct Multi;

#[as_message_handler(bus = "command.bus")]
impl Multi {
    #[as_message_handler]
    fn on_invoice(&self, _msg: InvoiceRequested) {}

    #[as_message_handler(priority = 3, from_transport = "tasks")]
    async fn on_task(&self, _msg: FailingTask, env: &Envelope) -> Result<u32, HandlerError> {
        Ok(env.retry_count())
    }

    #[allow(dead_code)]
    fn not_a_handler(&self) {}
}

#[test]
fn message_maps_php_class_and_registers_a_decoder() {
    assert_eq!(
        <OrderPlaced as Message>::PHP_CLASS,
        "App\\Message\\Interop\\OrderPlaced"
    );
    let r = MessageRegistry::from_inventory();
    for c in [
        "App\\Message\\Interop\\OrderPlaced",
        "App\\Message\\Interop\\InvoiceRequested",
        "App\\Message\\Interop\\FailingTask",
    ] {
        assert!(r.contains(c), "{c}");
    }
    let m = r
        .decode("App\\Message\\Interop\\FailingTask", r#"{"id":"f"}"#)
        .unwrap();
    assert_eq!(m.as_any().downcast_ref::<FailingTask>().unwrap().id, "f");
}

#[test]
fn free_functions_are_collected_from_the_inventory() {
    let l = HandlersLocator::from_inventory();
    let names: Vec<&str> = l.all().iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&"macros::on_order"), "{names:?}");
    let d = l
        .all()
        .iter()
        .find(|d| d.name == "macros::on_order")
        .unwrap();
    assert_eq!(
        (d.priority, d.handles),
        (5, "App\\Message\\Interop\\OrderPlaced")
    );
    let d = l
        .all()
        .iter()
        .find(|d| d.name == "macros::on_invoice_sync")
        .unwrap();
    assert_eq!(d.from_transport.as_deref(), Some("invoices"));
}

#[tokio::test]
async fn generated_handlers_run() {
    let l = HandlersLocator::from_inventory();
    let d = l
        .all()
        .iter()
        .find(|d| d.name == "macros::on_order")
        .unwrap();
    assert_eq!(
        d.handler.call(&Envelope::new(order("o"))).await.unwrap(),
        4250
    );

    let d = l
        .all()
        .iter()
        .find(|d| d.name == "macros::on_invoice_sync")
        .unwrap();
    let env = Envelope::new(InvoiceRequested {
        order_id: "o".into(),
        total_cents: 1,
        currency: "EUR".into(),
    })
    .with(RedeliveryStamp::new(2));
    assert_eq!(d.handler.call(&env).await.unwrap(), "o retry 2");
}

#[tokio::test]
async fn impl_blocks_provide_handlers_with_their_state() {
    let g: Arc<dyn HandlerProvider> = Arc::new(Greeter {
        prefix: "hello".into(),
    });
    let ds = g.message_handlers();
    assert_eq!(ds.len(), 1);
    assert!(ds[0].name.ends_with("Greeter::__invoke"), "{}", ds[0].name);
    assert_eq!(
        ds[0]
            .handler
            .call(&Envelope::new(order("o-9")))
            .await
            .unwrap(),
        "hello o-9"
    );

    let ds = Arc::new(Multi).message_handlers();
    assert_eq!(ds.len(), 2);
    assert!(ds.iter().all(|d| d.bus.as_deref() == Some("command.bus")));
    let task = ds.iter().find(|d| d.name.ends_with("::on_task")).unwrap();
    assert_eq!(
        (task.priority, task.from_transport.as_deref()),
        (3, Some("tasks"))
    );
    let env = Envelope::new(FailingTask { id: "t".into() }).with(RedeliveryStamp::new(4));
    assert_eq!(task.handler.call(&env).await.unwrap(), 4);
}

#[tokio::test]
async fn providers_feed_the_bus() {
    let m = Messenger::builder()
        .handlers(HandlersLocator::new().with_providers([Arc::new(Greeter {
            prefix: "hi".into(),
        }) as Arc<dyn HandlerProvider>]))
        .build()
        .unwrap();
    let env = m.dispatch(order("o-1"), vec![]).await.unwrap();
    assert_eq!(env.last::<HandledStamp>().unwrap().result, "hi o-1");
}

#[tokio::test]
async fn std_errors_convert_with_their_type_name() {
    #[as_message_handler(bus = "never.used")]
    async fn io_fails(_m: FailingTask) -> Result<(), std::io::Error> {
        Err(std::io::Error::other("disk full"))
    }
    let d = HandlersLocator::from_inventory()
        .all()
        .iter()
        .find(|d| d.name.ends_with("io_fails"))
        .cloned()
        .unwrap();
    let e = d
        .handler
        .call(&Envelope::new(FailingTask { id: "x".into() }))
        .await
        .unwrap_err();
    assert_eq!(
        (e.class.as_str(), e.message.as_str()),
        ("std::io::error::Error", "disk full")
    );
}
