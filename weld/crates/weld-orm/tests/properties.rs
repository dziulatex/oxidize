//! Property tests on SQLite (foreign keys enforced):
//! - type round trips: what an entity writes is what a fresh manager reads back;
//! - commit order: any persist order of a random parent/child forest flushes without a
//!   foreign-key violation, and so does removing everything in any order;
//! - change tracking: random edits are all persisted, a flush without edits writes nothing.

mod common;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use common::*;
use proptest::prelude::*;
use rust_decimal::Decimal;
use weld_orm::{criteria, EntityManager, Handle, Ref};

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn naive() -> impl Strategy<Value = NaiveDateTime> {
    (0i64..4_000_000_000).prop_map(|s| DateTime::from_timestamp(s, 0).unwrap().naive_utc())
}

fn tz() -> impl Strategy<Value = DateTime<FixedOffset>> {
    (naive(), -12i32..14).prop_map(|(t, h)| {
        FixedOffset::east_opt(h * 3600)
            .unwrap()
            .from_utc_datetime(&t)
    })
}

/// Decimals that fit NUMERIC(10, 2) and survive SQLite's REAL storage (15 digits).
fn decimal() -> impl Strategy<Value = Decimal> {
    (-9_999_999_999_i64..9_999_999_999).prop_map(|c| Decimal::new(c, 2))
}

fn json() -> impl Strategy<Value = serde_json::Value> {
    let leaf = prop_oneof![
        Just(serde_json::Value::Null),
        any::<bool>().prop_map(serde_json::Value::from),
        any::<i32>().prop_map(serde_json::Value::from),
        "[a-zżółć ]{0,6}".prop_map(serde_json::Value::from),
    ];
    leaf.prop_recursive(2, 8, 3, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..3).prop_map(serde_json::Value::from),
            prop::collection::btree_map("[a-z]{1,3}", inner, 1..3)
                .prop_map(|m| serde_json::Value::Object(m.into_iter().collect())),
        ]
    })
}

#[derive(Debug, Clone)]
struct Row {
    status: Status,
    priority: Option<Priority>,
    total: Decimal,
    placed_at: DateTime<FixedOffset>,
    meta: Option<serde_json::Value>,
    labels: Vec<String>,
    note: Option<String>,
    updated_at: Option<NaiveDateTime>,
    quantity: i16,
    discount: Option<f64>,
    stock_ref: i64,
    gift: bool,
    birthday: Option<NaiveDate>,
    external: Option<uuid::Uuid>,
}

fn row() -> impl Strategy<Value = Row> {
    (
        (
            prop_oneof![Just(Status::New), Just(Status::Paid), Just(Status::Shipped)],
            prop::option::of(prop_oneof![Just(Priority::Low), Just(Priority::High)]),
            decimal(),
            tz(),
            prop::option::of(json()),
            prop::collection::vec("[a-z0-9]{1,5}", 0..4),
            prop::option::of("\\PC{0,20}"),
        ),
        (
            prop::option::of(naive()),
            any::<i16>(),
            prop::option::of(-1.0e9f64..1.0e9),
            any::<i64>(),
            any::<bool>(),
            prop::option::of(
                (1i32..9999, 1u32..365).prop_map(|(y, d)| NaiveDate::from_yo_opt(y, d).unwrap()),
            ),
            prop::option::of(any::<u128>().prop_map(uuid::Uuid::from_u128)),
        ),
    )
        .prop_map(
            |(
                (status, priority, total, placed_at, meta, labels, note),
                (updated_at, quantity, discount, stock_ref, gift, birthday, external),
            )| Row {
                status,
                priority,
                total,
                placed_at,
                meta,
                labels,
                note,
                updated_at,
                quantity,
                discount,
                stock_ref,
                gift,
                birthday,
                external,
            },
        )
}

