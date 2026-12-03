//! Weld's container compiler, run from a build script.
//!
//! ```text
//! // build.rs
//! fn main() {
//!     weld_build::ContainerBuilder::new()
//!         .parameter("app.name", "Blog")
//!         .scan("src")
//!         .build(); // writes $OUT_DIR/container.rs, panics with Symfony-like errors
//! }
//! ```
//!
//! Bundles ([`Bundle`], `.bundle(..)`) add services, parameters and passes the way
//! Symfony bundles do.
//!
//! Pipeline: scan sources (`syn`) → definitions + default aliases → user compiler passes →
//! autowiring → parameter/env resolution → circular reference check → [`RustDumper`].

mod bundle;
pub mod definition;
pub mod dumper;
pub mod error;
pub mod expression;
pub mod metadata;
pub mod passes;
pub mod scanner;

pub use bundle::{Bundle, ServiceBuilder};
pub use definition::{BindValue, ContainerDefinition, Defaults, Definition, ParamValue};
pub use dumper::RustDumper;
pub use error::{BuildError, BuildErrors};
pub use passes::CompilerPass;
pub use scanner::{FsTree, MemTree, SourceTree};

use std::path::{Path, PathBuf};

/// Configures and compiles a container (Symfony's `ContainerBuilder`).
pub struct ContainerBuilder {
    container: ContainerDefinition,
    sources: Vec<(String, Box<dyn SourceTree>)>,
    watch: Vec<PathBuf>,
    passes: Vec<(i32, Box<dyn CompilerPass>)>,
    /// Errors reported by bundles while registering.
    errors: Vec<BuildError>,
}

/// A successfully compiled container.
#[derive(Debug)]
pub struct Compiled {
    /// The final model, after all passes.
    pub container: ContainerDefinition,
    /// The generated Rust source.
    pub code: String,
}

