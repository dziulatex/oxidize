//! Unit of work against SQLite in memory: persist/flush ordering, identity map, change
//! tracking, collections, removal, transactions, lifecycle callbacks.

mod common;

use common::*;
use rust_decimal::Decimal;
use weld_orm::{criteria, Collection, Direction, Handle, Ref, Value};

#[tokio::test]
async fn persist_flush_find_and_identity_map() {
    let em = sqlite().await;
    let c = em.create(customer("a@example.com")).unwrap();
    // Order persisted before its customer: the commit order still inserts the customer first.
    let o = Handle::new(order("", &c));
    em.persist(&o).unwrap();
    em.flush().await.unwrap();
    assert_eq!(o.read().number, "AUTO", "pre_persist ran");
    let id = o.id();
    assert!(matches!(id, Value::Int(_)));
    let again = em.find::<Order>(id.clone()).await.unwrap().unwrap();
    assert!(
        Handle::ptr_eq(&o, &again),
        "identity map returns the same instance"
    );

    let em2 = weld_orm::EntityManager::new(em.database().clone());
    let fresh = em2.find::<Order>(id).await.unwrap().unwrap();
    assert!(!Handle::ptr_eq(&o, &fresh));
    let f = fresh.read();
    assert_eq!(f.total, Decimal::new(1999, 2));
    assert_eq!(f.customer.id(), c.id());
    assert!(
        f.customer.get().is_none(),
        "no lazy loading: only the foreign key"
    );
    assert!(!f.items.is_loaded());
}

#[tokio::test]
async fn updates_only_changed_rows_and_runs_pre_update() {
    let em = sqlite().await;
    let c = em.create(customer("b@example.com")).unwrap();
    let o = em.create(order("N1", &c)).unwrap();
    em.flush().await.unwrap();
    assert!(o.read().updated_at.is_none());
    em.flush().await.unwrap();
    assert!(o.read().updated_at.is_none(), "no change, no pre_update");
    o.write().status = Status::Paid;
    o.write().labels = vec!["x".into(), "y".into()];
    o.write().scratch = 7; // unmapped: ignored
    em.flush().await.unwrap();
    assert!(o.read().updated_at.is_some(), "pre_update ran");

    let em2 = weld_orm::EntityManager::new(em.database().clone());
    let r = em2.repository::<Order>();
    let paid = r.paid().await.unwrap();
    assert_eq!(paid.len(), 1);
    assert_eq!(paid[0].read().labels, vec!["x", "y"]);
    assert_eq!(paid[0].read().scratch, 0);
}

#[tokio::test]
async fn eager_loading_all_association_kinds() {
    let em = sqlite().await;
    let c = em.create(customer("c@example.com")).unwrap();
    em.create(Profile {
        customer: Ref::new(&c),
        birthday: None,
        external_id: Some(uuid::Uuid::nil()),
        ..Default::default()
    })
    .unwrap();
    let t1 = em
        .create(Tag {
            name: "red".into(),
            ..Default::default()
        })
        .unwrap();
    let t2 = em
        .create(Tag {
            name: "blue".into(),
            ..Default::default()
        })
        .unwrap();
    let o = em.create(order("N2", &c)).unwrap();
    o.write().tags.add(&t1);
    o.write().tags.add(&t2);
    for (p, q) in [("pen", 2), ("ink", 1)] {
        em.create(OrderItem {
            order: Ref::new(&o),
            product: p.into(),
            quantity: q,
            stock_ref: 9_000_000_000,
            ..Default::default()
        })
        .unwrap();
    }
    em.flush().await.unwrap();
    assert!(matches!(t1.id(), Value::Uuid(_)), "uuid generated");

    let em2 = weld_orm::EntityManager::new(em.database().clone());
    let orders = em2
        .query::<Order>()
        .with("customer.profile")
        .with("items")
        .with("tags")
        .get_result()
        .await
        .unwrap();
    assert_eq!(orders.len(), 1);
    {
        let o2 = orders[0].read();
        let cust = o2.customer.get().expect("customer loaded").read();
        assert_eq!(cust.email, "c@example.com");
        assert_eq!(cust.address.city, "Kraków");
        assert!(
            cust.profile.get().is_some(),
            "nested inverse one-to-one loaded"
        );
        let mut products: Vec<String> = o2.items.iter().map(|i| i.read().product.clone()).collect();
        products.sort();
        assert_eq!(products, vec!["ink", "pen"]);
        assert_eq!(
            o2.items.iter().next().unwrap().read().stock_ref,
            9_000_000_000
        );
        assert_eq!(o2.tags.len(), 2);
    }

    // Inverse many-to-many and one-to-many from the other side.
    let tags = em2.repository::<Tag>().find_all().await.unwrap();
    em2.load(&tags, "orders").await.unwrap();
    assert!(tags.iter().all(|t| t.read().orders.len() == 1));
    let cs = em2.repository::<Customer>().find_all().await.unwrap();
    em2.load(&cs, "orders.items").await.unwrap();
    assert_eq!(cs[0].read().orders.len(), 1);
    assert!(em2.load(&cs, "nope").await.is_err());
}

