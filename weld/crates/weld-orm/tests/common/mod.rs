//! Test entities covering every mapping kind, and their SQLite schema (as Doctrine's
//! `schema:create` would write it).
#![allow(dead_code)]

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use uuid::Uuid;
use weld_orm::{
    lifecycle_callbacks, BackedEnum, Collection, Database, Embeddable, Entity, EntityManager,
    EntityRepository, InverseRef, Ref, Repository,
};

#[derive(BackedEnum, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    #[value("new")]
    New,
    #[value("paid")]
    Paid,
    #[value("shipped")]
    Shipped,
}

#[derive(BackedEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[backed_enum(type = "int")]
pub enum Priority {
    #[value(1)]
    Low,
    #[value(5)]
    High,
}

#[derive(Embeddable, Clone, Debug, Default, PartialEq)]
pub struct Address {
    #[column(length = 120)]
    pub street: String,
    #[column(length = 60)]
    pub city: String,
    #[column(nullable = true, length = 10)]
    pub zip: Option<String>,
}

#[derive(Entity, Debug, Default)]
#[entity(table = "customer")]
#[unique_constraint(name = "uniq_customer_email", columns = ["email"])]
pub struct Customer {
    #[id]
    #[generated_value(strategy = "identity")]
    #[column(type = "integer")]
    pub id: Option<i32>,
    #[column(length = 180, unique = true)]
    pub email: String,
    #[column(type = "datetime_immutable")]
    pub created_at: NaiveDateTime,
    #[embedded]
    pub address: Address,
    #[one_to_many(mapped_by = "customer", order_by = "number ASC")]
    pub orders: Collection<Order>,
    #[one_to_one(mapped_by = "customer")]
    pub profile: InverseRef<Profile>,
}

#[derive(Entity, Debug)]
#[entity(table = "orders", repository = OrderRepository)]
#[index(name = "idx_orders_status", columns = ["status"])]
#[has_lifecycle_callbacks]
pub struct Order {
    #[id]
    #[generated_value]
    #[column(type = "integer")]
    pub id: Option<i32>,
    #[column(length = 32)]
    pub number: String,
    #[column(type = "string", length = 16)]
    pub status: Status,
    #[column(nullable = true)]
    pub priority: Option<Priority>,
    #[column(precision = 10, scale = 2)]
    pub total: Decimal,
    #[column(type = "datetimetz_immutable")]
    pub placed_at: DateTime<FixedOffset>,
    #[column(type = "json", nullable = true)]
    pub meta: Option<serde_json::Value>,
    #[column(type = "simple_array", nullable = true)]
    pub labels: Vec<String>,
    #[column(type = "text", nullable = true)]
    pub note: Option<String>,
    #[column(type = "datetime_immutable", nullable = true)]
    pub updated_at: Option<NaiveDateTime>,
    #[many_to_one(join_column = "customer_id", nullable = false, inversed_by = "orders")]
    pub customer: Ref<Customer>,
    #[one_to_many(mapped_by = "order")]
    pub items: Collection<OrderItem>,
    #[many_to_many(join_table = "order_tag")]
    pub tags: Collection<Tag>,
    /// Not mapped.
    pub scratch: u32,
}

