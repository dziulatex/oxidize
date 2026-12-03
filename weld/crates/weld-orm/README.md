# weld-orm

A data-mapper ORM for Rust in the spirit of Doctrine ORM, built for "mode B": a Rust
application that progressively replaces a Symfony application **on the same database
tables** as its Doctrine entities. PHP and Rust read and write the same rows during the
migration; mappings are generated from Doctrine's metadata so they never drift.

```
Doctrine entities ──bin/console oxidize:orm:export-metadata──▶ metadata.json
metadata.json ──weld-orm codegen──▶ src/entity/*.rs   (#[derive(Entity)] structs)
Rust entities ⇄ live schema / Doctrine metadata ──schema_check──▶ differences
```

- `crates/weld-orm`: runtime (unit of work, identity map, repositories, query builder,
  sqlx for PostgreSQL and SQLite, sea-query for SQL), `codegen`, `schema_check`, and the
  `weld-orm` CLI.
- `crates/weld-orm-macros`: `#[derive(Entity)]`, `Embeddable`, `BackedEnum`, `Repository`,
  `#[lifecycle_callbacks]`.
- `crates/weld-orm-bundle`: the Weld bundle (build time).
- `examples/orm-demo`: the Symfony demo app's tables in Rust, with the interop E2E.

## Example

```rust
use weld_orm::{Collection, Entity, EntityManager, Ref, Direction};

#[derive(Entity, Debug)]
#[entity(table = "orders", repository = OrderRepository)]
#[index(name = "idx_orders_status", columns = ["status"])]
#[has_lifecycle_callbacks]
pub struct Order {
    #[id]
    #[generated_value(strategy = "identity")]
    #[column(type = "integer")]
    pub id: Option<i32>,
    #[column(length = 32)]
    pub number: String,
    #[column(type = "string", length = 16)]
    pub status: OrderStatus,                       // #[derive(BackedEnum)]
    #[column(precision = 10, scale = 2)]
    pub total: rust_decimal::Decimal,
    #[column(type = "datetimetz_immutable")]
    pub placed_at: chrono::DateTime<chrono::FixedOffset>,
    #[column(type = "json", nullable = true)]
    pub meta: Option<serde_json::Value>,
    #[many_to_one(join_column = "customer_id", nullable = false, inversed_by = "orders")]
    pub customer: Ref<Customer>,
    #[one_to_many(mapped_by = "order")]
    pub items: Collection<OrderItem>,
    #[many_to_many(join_table = "order_tag")]
    pub tags: Collection<Tag>,
}

#[weld_orm::lifecycle_callbacks]
impl Order {
    #[pre_update]
    fn touch(&mut self) { /* ... */ }
}

let em = EntityManager::new(Database::connect(&std::env::var("DATABASE_URL")?).await?);
let order = em.find::<Order>(42).await?.expect("order");
order.write().status = OrderStatus::Shipped;      // tracked by snapshot comparison
em.flush().await?;                               // one transaction

let f = Order::fields();
let paid = em.query::<Order>()
    .join(f.customer)
    .filter(f.status.eq(OrderStatus::Paid))
    .filter(Customer::fields().email.like("%@example.com"))
    .order_by(f.placed_at, Direction::Desc)
    .with("customer").with("items.product")       // explicit eager loading
    .get_result().await?;
```

## Doctrine → weld-orm

### Mapping attributes