async fn write_and_read(r: &Row) -> (Row, EntityManager) {
    let em = sqlite().await;
    let c = em.create(customer("p@example.com")).unwrap();
    em.create(Profile {
        customer: Ref::new(&c),
        birthday: r.birthday,
        external_id: r.external,
        ..Default::default()
    })
    .unwrap();
    let mut o = order("P", &c);
    (
        o.status,
        o.priority,
        o.total,
        o.placed_at,
        o.meta,
        o.labels,
        o.note,
    ) = (
        r.status,
        r.priority,
        r.total,
        r.placed_at,
        r.meta.clone(),
        r.labels.clone(),
        r.note.clone(),
    );
    let o = em.create(o).unwrap();
    o.write().updated_at = r.updated_at; // set after pre_persist
    em.create(OrderItem {
        order: Ref::new(&o),
        product: "x".into(),
        quantity: r.quantity,
        discount: r.discount,
        stock_ref: r.stock_ref,
        gift: r.gift,
        ..Default::default()
    })
    .unwrap();
    em.flush().await.unwrap();

    let fresh = EntityManager::new(em.database().clone());
    let o = fresh.find::<Order>(o.id()).await.unwrap().unwrap();
    let i = fresh
        .repository::<OrderItem>()
        .find_all()
        .await
        .unwrap()
        .remove(0);
    let p = fresh
        .repository::<Profile>()
        .find_all()
        .await
        .unwrap()
        .remove(0);
    let (o, i, p) = (o.read(), i.read(), p.read());
    let back = Row {
        status: o.status,
        priority: o.priority,
        total: o.total,
        placed_at: o.placed_at,
        meta: o.meta.clone(),
        labels: o.labels.clone(),
        note: o.note.clone(),
        updated_at: o.updated_at,
        quantity: i.quantity,
        discount: i.discount,
        stock_ref: i.stock_ref,
        gift: i.gift,
        birthday: p.birthday,
        external: p.external_id,
    };
    (back, fresh)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, .. ProptestConfig::default() })]

    #[test]
    fn values_round_trip_through_sqlite(r in row()) {
        let (back, _) = rt().block_on(write_and_read(&r));
        prop_assert_eq!(back.status, r.status);
        prop_assert_eq!(back.priority, r.priority);
        prop_assert_eq!(back.total, r.total, "decimals compare numerically");
        // DBAL on SQLite keeps the wall-clock time and drops the offset (read back as UTC).
        prop_assert_eq!(back.placed_at.naive_utc(), r.placed_at.naive_local());
        prop_assert_eq!(&back.meta, &r.meta);
        prop_assert_eq!(&back.labels, &r.labels);
        prop_assert_eq!(&back.note, &r.note);
        prop_assert_eq!(back.updated_at, r.updated_at);
        prop_assert_eq!((back.quantity, back.stock_ref, back.gift), (r.quantity, r.stock_ref, r.gift));
        prop_assert_eq!(back.discount, r.discount);
        prop_assert_eq!(back.birthday, r.birthday);
        prop_assert_eq!(back.external, r.external);
    }

    /// A random forest of categories (parent pointers to earlier nodes), persisted in a
    /// random order: inserts follow the foreign keys; removing all in any order works too.
    #[test]
    fn flush_order_respects_foreign_keys(
        parents in prop::collection::vec(any::<prop::sample::Index>(), 1..12),
        persist_order in Just(()).prop_perturb(|_, mut rng| rng.random::<u64>()),
        remove_seed in any::<u64>(),
    ) {
        rt().block_on(async {
            let em = sqlite().await;
            let mut nodes: Vec<Handle<Category>> = Vec::new();
            for (i, p) in parents.iter().enumerate() {
                let parent = (i > 0 && i % 3 != 0).then(|| nodes[p.index(i)].clone());
                let mut c = Category { name: format!("c{i}"), ..Default::default() };
                if let Some(p) = &parent { c.parent = Ref::new(p); }
                nodes.push(Handle::new(c));
            }
            let mut order: Vec<usize> = (0..nodes.len()).collect();
            shuffle(&mut order, persist_order);
            for &i in &order { em.persist(&nodes[i]).unwrap(); }
            em.flush().await.unwrap();
            let fresh = EntityManager::new(em.database().clone());
            for n in &nodes {
                let loaded = fresh.find::<Category>(n.id()).await.unwrap().unwrap();
                prop_assert_eq!(loaded.read().parent.id(), n.read().parent.id());
            }
            let mut order: Vec<usize> = (0..nodes.len()).collect();
            shuffle(&mut order, remove_seed);
            for &i in &order { em.remove(&nodes[i]).unwrap(); }
            em.flush().await.unwrap();
            prop_assert_eq!(fresh.repository::<Category>().count(criteria! {}).await.unwrap(), 0);
            Ok(())
        })?;
    }

    /// Every edit reaches the database; a flush without edits issues no UPDATE (checked
    /// with `pre_update`, which only runs for a non-empty change set).
    #[test]
    fn change_tracking_persists_exactly_the_edits(edits in prop::collection::vec((0usize..4, row()), 0..6)) {
        rt().block_on(async {
            let em = sqlite().await;
            let c = em.create(customer("t@example.com")).unwrap();
            let o = em.create(order("T", &c)).unwrap();
            em.flush().await.unwrap();
            em.flush().await.unwrap();
            prop_assert!(o.read().updated_at.is_none(), "no-op flush ran pre_update");
            let initial = (o.read().total, o.read().note.clone(), o.read().labels.clone(), o.read().status);
            let mut expected = initial.clone();
            for (what, r) in &edits {
                let mut w = o.write();
                match what {
                    0 => { w.total = r.total; expected.0 = r.total; }
                    1 => { w.note = r.note.clone(); expected.1 = r.note.clone(); }
                    2 => { w.labels = r.labels.clone(); expected.2 = r.labels.clone(); }
                    _ => { w.status = r.status; expected.3 = r.status; }
                }
            }
            // Edits that cancel out leave the snapshot equal: no UPDATE, no pre_update.
            let changed = expected != initial;
            em.flush().await.unwrap();
            prop_assert_eq!(o.read().updated_at.is_some(), changed);
            let fresh = EntityManager::new(em.database().clone());
            let back = fresh.find::<Order>(o.id()).await.unwrap().unwrap();
            let b = back.read();
            prop_assert_eq!((b.total, b.note.clone(), b.labels.clone(), b.status), expected);
            Ok(())
        })?;
    }
}

fn shuffle(v: &mut [usize], mut seed: u64) {
    for i in (1..v.len()).rev() {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        v.swap(i, (seed >> 33) as usize % (i + 1));
    }
}

#[test]
fn time_values_round_trip() {
    let t = NaiveTime::from_hms_opt(23, 59, 59).unwrap();
    let v = weld_orm::DbValue::to_value(&t);
    let back: NaiveTime = weld_orm::DbValue::from_value(v).unwrap();
    assert_eq!(back, t);
}
