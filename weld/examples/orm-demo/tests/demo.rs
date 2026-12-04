//! The generated entities stay in sync with Doctrine's metadata, match Doctrine's SQLite
//! DDL, and the Weld container wires the entity manager and repositories.

use orm_demo::entity::*;
use std::path::Path;
use weld_orm::metadata::MetadataDocument;
use weld_orm::schema_check::{self, Severity};
use weld_orm::{codegen, Entity, Statement};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn doctrine() -> MetadataDocument {
    serde_json::from_str(
        &std::fs::read_to_string(Path::new(ROOT).join("doctrine-metadata.json")).unwrap(),
    )
    .unwrap()
}

#[test]
fn generated_entities_match_codegen_output() {
    let g = codegen::generate(&doctrine()).unwrap();
    assert!(g.warnings.is_empty(), "{:?}", g.warnings);
    for (name, content) in &g.files {
        let on_disk =
            std::fs::read_to_string(Path::new(ROOT).join("src/entity").join(name)).unwrap();
        assert_eq!(
            &on_disk, content,
            "src/entity/{name} drifted from `weld-orm codegen`"
        );
    }
}

#[test]
fn rust_mappings_equal_doctrine_metadata() {
    let _ = Order::metadata();
    let rust = weld_orm::registered_entities();
    assert_eq!(rust.len(), 5);
    let diffs = schema_check::compare_with_doctrine(&rust, &doctrine());
    assert!(diffs.is_empty(), "{diffs:#?}");
}

#[test]
fn schema_check_reports_drift() {
    let mut doc = doctrine();
    let order = doc.entities.iter_mut().find(|e| e.name == "Order").unwrap();
    order
        .fields
        .iter_mut()
        .find(|f| f.column == "note")
        .unwrap()
        .nullable = false;
    order.fields.retain(|f| f.column != "labels");
    let _ = Order::metadata();
    let diffs = schema_check::compare_with_doctrine(&weld_orm::registered_entities(), &doc);
    let text: Vec<String> = diffs.iter().map(ToString::to_string).collect();
    assert!(
        text.iter().any(|d| d.contains("orders.note: nullable")),
        "{text:?}"
    );
    assert!(
        text.iter()
            .any(|d| d.contains("orders.labels: column mapped in Rust but not in Doctrine")),
        "{text:?}"
    );
    assert!(diffs.iter().all(|d| d.severity == Severity::Error));
}

async fn container_on_doctrine_schema() -> orm_demo::Container {
    // SAFETY: set before any thread reads the environment in this test binary.
    unsafe { std::env::set_var("DATABASE_URL", "sqlite::memory:") };
    let c = orm_demo::Container::new();
    let ddl = std::fs::read_to_string(Path::new(ROOT).join("tests/sqlite-schema.sql")).unwrap();
    for stmt in ddl.split(";\n").map(str::trim).filter(|s| !s.is_empty()) {
        c.database().execute(&Statement::raw(stmt)).await.unwrap();
    }
    c
}

#[tokio::test]
async fn container_wires_bundle_services_on_doctrine_ddl() {
    let c = container_on_doctrine_schema().await;
    let _ = Order::metadata();
    let diffs =
        schema_check::compare_with_database(&weld_orm::registered_entities(), &c.database())
            .await
            .unwrap();
    assert!(diffs.is_empty(), "{diffs:#?}");

    let em = c.entity_manager();
    let other = c.entity_manager();
    assert!(
        !std::sync::Arc::ptr_eq(&em, &other),
        "EntityManager is not shared"
    );
    assert!(
        std::sync::Arc::ptr_eq(&c.database(), &c.database()),
        "Database is shared"
    );

    let customer = em
        .create(Customer {
            id: None,
            email: "w@example.com".into(),
            created_at: weld_orm::chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
            address: Address::default(),
            orders: Default::default(),
            profile: Default::default(),
        })
        .unwrap();
    let order = em
        .create(Order {
            id: None,
            number: "W-1".into(),
            status: OrderStatus::Paid,
            priority: None,
            total: weld_orm::rust_decimal::Decimal::new(500, 2),
            placed_at: weld_orm::chrono::DateTime::parse_from_rfc3339("2026-01-01T10:00:00+01:00")
                .unwrap(),
            meta: None,
            labels: vec![],
            note: None,
            updated_at: None,
            customer: weld_orm::Ref::new(&customer),
            items: Default::default(),
            tags: Default::default(),
        })
        .unwrap();
    em.flush().await.unwrap();
    assert!(!order.id().is_null());

    assert_eq!(c.shop().paid_count().await.unwrap(), 1);
    assert!(c.shop().ship("W-1").await.unwrap());
    assert_eq!(c.shop().paid_count().await.unwrap(), 0);
    let found = c
        .order_repository()
        .with_status(OrderStatus::Shipped)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert!(
        found[0].read().customer.get().is_some(),
        "with(\"customer\") loaded the association"
    );
}