#[lifecycle_callbacks]
impl Order {
    #[pre_persist]
    fn on_create(&mut self) {
        if self.number.is_empty() {
            self.number = "AUTO".into();
        }
    }
    #[pre_update]
    fn on_update(&mut self) {
        self.updated_at = Some(
            NaiveDate::from_ymd_opt(2030, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
        );
    }
}

#[derive(Repository)]
#[repository(entity = Order)]
pub struct OrderRepository(EntityRepository<Order>);

impl OrderRepository {
    pub async fn paid(&self) -> weld_orm::Result<Vec<weld_orm::Handle<Order>>> {
        self.find_by(
            weld_orm::criteria! { "status" => Status::Paid },
            &[],
            None,
            None,
        )
        .await
    }
}

#[derive(Entity, Debug, Default)]
#[entity(table = "order_item")]
pub struct OrderItem {
    #[id]
    #[generated_value]
    #[column(type = "integer")]
    pub id: Option<i32>,
    #[many_to_one(nullable = false, inversed_by = "items")]
    pub order: Ref<Order>,
    #[column(length = 100)]
    pub product: String,
    #[column(type = "smallint")]
    pub quantity: i16,
    #[column(type = "float", nullable = true)]
    pub discount: Option<f64>,
    #[column(type = "bigint")]
    pub stock_ref: i64,
    #[column(type = "boolean")]
    pub gift: bool,
}

#[derive(Entity, Debug, Default)]
#[entity(table = "tag")]
pub struct Tag {
    #[id]
    #[generated_value(strategy = "uuid")]
    #[column(type = "uuid")]
    pub id: Option<Uuid>,
    #[column(length = 40)]
    pub name: String,
    #[many_to_many(mapped_by = "tags")]
    pub orders: Collection<Order>,
}

#[derive(Entity, Debug, Default)]
#[entity(table = "profile")]
pub struct Profile {
    #[id]
    #[generated_value]
    #[column(type = "integer")]
    pub id: Option<i32>,
    #[one_to_one(join_column = "customer_id", nullable = false)]
    pub customer: Ref<Customer>,
    #[column(type = "date", nullable = true)]
    pub birthday: Option<NaiveDate>,
    #[column(type = "guid", nullable = true)]
    pub external_id: Option<Uuid>,
}

/// A self-referencing entity (nullable parent), for commit-order cycles.
#[derive(Entity, Debug, Default)]
#[entity(table = "category")]
pub struct Category {
    #[id]
    #[generated_value]
    #[column(type = "integer")]
    pub id: Option<i32>,
    #[column(length = 40)]
    pub name: String,
    #[many_to_one(join_column = "parent_id")]
    pub parent: Ref<Category>,
}

pub const SQLITE_SCHEMA: &str = r#"
CREATE TABLE customer (id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, email VARCHAR(180) NOT NULL, created_at DATETIME NOT NULL,
  address_street VARCHAR(120) NOT NULL, address_city VARCHAR(60) NOT NULL, address_zip VARCHAR(10) DEFAULT NULL);
CREATE UNIQUE INDEX uniq_customer_email ON customer (email);
CREATE TABLE orders (id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, number VARCHAR(32) NOT NULL, status VARCHAR(16) NOT NULL,
  priority INTEGER DEFAULT NULL, total NUMERIC(10, 2) NOT NULL, placed_at DATETIME NOT NULL, meta CLOB DEFAULT NULL,
  labels CLOB DEFAULT NULL, note CLOB DEFAULT NULL, updated_at DATETIME DEFAULT NULL, customer_id INTEGER NOT NULL,
  CONSTRAINT fk_orders_customer FOREIGN KEY (customer_id) REFERENCES customer (id));
CREATE TABLE order_item (id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, product VARCHAR(100) NOT NULL, quantity SMALLINT NOT NULL,
  discount DOUBLE PRECISION DEFAULT NULL, stock_ref BIGINT NOT NULL, gift BOOLEAN NOT NULL, order_id INTEGER NOT NULL,
  CONSTRAINT fk_item_order FOREIGN KEY (order_id) REFERENCES orders (id));
CREATE TABLE tag (id BLOB NOT NULL PRIMARY KEY, name VARCHAR(40) NOT NULL);
CREATE TABLE order_tag (order_id INTEGER NOT NULL, tag_id BLOB NOT NULL, PRIMARY KEY (order_id, tag_id),
  CONSTRAINT fk_ot_order FOREIGN KEY (order_id) REFERENCES orders (id) ON DELETE CASCADE,
  CONSTRAINT fk_ot_tag FOREIGN KEY (tag_id) REFERENCES tag (id) ON DELETE CASCADE);
CREATE TABLE profile (id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, birthday DATE DEFAULT NULL, external_id CHAR(36) DEFAULT NULL,
  customer_id INTEGER NOT NULL UNIQUE, CONSTRAINT fk_profile_customer FOREIGN KEY (customer_id) REFERENCES customer (id));
CREATE TABLE category (id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, name VARCHAR(40) NOT NULL, parent_id INTEGER DEFAULT NULL,
  CONSTRAINT fk_cat_parent FOREIGN KEY (parent_id) REFERENCES category (id));
"#;

pub async fn sqlite() -> EntityManager {
    let db = Database::connect("sqlite::memory:").await.expect("sqlite");
    for stmt in SQLITE_SCHEMA
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        db.execute(&weld_orm::Statement::raw(stmt))
            .await
            .expect(stmt);
    }
    EntityManager::new(db)
}

pub fn ts(s: &str) -> NaiveDateTime {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
}

pub fn tz(s: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(s).unwrap()
}

pub fn customer(email: &str) -> Customer {
    Customer {
        email: email.into(),
        created_at: ts("2026-01-02 03:04:05"),
        address: Address {
            street: "Main 1".into(),
            city: "Kraków".into(),
            zip: None,
        },
        ..Default::default()
    }
}

pub fn order(number: &str, customer: &weld_orm::Handle<Customer>) -> Order {
    Order {
        id: None,
        number: number.into(),
        status: Status::New,
        priority: None,
        total: Decimal::new(1999, 2),
        placed_at: tz("2026-03-29T01:30:00+00:00"),
        meta: None,
        labels: vec![],
        note: None,
        updated_at: None,
        customer: Ref::new(customer),
        items: Collection::new(),
        tags: Collection::new(),
        scratch: 0,
    }
}

pub fn _assert_repository_trait() {
    fn takes<R: Repository<Order>>() {}
    takes::<OrderRepository>();
    let _ = Order::metadata();
}
