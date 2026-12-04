//! The Rust half of the weld-orm interop E2E (`e2e.sh`), on `$DATABASE_URL`:
//!
//! ```text
//! orm-e2e check METADATA.json   schema_check: Rust entities vs Doctrine metadata and vs the DB
//! orm-e2e dump FILE             canonical JSON of what weld-orm reads (compared with PHP's)
//! orm-e2e mutate                persist / update / remove through the unit of work
//! ```

use orm_demo::entity::*;
use orm_demo::Container;
use std::process::ExitCode;
use weld_orm::chrono::{DateTime, NaiveDate, NaiveTime};
use weld_orm::rust_decimal::Decimal;
use weld_orm::schema_check::{self, Severity};
use weld_orm::{criteria, Collection, Entity, EntityManager, InverseRef, Ref, Result};

async fn check(metadata: &str) -> Result<bool> {
    let doc: weld_orm::metadata::MetadataDocument =
        serde_json::from_str(&std::fs::read_to_string(metadata)?)?;
    // Touch one entity so that the registrations of this crate are linked in.
    let _ = Order::metadata();
    let rust = weld_orm::registered_entities();
    let mut ok = true;
    for (what, diffs) in [
        (
            "Doctrine metadata",
            schema_check::compare_with_doctrine(&rust, &doc),
        ),
        (
            "database schema",
            schema_check::compare_with_database(&rust, Container::new().database().as_ref())
                .await?,
        ),
    ] {
        let errors = diffs
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();
        for d in &diffs {
            println!("  {d}");
        }
        println!(
            "schema_check vs {what}: {} entities, {errors} errors, {} warnings",
            rust.len(),
            diffs.len() - errors
        );
        ok &= errors == 0;
    }
    Ok(ok)
}

async fn mutate(c: &Container) -> Result<()> {
    let em: EntityManager = (*c.entity_manager()).clone();
    let carol = em.create(Customer {
        id: None,
        email: "carol@example.com".into(),
        created_at: NaiveDate::from_ymd_opt(2026, 6, 1)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap(),
        address: Address {
            street: "Ulica Rust 7".into(),
            city: "Łódź".into(),
            zip: Some("90-001".into()),
        },
        orders: Collection::new(),
        profile: InverseRef::default(),
    })?;
    em.create(Profile {
        id: None,
        customer: Ref::new(&carol),
        birthday: Some(NaiveDate::from_ymd_opt(2000, 2, 29).unwrap()),
        external_id: Some(
            weld_orm::uuid::Uuid::parse_str("6ba7b810-9dad-11d1-80b4-00c04fd430c8").unwrap(),
        ),
        opens_at: Some(NaiveTime::from_hms_opt(23, 59, 59).unwrap()),
    })?;
    let rust_tag = em.create(Tag {
        id: None,
        name: "rust".into(),
        orders: Collection::new(),
    })?;
    let red = em
        .repository::<Tag>()
        .find_one_by(criteria! { "name" => "red" })
        .await?
        .expect("tag red");
    let order = em.create(Order {
        id: None,
        number: "RUST-1".into(),
        status: OrderStatus::Paid,
        priority: Some(Priority::Low),
        total: Decimal::new(9999, 2),
        placed_at: DateTime::parse_from_rfc3339("2026-07-04T18:45:00+05:30").unwrap(),
        meta: Some(serde_json::json!({"from": "rust", "n": [1, 2.5, null], "ok": true})),
        labels: vec!["rust".into(), "b2b".into()],
        note: None,
        updated_at: None,
        customer: Ref::new(&carol),
        items: Collection::new(),
        tags: Collection::new(),
    })?;
    order.write().tags.add(&rust_tag);
    order.write().tags.add(&red);
    em.create(OrderItem {
        id: None,
        order: Ref::new(&order),
        product: "crab".into(),
        quantity: -3,
        discount: Some(1.0e-3),
        stock_ref: i64::MAX,
        gift: true,
    })?;

    // Update a row PHP created; its many-to-many must be loaded before it is changed.
    let php1 = em
        .query::<Order>()
        .filter(Order::fields().number.eq("PHP-1"))
        .with("tags")
        .with("items")
        .get_single_result()
        .await?;
    {
        let mut o = php1.write();
        o.total = Decimal::new(10, 2);
        o.note = None;
        o.labels = vec![];
        o.meta = Some(serde_json::json!({"edited_by": "rust"}));
        let blue = o
            .tags
            .iter()
            .find(|t| t.read().name == "blue")
            .cloned()
            .expect("blue");
        o.tags.remove(&blue);
    }
    let ink = php1
        .read()
        .items
        .iter()
        .find(|i| i.read().product == "ink")
        .cloned()
        .expect("ink");
    em.remove(&ink)?;
    em.flush().await?;

    // A container-built service with an autowired repository.
    assert!(c.shop().ship("PHP-2").await?, "PHP-2 exists");
    println!("paid orders after mutate: {}", c.shop().paid_count().await?);
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let c = Container::new();
    let result = match args.first().map(String::as_str) {
        Some("check") => check(
            args.get(1)
                .map(String::as_str)
                .unwrap_or("doctrine-metadata.json"),
        )
        .await
        .map(|ok| ok.then_some(())),
        Some("dump") => {
            async {
                let em = (*c.entity_manager()).clone();
                let json = orm_demo::dump::dump(&em).await?;
                std::fs::write(
                    args.get(1).expect("dump FILE"),
                    serde_json::to_string_pretty(&json)?,
                )?;
                Ok(Some(()))
            }
            .await
        }
        Some("mutate") => mutate(&c).await.map(Some),
        _ => {
            eprintln!("usage: orm-e2e check METADATA | dump FILE | mutate");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(Some(())) => ExitCode::SUCCESS,
        Ok(None) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
