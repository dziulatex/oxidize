//! Property tests over the whole build pipeline on generated crates.
//!
//! A generated crate has N services spread over a few modules; service `i` may depend
//! on services `j < i` (so the graph is acyclic), written either through a `use`
//! import or a full `crate::` path.

use proptest::prelude::*;
use std::collections::BTreeMap;
use weld_build::definition::ArgKind;
use weld_build::{ContainerBuilder, Defaults, MemTree};

#[derive(Debug, Clone)]
struct Svc {
    module: usize,
    shared: bool,
    /// Indexes of dependencies (all smaller than this service's index).
    deps: Vec<usize>,
    /// Import dependencies with `use` (true) or write full paths (false).
    via_use: bool,
}

const MODULES: usize = 3;

fn crate_strategy() -> impl Strategy<Value = Vec<Svc>> {
    prop::collection::vec(
        (
            0..MODULES,
            any::<bool>(),
            prop::collection::vec(any::<prop::sample::Index>(), 0..4),
            any::<bool>(),
        ),
        1..10,
    )
    .prop_map(|raw| {
        raw.into_iter()
            .enumerate()
            .map(|(i, (module, shared, deps, via_use))| {
                let mut deps: Vec<usize> = if i == 0 {
                    vec![]
                } else {
                    deps.iter().map(|d| d.index(i)).collect()
                };
                deps.sort();
                deps.dedup();
                Svc {
                    module,
                    shared,
                    deps,
                    via_use,
                }
            })
            .collect()
    })
}

fn path_of(svcs: &[Svc], i: usize) -> String {
    format!("crate::m{}::S{i}", svcs[i].module)
}

/// Renders the crate; `reverse` writes each module's items in reverse order.
fn render(svcs: &[Svc], reverse: bool) -> MemTree {
    let mut modules: BTreeMap<usize, Vec<String>> = (0..MODULES).map(|m| (m, vec![])).collect();
    for (i, s) in svcs.iter().enumerate() {
        let attr = if s.shared {
            "#[service]"
        } else {
            "#[service(shared = false)]"
        };
        let item = if s.deps.is_empty() {
            format!("{attr} pub struct S{i};")
        } else {
            let mut uses = String::new();
            let params: Vec<String> = s
                .deps
                .iter()
                .map(|&d| {
                    let ty = if s.via_use {
                        uses.push_str(&format!("use {} as D{d}; ", path_of(svcs, d)));
                        format!("D{d}")
                    } else {
                        path_of(svcs, d)
                    };
                    format!("d{d}: std::sync::Arc<{ty}>")
                })
                .collect();
            format!(
                "{uses}pub struct S{i}; {attr} impl S{i} {{ pub fn new({}) -> Self {{ S{i} }} }}",
                params.join(", ")
            )
        };
        modules.get_mut(&s.module).unwrap().push(item);
    }
    let mut tree = MemTree::default().with("lib.rs", "pub mod m0; pub mod m1; pub mod m2;");
    for (m, mut items) in modules {
        if reverse {
            items.reverse();
        }
        tree = tree.with(&format!("m{m}.rs"), &items.join("\n"));
    }
    tree
}

fn compile(tree: MemTree) -> weld_build::Compiled {
    // Public by default: unused private services would be removed.
    ContainerBuilder::new()
        .crate_name("app")
        .defaults(Defaults {
            public: true,
            ..Defaults::default()
        })
        .scan_tree(tree)
        .compile()
        .expect("compiles")
}

proptest! {
    /// Scanning recovers exactly the generated services, flags and dependency edges.
    #[test]
    fn scan_roundtrip(svcs in crate_strategy()) {
        let compiled = compile(render(&svcs, false));
        let defs = &compiled.container.definitions;
        prop_assert_eq!(defs.len(), svcs.len());
        for (i, s) in svcs.iter().enumerate() {
            let def = &defs[&format!("app::m{}::S{i}", s.module)];
            prop_assert_eq!(def.shared, s.shared);
            let refs: Vec<String> = def.args().iter().map(|a| match &a.kind {
                ArgKind::Service(id) => id.clone(),
                other => panic!("unexpected {other:?}"),
            }).collect();
            let expected: Vec<String> = s.deps.iter().map(|&d| format!("app::m{}::S{d}", svcs[d].module)).collect();
            prop_assert_eq!(refs, expected);
        }
    }

    /// Same input → byte-identical output; item order within files does not matter.
    #[test]
    fn dump_is_deterministic_and_order_independent(svcs in crate_strategy()) {
        let a = compile(render(&svcs, false)).code;
        let b = compile(render(&svcs, false)).code;
        let c = compile(render(&svcs, true)).code;
        prop_assert_eq!(&a, &b);
        prop_assert_eq!(&a, &c);
        prop_assert!(syn::parse_file(&a).is_ok());
    }

    /// Scanning is idempotent: rescanning the rendered crate gives the same model.
    #[test]
    fn scan_is_idempotent(svcs in crate_strategy()) {
        let tree = render(&svcs, false);
        let first = compile(tree.clone()).container;
        let second = compile(tree).container;
        prop_assert_eq!(first, second);
    }

    /// Making any service depend on the last one closes a cycle that is reported.
    #[test]
    fn back_edge_is_reported_as_cycle(mut svcs in crate_strategy(), pick in any::<prop::sample::Index>()) {
        let last = svcs.len() - 1;
        let victim = pick.index(svcs.len());
        // Ensure a path victim -> ... -> last exists, then add last -> victim.
        if victim != last {
            svcs[last].deps.push(victim);
        }
        svcs[victim].deps.push(last);
        svcs[last].deps.dedup();
        let err = ContainerBuilder::new().crate_name("app").scan_tree(render(&svcs, false)).compile().expect_err("cycle");
        prop_assert!(err.to_string().contains("Circular reference detected for service"), "{}", err);
    }
}