#[tokio::test]
async fn many_to_many_changes_are_diffed() {
    let em = sqlite().await;
    let c = em.create(customer("d@example.com")).unwrap();
    let t1 = em
        .create(Tag {
            name: "a".into(),
            ..Default::default()
        })
        .unwrap();
    let t2 = em
        .create(Tag {
            name: "b".into(),
            ..Default::default()
        })
        .unwrap();
    let o = em.create(order("N3", &c)).unwrap();
    o.write().tags.add(&t1);
    em.flush().await.unwrap();
    o.write().tags.remove(&t1);
    o.write().tags.add(&t2);
    em.flush().await.unwrap();

    let em2 = weld_orm::EntityManager::new(em.database().clone());
    let o2 = em2
        .query::<Order>()
        .with("tags")
        .get_single_result()
        .await
        .unwrap();
    let names: Vec<String> = o2
        .read()
        .tags
        .iter()
        .map(|t| t.read().name.clone())
        .collect();
    assert_eq!(names, vec!["b"]);
    // An unloaded owning collection must not be mutated.
    let em3 = weld_orm::EntityManager::new(em.database().clone());
    let o3 = em3.find::<Order>(o.id()).await.unwrap().unwrap();
    let t = em3.find::<Tag>(t1.id()).await.unwrap().unwrap();
    o3.write().tags.add(&t);
    let err = em3.flush().await.unwrap_err();
    assert!(err.to_string().contains("without being loaded"), "{err}");
}

#[tokio::test]
async fn remove_deletes_children_first_and_join_rows() {
    let em = sqlite().await;
    let c = em.create(customer("e@example.com")).unwrap();
    let t = em
        .create(Tag {
            name: "z".into(),
            ..Default::default()
        })
        .unwrap();
    let o = em.create(order("N4", &c)).unwrap();
    o.write().tags.add(&t);
    let item = em
        .create(OrderItem {
            order: Ref::new(&o),
            product: "p".into(),
            quantity: 1,
            ..Default::default()
        })
        .unwrap();
    em.flush().await.unwrap();
    // Parent removed first, child second: deletes are reordered by foreign keys.
    em.remove(&o).unwrap();
    em.remove(&item).unwrap();
    em.flush().await.unwrap();
    assert!(!em.contains(&o));
    let em2 = weld_orm::EntityManager::new(em.database().clone());
    assert_eq!(
        em2.repository::<Order>().count(criteria! {}).await.unwrap(),
        0
    );
    assert_eq!(
        em2.repository::<OrderItem>()
            .count(criteria! {})
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        em2.repository::<Tag>().count(criteria! {}).await.unwrap(),
        1
    );
}

#[tokio::test]
async fn unpersisted_relation_is_an_error() {
    let em = sqlite().await;
    let c = Handle::new(customer("f@example.com"));
    em.create(order("N5", &c)).unwrap();
    let err = em.flush().await.unwrap_err();
    assert!(err.to_string().contains("not persisted"), "{err}");
}