| Doctrine (PHP) | weld-orm (Rust) |
|---|---|
| `#[ORM\Entity(repositoryClass: R::class)]`, `#[ORM\Table(name: 't')]` | `#[derive(Entity)] #[entity(table = "t", repository = R)]` (table defaults to the snake_case struct name) |
| `#[ORM\Id]` | `#[id]` (exactly one per entity) |
| `#[ORM\GeneratedValue]` (`AUTO`/`IDENTITY`), `SEQUENCE`, `CUSTOM` + `doctrine.uuid_generator` | `#[generated_value]` / `(strategy = "identity")`, `(strategy = "sequence", sequence_name = "..")`, `(strategy = "uuid")` (UUID v7) |
| `#[ORM\Column(name, type, length, nullable, unique, precision, scale)]` | `#[column(name, type, length, nullable, unique, precision, scale)]`; `type` and `nullable` default from the Rust type (`Option<T>` is nullable) |
| `enumType: Status::class` on a column | a `#[derive(BackedEnum)]` enum as the field type (`#[backed_enum(type = "int")]`, `#[value("x")]` / `#[value(1)]`) |
| `#[ORM\ManyToOne] #[ORM\JoinColumn(name, referencedColumnName, nullable, onDelete)]` | `#[many_to_one(join_column, referenced_column, nullable, on_delete, inversed_by)]` on `Ref<T>` (join column defaults to `<field>_id`, nullable `true` like Doctrine) |
| `#[ORM\OneToMany(mappedBy, orderBy)]` / `#[ORM\OrderBy]` | `#[one_to_many(mapped_by = "..", order_by = "field ASC")]` on `Collection<T>` |
| `#[ORM\ManyToMany] #[ORM\JoinTable(name, joinColumns, inverseJoinColumns)]` | `#[many_to_many(join_table, join_column, inverse_join_column, inversed_by)]` on `Collection<T>`; inverse side: `#[many_to_many(mapped_by = "..")]` |
| `#[ORM\OneToOne]` owning / `mappedBy` | `#[one_to_one(join_column, ..)]` on `Ref<T>` / `#[one_to_one(mapped_by = "..")]` on `InverseRef<T>` |
| `#[ORM\Embedded(columnPrefix)]`, `#[ORM\Embeddable]` | `#[embedded(column_prefix = "x_" \| false)]` (default `<field>_`), `#[derive(Embeddable)]` |
| `#[ORM\Index]`, `#[ORM\UniqueConstraint]` | `#[index(name, columns = [..])]`, `#[unique_constraint(name, columns = [..])]` |
| `#[ORM\HasLifecycleCallbacks]`, `#[ORM\PrePersist]`, `#[ORM\PreUpdate]`, `#[ORM\PostLoad]` | `#[has_lifecycle_callbacks]` + `#[lifecycle_callbacks] impl` with `#[pre_persist]`, `#[pre_update]`, `#[post_load]` |
| unmapped property | a field without attributes (must implement `Default`; filled with it on load) |

### Types

Doctrine's column conventions (DBAL 4 / ORM 3, underscore naming strategy) are reproduced
per platform, including DBAL's quirks, so both sides read the same values:

