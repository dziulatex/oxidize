//! Compiler passes (Symfony's `CompilerPassInterface`).
//!
//! Order, mirroring Symfony's `PassConfig`:
//! 1. loading: scanned definitions + default aliases ([`aliases::register_aliases`]);
//! 2. user passes added with `ContainerBuilder::add_compiler_pass`, by descending priority;
//! 3. [`children::ResolveChildDefinitionsPass`]: parents, abstract templates, `_defaults.public`;
//! 4. [`tags::AutoconfigurePass`]: `#[autoconfigure_tag]` trait tags → implementing services;
//! 5. [`decorators::DecoratorPass`]: `#[as_decorator]` chains, `#[inner]` arguments;
//! 6. [`bind::BindPass`]: `_defaults.bind` by argument name and/or type;
//! 7. [`autowire::AutowirePass`]: `Arc<T>`, `Option<Arc<T>>`, `Lazy<T>`, closures, callables;
//! 8. [`tags::ResolveTaggedArgumentsPass`]: iterators / locators → service lists / maps;
//! 9. [`parameters::ResolveParametersPass`]: `#[param]` / `#[env]` → literal values or env lookups;
//! 10. [`expressions::ExpressionPass`]: `#[autowire(expression = ..)]`, expression params/binds;
//! 11. [`circular::CheckCircularReferencesPass`];
//! 12. [`remove::RemoveUnusedDefinitionsPass`]: private services nobody uses.

pub mod aliases;
pub mod autowire;
pub mod bind;
pub mod children;
pub mod circular;
pub mod decorators;
pub mod env;
pub mod expressions;
pub mod parameters;
pub mod remove;
pub mod tags;

use crate::definition::ContainerDefinition;
use crate::error::BuildError;

/// A transformation or check on the container before it is dumped.
///
/// A pass reports every problem it finds; the build fails if any pass returns errors.
pub trait CompilerPass {
    /// Short name used in messages.
    fn name(&self) -> &str {
        std::any::type_name::<Self>()
    }

    fn process(&mut self, container: &mut ContainerDefinition) -> Result<(), Vec<BuildError>>;
}

/// The built-in passes, in order.
pub fn builtin() -> Vec<Box<dyn CompilerPass>> {
    vec![
        Box::new(children::ResolveChildDefinitionsPass),
        Box::new(tags::AutoconfigurePass),
        Box::new(decorators::DecoratorPass),
        Box::new(bind::BindPass),
        Box::new(autowire::AutowirePass),
        Box::new(tags::ResolveTaggedArgumentsPass),
        Box::new(parameters::ResolveParametersPass),
        Box::new(expressions::ExpressionPass),
        Box::new(circular::CheckCircularReferencesPass),
        Box::new(remove::RemoveUnusedDefinitionsPass),
    ]
}

/// Runs `passes` in order. A pass that fails stops the pipeline, because later passes
/// assume earlier ones succeeded (e.g. the cycle check needs resolved references).
pub fn run(
    container: &mut ContainerDefinition,
    passes: &mut [Box<dyn CompilerPass>],
) -> Result<(), Vec<BuildError>> {
    for pass in passes {
        pass.process(container)?;
    }
    Ok(())
}