impl Default for ContainerBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ContainerBuilder {
    /// A builder for the crate being built (`CARGO_PKG_NAME`, `app` outside Cargo).
    pub fn new() -> Self {
        let name = std::env::var("CARGO_PKG_NAME").unwrap_or_else(|_| "app".into());
        let mut container = ContainerDefinition::new(name.replace('-', "_"));
        container.environment = default_environment();
        ContainerBuilder {
            container,
            sources: Vec::new(),
            watch: Vec::new(),
            passes: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// Sets the environment used by `#[when(env = ..)]` (Symfony's `kernel.environment`).
    /// Default: `$WELD_ENV`, else `prod` for release builds and `dev` otherwise.
    pub fn environment(mut self, env: &str) -> Self {
        self.container.environment = env.to_owned();
        self
    }

    /// Container-wide defaults (Symfony's `_defaults`): `public`, `autoconfigure`, `bind`.
    pub fn defaults(mut self, defaults: Defaults) -> Self {
        self.container.defaults = defaults;
        self
    }

    /// Adds one binding (`"$name"`, `"Type $name"` or `"Type"`) to the defaults.
    pub fn bind(mut self, key: &str, value: BindValue) -> Self {
        self.container.defaults.bind.insert(key.to_owned(), value);
        self
    }

    /// Overrides the crate name used for public service ids.
    pub fn crate_name(mut self, name: &str) -> Self {
        self.container.crate_name = name.replace('-', "_");
        self
    }

    /// Sets a parameter. A string of the form `"%env(int:PORT)%"` is an env parameter.
    pub fn parameter(mut self, name: &str, value: impl Into<ParamValue>) -> Self {
        self.container
            .parameters
            .insert(name.to_owned(), value.into());
        self
    }

    /// Scans the crate whose root module (`lib.rs` or `main.rs`) is in `dir`.
    /// Relative paths are taken from `CARGO_MANIFEST_DIR`.
    pub fn scan(mut self, dir: impl AsRef<Path>) -> Self {
        let dir = match std::env::var_os("CARGO_MANIFEST_DIR") {
            Some(root) if dir.as_ref().is_relative() => PathBuf::from(root).join(dir),
            _ => dir.as_ref().to_path_buf(),
        };
        self.watch.push(dir.clone());
        self.sources
            .push((dir.display().to_string(), Box::new(FsTree(dir))));
        self
    }

    /// Scans an arbitrary source tree (in-memory trees are handy in tests).
    pub fn scan_tree(mut self, tree: impl SourceTree + 'static) -> Self {
        self.sources.push(("<memory>".into(), Box::new(tree)));
        self
    }

    /// Adds a compiler pass that runs after loading and before autowiring.
    pub fn add_compiler_pass(self, pass: impl CompilerPass + 'static) -> Self {
        self.add_compiler_pass_with_priority(pass, 0)
    }

    /// Like [`add_compiler_pass`](Self::add_compiler_pass); higher priority runs first.
    pub fn add_compiler_pass_with_priority(
        mut self,
        pass: impl CompilerPass + 'static,
        priority: i32,
    ) -> Self {
        self.passes.push((priority, Box::new(pass)));
        self
    }

    /// Runs the whole pipeline without touching the filesystem output.
    pub fn compile(self) -> Result<Compiled, BuildErrors> {
        let ContainerBuilder {
            mut container,
            sources,
            mut passes,
            errors: reported,
            ..
        } = self;
        let env = container.environment.clone();
        container
            .parameters
            .entry("kernel.environment".into())
            .or_insert(ParamValue::String(env));
        let mut errors = reported;
        for (_, tree) in &sources {
            match scanner::scan_tree(tree.as_ref()) {
                Ok(found) => {
                    if let Err(e) = scanner::register(found, &mut container) {
                        errors.extend(e);
                    }
                }
                Err(e) => errors.extend(e),
            }
        }
        if errors.is_empty() {
            if let Err(e) = passes::aliases::register_aliases(&mut container) {
                errors.extend(e);
            }
        }
        if !errors.is_empty() {
            return Err(BuildErrors(errors));
        }
        passes.sort_by_key(|(priority, _)| std::cmp::Reverse(*priority));
        let mut ordered: Vec<Box<dyn CompilerPass>> = passes.into_iter().map(|(_, p)| p).collect();
        ordered.extend(passes::builtin());
        passes::run(&mut container, &mut ordered).map_err(BuildErrors)?;
        let code = RustDumper::new(&container).dump();
        Ok(Compiled { container, code })
    }

    /// Compiles and writes `$OUT_DIR/container.rs`. On failure, prints every error
    /// to stderr and exits with status 1, so that `cargo build` stops with a readable
    /// message (no panic location or backtrace hint in the way).
    pub fn build(self) {
        for dir in &self.watch {
            println!("cargo:rerun-if-changed={}", dir.display());
        }
        println!("cargo:rerun-if-env-changed=WELD_ENV");
        let out_dir = std::env::var_os("OUT_DIR")
            .expect("weld_build::build() must run from a build script (OUT_DIR is unset)");
        match self.compile() {
            Ok(compiled) => {
                let out_dir = PathBuf::from(out_dir);
                let path = out_dir.join("container.rs");
                std::fs::write(&path, &compiled.code)
                    .unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
                let meta = out_dir.join(metadata::FILE_NAME);
                let json = serde_json::to_string_pretty(&metadata::to_json(&compiled.container))
                    .expect("metadata serializes");
                std::fs::write(&meta, json)
                    .unwrap_or_else(|e| panic!("cannot write {}: {e}", meta.display()));
            }
            Err(errors) => {
                eprintln!("\n{errors}");
                std::process::exit(1);
            }
        }
    }
}

/// `$WELD_ENV`, else `prod` when Cargo builds with the release profile, else `dev`.
fn default_environment() -> String {
    if let Ok(env) = std::env::var("WELD_ENV") {
        return env;
    }
    match std::env::var("PROFILE").as_deref() {
        Ok("release") => "prod".into(),
        _ => "dev".into(),
    }
}