| Doctrine type | Rust type | PostgreSQL | SQLite (as DBAL stores it) |
|---|---|---|---|
| `string`, `ascii_string`, `text` | `String` | VARCHAR / TEXT | TEXT |
| `integer`, `smallint`, `bigint` | `i32`, `i16`, `i64` | INT / SMALLINT / BIGINT | INTEGER |
| `boolean` | `bool` | BOOLEAN | INTEGER 0/1 |
| `decimal` | `rust_decimal::Decimal` | NUMERIC(p, s) | NUMERIC affinity: INTEGER/REAL/TEXT (compared numerically) |
| `float` | `f64` | DOUBLE PRECISION | REAL |
| `datetime`, `datetime_immutable` | `chrono::NaiveDateTime` | TIMESTAMP(0) | TEXT `Y-m-d H:i:s` |
| `datetimetz`, `datetimetz_immutable` | `DateTime<FixedOffset>` (or `DateTime<Utc>`) | TIMESTAMPTZ: same instant | TEXT `Y-m-d H:i:s`: wall-clock time, offset dropped, read as UTC (DBAL's behaviour) |
| `date(_immutable)`, `time(_immutable)` | `NaiveDate`, `NaiveTime` | DATE, TIME(0) | TEXT |
| `json` | `serde_json::Value` | JSON | TEXT |
| `uuid` (symfony/uid) | `uuid::Uuid` | UUID | 16 raw bytes **as TEXT** (PDO binds the binary string as text; weld-orm writes `CAST(? AS TEXT)` so SQLite compares equal) |
| `guid` | `uuid::Uuid` | UUID | CHAR(36) |
| `simple_array` | `Vec<String>` | TEXT `a,b` (`[]` stored as NULL) | TEXT |
| `binary`, `blob` | `Vec<u8>` | BYTEA | BLOB |

Date/time values are stored with second precision, like DBAL's format strings.

### EntityManager and repositories

| Doctrine | weld-orm |
|---|---|
| `$em->persist($e)` | `em.persist(&handle)?` or `let h = em.create(value)?` |
| `$em->remove($e)` | `em.remove(&handle)?` |
| `$em->flush()` | `em.flush().await?`: inserts in foreign-key order (cycles through nullable FKs are inserted with NULL then updated), updates of changed columns only, many-to-many diffs, deletes children first; one transaction, rolled back on error (generated ids are reset) |
| `$em->find(C::class, $id)` | `em.find::<C>(id).await?` (identity map first), `em.get::<C>(id)` fails when missing |
| `$em->getReference(C::class, $id)` | `em.get_reference::<C>(id)` → `Ref<C>` holding the id (or the managed instance) |
| identity map | one `Handle<T>` per row and manager: `Handle::ptr_eq(&a, &b)` |
| `$em->detach()`, `clear()`, `contains()` | `em.detach(&h)`, `em.clear()`, `em.contains(&h)` |
| `beginTransaction/commit/rollBack`, `wrapInTransaction` | `begin_transaction().await`, `commit()`, `rollback()`, `transactional(\|em\| async { .. })` |
| `$em->getRepository(C::class)` | `em.repository::<C>()` (`EntityRepository<C>` or the custom one) |
| `find`, `findBy(criteria, orderBy, limit, offset)`, `findOneBy`, `findAll`, `count` | same names, snake_case; criteria with `criteria! { "status" => Status::Paid, "customer" => 3 }` (NULL = `IS NULL`, associations compare the foreign key) |
| custom repository class | `#[derive(Repository)] #[repository(entity = Order)] struct OrderRepository(EntityRepository<Order>);` (derefs to the generic one) |
| `QueryBuilder` with joins | `em.query::<T>()`: typed `T::fields().x.eq/ne/gt/gte/lt/lte/is_in/like/is_null`, `Condition::and/or/!`, `join`/`left_join` through associations, `order_by`, `limit`, `offset`, `get_result`, `get_one_or_null`, `get_single_result`, `count` |
| fetch join / `fetch: EAGER` | `.with("customer")`, nested `.with("items.product")`, or `em.load(&handles, "path")`: one batched `IN (..)` query per association and level |

Entities are shared as `Handle<T>` (`Arc<RwLock<T>>`): `h.read()`, `h.write()`. Guards
are synchronous; do not hold one across an `.await`.

### No implicit lazy loading (deliberate)

Doctrine proxies load associations when a getter touches them. weld-orm does not: a
hydrated `Ref<T>` holds only the foreign key, a `Collection<T>` starts unloaded, and
loading is always an explicit `.with(..)` / `em.load(..)`. In async Rust a hidden query
would need either blocking I/O inside a getter or an `.await` on every field access;
explicit loading keeps every round trip visible, makes N+1 queries impossible to write by
accident (loading is batched per level), and keeps entities plain data. Mutating an owning
many-to-many collection that was never loaded is an error at flush (it would otherwise
delete rows it never saw).

## Doctrine interop

1. `bin/console oxidize:orm:export-metadata -o metadata.json` (demo app,
   `src/Command/ExportOrmMetadataCommand.php`) dumps every `ClassMetadata`: table,
   columns, types, nullability, length/precision/scale, enum types and cases, embeddables,
   associations with join columns/tables and `orderBy`, generators and sequences,
   inheritance, indexes, lifecycle callbacks.
2. `weld-orm codegen metadata.json -o src/entity/` writes one module per entity, embeddable
   and enum, plus `mod.rs`; `--check` fails when the directory is out of date. Every column
   gets an explicit `name`, `type` and `nullable`, so nothing depends on inference.
   Unsupported entities (inheritance, composite ids, custom generators, join columns not
   referencing `id`) are skipped with a warning.
3. `schema_check`:
   `compare_with_doctrine(&registered_entities(), &metadata)` and
   `compare_with_database(&entities, &db).await` (PostgreSQL `information_schema`, SQLite
   `pragma_table_info`) report missing/extra tables and columns, type and nullability
   mismatches, join tables. CLI: `weld-orm schema-check metadata.json --database-url URL`.
4. E2E: `make weld-orm-e2e` (`examples/orm-demo/e2e.sh`), see below.

## Weld bundle

```rust
// build.rs
weld_build::ContainerBuilder::new()
    .scan("src")
    .bundle(weld_orm_bundle::OrmBundle::default())   // URL from %env(DATABASE_URL)%
    // .bundle_with(OrmBundle::default(), OrmConfig { database_url: Some("%env(APP_DB)%".into()) })
    .build();

// lib.rs
weld::include_container!();

// a repository as a service
#[service(public = true, shared = false)]
impl OrderRepository {
    pub fn new(em: Arc<EntityManager>) -> Self { Self::from_entity_manager((*em).clone()) }
}
```

`Arc<Database>` is shared (a lazy pool); `Arc<EntityManager>` is `shared = false`: every
injection gets its own unit of work (a request or job scope). Services that must share
one unit of work take one `EntityManager` and call `em.repository::<T>()`.

## Tests

```
cargo test -p weld-orm -p orm-demo       # unit, SQLite integration, property tests
make weld-orm-e2e                        # PostgreSQL + SQLite interop with Doctrine
```

- Unit tests per module (types, conversions, platform storage, SQL, commit order).
- Property tests: commit order respects every non-deferred edge and only defers nullable
  ones; change sets are exact; random rows round-trip through SQLite; any persist order of
  a random self-referencing forest flushes under enforced foreign keys, and removing it in
  any order too; random edits are all persisted and a flush without net changes writes
  nothing (no `pre_update`).
- `examples/orm-demo/tests`: codegen output equals the committed entities, Rust mappings
  equal Doctrine's metadata, `schema_check` passes on Doctrine's own SQLite DDL and reports
  drift, the Weld container wires the bundle and repositories.
- E2E: Doctrine seeds entities with every association kind; Rust and PHP dump all rows
  with associations (Rust with eager loading) to the same canonical JSON and must be equal;
  Rust persists/updates/removes (including many-to-many changes and a container service);
  Doctrine reads the result; Doctrine then updates Rust's rows and Rust reads them. Covers
  decimals, datetimes with offsets, json, string and int enums, uuid/guid, simple_array,
  embedded values and NULLs, on PostgreSQL 17 and SQLite.

## Not supported

- DQL and native-query result mapping (use `query::<T>()` or `Database::fetch_all`).
- Implicit lazy loading and proxies (see above); `fetch: EXTRA_LAZY` collection methods.
- Inheritance mapping (single table, joined), mapped superclasses (export them flattened
  or keep those entities in PHP).
- Composite and association identifiers; join columns referencing non-identifier columns.
- Cascade operations (`cascade: ['persist', 'remove']`) and `orphanRemoval`: persist and
  remove each entity explicitly (an unpersisted entity in a relation is an error, like
  Doctrine without cascade).
- Inverse-side changes are not written (as in Doctrine): only owning sides are persisted.
- Optimistic locking (`#[Version]`), second-level cache, events/listeners other than the
  three lifecycle callbacks, filters, custom DBAL types, `array`/`object` types.
- MySQL/MariaDB (the platform layer is per backend; not implemented yet).
- Schema management/migrations: Doctrine Migrations stays the owner of the schema.
- Identifiers are quoted as written; Doctrine names created unquoted must be lowercase
  (the underscore naming strategy produces lowercase names).
- On SQLite, `datetimetz` values lose their offset (DBAL's own behaviour); decimals beyond
  15 significant digits lose precision in SQLite's REAL storage (as in Doctrine).
- Join on the same table twice in one query (aliases are table names).