#[tokio::test]
async fn failed_flush_rolls_back_and_resets_ids() {
    let em = sqlite().await;
    let a = em.create(customer("dup@example.com")).unwrap();
    let b = em.create(customer("dup@example.com")).unwrap();
    assert!(em.flush().await.is_err(), "unique violation");
    assert!(a.id().is_null() && b.id().is_null(), "generated ids reset");
    em.remove(&b).unwrap();
    em.flush().await.unwrap();
    let em2 = weld_orm::EntityManager::new(em.database().clone());
    assert_eq!(
        em2.repository::<Customer>()
            .count(criteria! {})
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn explicit_transactions() {
    let em = sqlite().await;
    em.begin_transaction().await.unwrap();
    let c = em.create(customer("g@example.com")).unwrap();
    em.flush().await.unwrap();
    assert!(em.find::<Customer>(c.id()).await.unwrap().is_some());
    em.rollback().await.unwrap();
    em.clear();
    assert!(em.find::<Customer>(c.id()).await.unwrap().is_none());

    let id = em
        .transactional(|em| async move {
            let c = em.create(customer("h@example.com"))?;
            Ok(c)
        })
        .await
        .unwrap()
        .id();
    em.clear();
    assert!(em.find::<Customer>(id).await.unwrap().is_some());
}

#[tokio::test]
async fn self_reference_cycle_is_deferred() {
    let em = sqlite().await;
    let root = em
        .create(Category {
            name: "root".into(),
            ..Default::default()
        })
        .unwrap();
    root.write().parent = Ref::new(&root);
    let child = Handle::new(Category {
        name: "child".into(),
        parent: Ref::new(&root),
        ..Default::default()
    });
    em.persist(&child).unwrap();
    em.flush().await.unwrap();
    let em2 = weld_orm::EntityManager::new(em.database().clone());
    let r = em2.find::<Category>(root.id()).await.unwrap().unwrap();
    assert_eq!(r.read().parent.id(), root.id());
}

#[tokio::test]
async fn query_builder_joins_filters_and_counts() {
    let em = sqlite().await;
    let c1 = em.create(customer("x@one.test")).unwrap();
    let c2 = em.create(customer("y@two.test")).unwrap();
    for (n, c, total) in [("A", &c1, 500), ("B", &c1, 2500), ("C", &c2, 9900)] {
        let o = em.create(order(n, c)).unwrap();
        o.write().total = Decimal::new(total, 2);
    }
    em.flush().await.unwrap();
    let f = Order::fields();
    let cf = Customer::fields();
    let q = em
        .query::<Order>()
        .join(f.customer)
        .filter(cf.email.like("%@one.test"))
        .filter(f.total.gt(Decimal::new(1000, 2)))
        .order_by(f.number, Direction::Desc);
    assert!(q.to_sql().unwrap().contains("INNER JOIN \"customer\""));
    let r = q.get_result().await.unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].read().number, "B");
    assert_eq!(
        em.query::<Order>()
            .filter(f.note.is_null())
            .count()
            .await
            .unwrap(),
        3
    );
    let by_customer = em
        .repository::<Order>()
        .find_by(criteria! { "customer" => c2.id() }, &[], None, None)
        .await;
    assert_eq!(by_customer.unwrap().len(), 1);
    let none = em
        .repository::<Order>()
        .find_one_by(criteria! { "number" => "nope" })
        .await
        .unwrap();
    assert!(none.is_none());
    let joined = em
        .query::<Customer>()
        .join(cf.orders)
        .filter(f.number.is_in(["A".to_string(), "B".to_string()]))
        .get_result()
        .await
        .unwrap();
    assert_eq!(
        joined.len(),
        1,
        "rows repeated by the to-many join are deduplicated"
    );
    assert!(em
        .repository::<Order>()
        .find_by(criteria! { "unknown" => 1 }, &[], None, None)
        .await
        .is_err());
}

#[tokio::test]
async fn get_reference_and_detach() {
    let em = sqlite().await;
    let c = em.create(customer("r@example.com")).unwrap();
    em.flush().await.unwrap();
    let em2 = weld_orm::EntityManager::new(em.database().clone());
    let reference: Ref<Customer> = em2.get_reference(c.id());
    assert!(reference.get().is_none());
    let mut o = order("R1", &c);
    o.customer = reference;
    let o = em2.create(o).unwrap();
    em2.flush().await.unwrap();
    em2.detach(&o);
    o.write().number = "changed".into();
    em2.flush().await.unwrap();
    let em3 = weld_orm::EntityManager::new(em.database().clone());
    assert_eq!(
        em3.find::<Order>(o.id())
            .await
            .unwrap()
            .unwrap()
            .read()
            .number,
        "R1"
    );
    let _ = Collection::<Tag>::new();
}
