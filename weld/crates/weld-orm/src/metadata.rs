//! Mapping metadata (Doctrine's `ClassMetadata`), shared by the runtime, `codegen` and
//! `schema_check`. The JSON written by the PHP command `oxidize:orm:export-metadata`
//! deserializes into [`MetadataDocument`].

use crate::types::DoctrineType;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The whole export: entities, embeddables and backed enums.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MetadataDocument {
    #[serde(default = "one")]
    pub version: u32,
    /// `postgresql`, `sqlite`, `mysql` (informational).
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub entities: Vec<EntityMetadata>,
    #[serde(default)]
    pub embeddables: Vec<EmbeddableMetadata>,
    #[serde(default)]
    pub enums: Vec<EnumMetadata>,
}

fn one() -> u32 {
    1
}

/// One entity class.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EntityMetadata {
    /// Fully qualified class (`App\Entity\Order`) or Rust path (`app::entity::Order`).
    pub class: String,
    /// Short class name (`Order`).
    pub name: String,
    pub table: String,
    #[serde(default)]
    pub repository_class: Option<String>,
    /// Identifier field names (weld-orm supports exactly one).
    #[serde(default)]
    pub identifier: Vec<String>,
    #[serde(default)]
    pub id_generator: IdGenerator,
    #[serde(default)]
    pub sequence: Option<SequenceDefinition>,
    #[serde(default)]
    pub inheritance: Inheritance,
    /// Fields, with embedded fields flattened (`address.street` → `address_street`).
    #[serde(default)]
    pub fields: Vec<FieldMapping>,
    #[serde(default)]
    pub embedded: Vec<EmbeddedMapping>,
    #[serde(default)]
    pub associations: Vec<AssociationMapping>,
    #[serde(default)]
    pub indexes: Vec<IndexDefinition>,
    #[serde(default)]
    pub unique_constraints: Vec<IndexDefinition>,
    /// Event name (`prePersist`, `preUpdate`, `postLoad`, ...) → method names.
    #[serde(default)]
    pub lifecycle_callbacks: BTreeMap<String, Vec<String>>,
}

/// How identifiers are generated (Doctrine's `GeneratedValue` strategy).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdGenerator {
    /// Assigned by the application (`NONE`).
    #[default]
    None,
    /// Database identity / autoincrement (`IDENTITY`, `AUTO` on PostgreSQL and SQLite).
    Identity,
    /// `nextval()` on a sequence (`SEQUENCE`).
    Sequence,
    /// A UUID generated before the INSERT (Symfony's `doctrine.uuid_generator`).
    Uuid,
    /// Any other custom generator (not supported by weld-orm).
    Custom,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SequenceDefinition {
    pub name: String,
    #[serde(default = "one")]
    pub allocation_size: u32,
    #[serde(default = "one")]
    pub initial_value: u32,
}

/// Inheritance mapping. weld-orm maps only `none`; the others are exported so that
/// `codegen` and `schema_check` can report them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Inheritance {
    #[serde(rename = "type", default)]
    pub kind: InheritanceKind,
    #[serde(default)]
    pub discriminator_column: Option<String>,
    #[serde(default)]
    pub discriminator_map: BTreeMap<String, String>,
    #[serde(default)]
    pub parent_classes: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InheritanceKind {
    #[default]
    None,
    SingleTable,
    Joined,
}

/// A mapped column.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FieldMapping {
    /// Property name; `embedded.inner` for embedded fields.
    pub field: String,
    pub column: String,
    #[serde(rename = "type")]
    pub ty: DoctrineType,
    #[serde(default)]
    pub nullable: bool,
    #[serde(default)]
    pub unique: bool,
    #[serde(default)]
    pub length: Option<u32>,
    #[serde(default)]
    pub precision: Option<u32>,
    #[serde(default)]
    pub scale: Option<u32>,
    #[serde(default)]
    pub id: bool,
    /// Backed enum class (`enumType`).
    #[serde(default)]
    pub enum_type: Option<String>,
    /// For flattened embedded fields: the embedded property (`address`).
    #[serde(default)]
    pub declared_field: Option<String>,
}

impl FieldMapping {
    pub fn new(field: &str, column: &str, ty: DoctrineType) -> Self {
        FieldMapping {
            field: field.into(),
            column: column.into(),
            ty,
            nullable: false,
            unique: false,
            length: None,
            precision: None,
            scale: None,
            id: false,
            enum_type: None,
            declared_field: None,
        }
    }
}

