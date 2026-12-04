//! Macros for weld-orm. The mapping attributes mirror Doctrine's, in snake_case:
//! `#[entity(table, repository)]`, `#[id]`, `#[generated_value(strategy)]`, `#[column(..)]`,
//! `#[many_to_one]`, `#[one_to_many]`, `#[many_to_many]`, `#[one_to_one]`, `#[embedded]`,
//! `#[index]`, `#[unique_constraint]`, `#[has_lifecycle_callbacks]`.

use proc_macro::TokenStream;
use syn::{parse_macro_input, DeriveInput, ItemImpl};

mod attrs;
mod entity;
mod others;

fn emit(r: syn::Result<proc_macro2::TokenStream>) -> TokenStream {
    r.unwrap_or_else(|e| e.to_compile_error()).into()
}

#[proc_macro_derive(
    Entity,
    attributes(
        entity,
        id,
        generated_value,
        column,
        many_to_one,
        one_to_many,
        many_to_many,
        one_to_one,
        embedded,
        index,
        unique_constraint,
        has_lifecycle_callbacks
    )
)]
pub fn derive_entity(input: TokenStream) -> TokenStream {
    emit(entity::derive(parse_macro_input!(input as DeriveInput)))
}

#[proc_macro_derive(Embeddable, attributes(column, embeddable))]
pub fn derive_embeddable(input: TokenStream) -> TokenStream {
    emit(others::embeddable(parse_macro_input!(input as DeriveInput)))
}

#[proc_macro_derive(BackedEnum, attributes(backed_enum, value))]
pub fn derive_backed_enum(input: TokenStream) -> TokenStream {
    emit(others::backed_enum(parse_macro_input!(
        input as DeriveInput
    )))
}

#[proc_macro_derive(Repository, attributes(repository))]
pub fn derive_repository(input: TokenStream) -> TokenStream {
    emit(others::repository(parse_macro_input!(input as DeriveInput)))
}

/// On an `impl` block: methods marked `#[pre_persist]`, `#[pre_update]`, `#[post_load]`
/// become the entity's lifecycle callbacks (pair with `#[has_lifecycle_callbacks]`).
#[proc_macro_attribute]
pub fn lifecycle_callbacks(_args: TokenStream, input: TokenStream) -> TokenStream {
    emit(others::lifecycle_callbacks(parse_macro_input!(
        input as ItemImpl
    )))
}