/// An `#[embedded]` property.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbeddedMapping {
    pub field: String,
    pub class: String,
    /// The prefix put in front of the embeddable's columns (`address_`), `None` for none.
    #[serde(default)]
    pub column_prefix: Option<String>,
}

/// An `#[embeddable]` class: its columns before prefixing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbeddableMetadata {
    pub class: String,
    pub name: String,
    pub fields: Vec<FieldMapping>,
}

/// A backed enum used by a field.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnumMetadata {
    pub class: String,
    pub name: String,
    /// `string` or `int`.
    pub backing: String,
    pub cases: Vec<EnumCase>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnumCase {
    pub name: String,
    pub value: serde_json::Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssociationKind {
    ManyToOne,
    OneToMany,
    ManyToMany,
    OneToOne,
}

impl AssociationKind {
    pub fn is_to_one(self) -> bool {
        matches!(self, Self::ManyToOne | Self::OneToOne)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::ManyToOne => "many_to_one",
            Self::OneToMany => "one_to_many",
            Self::ManyToMany => "many_to_many",
            Self::OneToOne => "one_to_one",
        }
    }
}

/// A relation between two entities.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssociationMapping {
    pub field: String,
    pub kind: AssociationKind,
    /// Target class (FQCN or Rust path).
    pub target: String,
    /// Short name of the target (`Customer`).
    #[serde(default)]
    pub target_name: String,
    /// True on the side that holds the foreign key / join table.
    pub owning: bool,
    #[serde(default)]
    pub mapped_by: Option<String>,
    #[serde(default)]
    pub inversed_by: Option<String>,
    #[serde(default)]
    pub join_columns: Vec<JoinColumn>,
    #[serde(default)]
    pub join_table: Option<JoinTable>,
    /// `#[OrderBy]` on collections: field → `ASC`/`DESC`.
    #[serde(default)]
    pub order_by: BTreeMap<String, String>,
    #[serde(default)]
    pub cascade: Vec<String>,
    #[serde(default)]
    pub orphan_removal: bool,
}

impl AssociationMapping {
    /// The single join column of an owning to-one association.
    pub fn join_column(&self) -> Option<&JoinColumn> {
        if self.kind.is_to_one() && self.owning {
            self.join_columns.first()
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JoinColumn {
    pub name: String,
    #[serde(default = "id_column")]
    pub referenced_column: String,
    #[serde(default = "yes")]
    pub nullable: bool,
    #[serde(default)]
    pub unique: bool,
    #[serde(default)]
    pub on_delete: Option<String>,
}

fn id_column() -> String {
    "id".into()
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JoinTable {
    pub name: String,
    pub join_columns: Vec<JoinColumn>,
    pub inverse_join_columns: Vec<JoinColumn>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexDefinition {
    #[serde(default)]
    pub name: Option<String>,
    pub columns: Vec<String>,
}

/// A column of an entity's row, in the order entities serialize to (`to_columns`):
/// fields first, then the join columns of owning to-one associations.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub name: String,
    pub ty: DoctrineType,
    pub nullable: bool,
    /// Index in `fields`, or `None` for a join column.
    pub field: Option<usize>,
    /// Index in `associations` for a join column.
    pub association: Option<usize>,
}

impl EntityMetadata {
    pub fn field(&self, name: &str) -> Option<&FieldMapping> {
        self.fields.iter().find(|f| f.field == name)
    }

    pub fn association(&self, name: &str) -> Option<&AssociationMapping> {
        self.associations.iter().find(|a| a.field == name)
    }

    /// The identifier field (weld-orm maps single-column identifiers only).
    pub fn id_field(&self) -> Option<&FieldMapping> {
        self.fields.iter().find(|f| f.id)
    }

    /// The row layout; join column types are those of the target's identifier and are
    /// filled in by [`EntityMetadata::row_columns`] callers via `target_id_type`.
    pub fn row_columns(&self, target_id_type: impl Fn(&str) -> DoctrineType) -> Vec<Column> {
        let mut out: Vec<Column> = self
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| Column {
                name: f.column.clone(),
                ty: f.ty,
                nullable: f.nullable,
                field: Some(i),
                association: None,
            })
            .collect();
        for (i, a) in self.associations.iter().enumerate() {
            if let Some(jc) = a.join_column() {
                out.push(Column {
                    name: jc.name.clone(),
                    ty: target_id_type(&a.target_name),
                    nullable: jc.nullable,
                    field: None,
                    association: Some(i),
                });
            }
        }
        out
    }

    /// Index of the identifier among the row columns.
    pub fn id_column_index(&self) -> Option<usize> {
        self.fields.iter().position(|f| f.id)
    }
}
