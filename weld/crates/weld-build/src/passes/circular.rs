//! Circular reference detection (Symfony's `CheckCircularReferencesPass`).

use super::CompilerPass;
use crate::definition::ContainerDefinition;
use crate::error::BuildError;
use std::collections::{BTreeMap, BTreeSet};

pub struct CheckCircularReferencesPass;

impl CompilerPass for CheckCircularReferencesPass {
    fn name(&self) -> &str {
        "check_circular_references"
    }

    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        let graph: BTreeMap<&str, Vec<&str>> = c
            .definitions
            .values()
            .map(|d| (d.id.as_str(), d.service_refs()))
            .collect();
        match find_cycle(&graph) {
            Some(path) => Err(vec![BuildError::CircularReference {
                id: path[0].to_owned(),
                path,
            }]),
            None => Ok(()),
        }
    }
}

/// Returns the first cycle (in id order) as `a -> b -> ... -> a`, or `None`.
pub fn find_cycle<'a>(graph: &BTreeMap<&'a str, Vec<&'a str>>) -> Option<Vec<String>> {
    let mut done = BTreeSet::new();
    for &start in graph.keys() {
        let mut stack: Vec<&str> = Vec::new();
        if let Some(cycle) = visit(start, graph, &mut stack, &mut done) {
            return Some(cycle);
        }
    }
    None
}

fn visit<'a>(
    node: &'a str,
    graph: &BTreeMap<&'a str, Vec<&'a str>>,
    stack: &mut Vec<&'a str>,
    done: &mut BTreeSet<&'a str>,
) -> Option<Vec<String>> {
    if let Some(pos) = stack.iter().position(|&n| n == node) {
        let mut path: Vec<String> = stack[pos..].iter().map(|s| s.to_string()).collect();
        path.push(node.to_owned());
        return Some(path);
    }
    if done.contains(node) {
        return None;
    }
    stack.push(node);
    for &next in graph.get(node).map(Vec::as_slice).unwrap_or_default() {
        if let Some(cycle) = visit(next, graph, stack, done) {
            return Some(cycle);
        }
    }
    stack.pop();
    done.insert(node);
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn graph<'a>(
        edges: &[(&'a str, &'a str)],
        nodes: &[&'a str],
    ) -> BTreeMap<&'a str, Vec<&'a str>> {
        let mut g: BTreeMap<&str, Vec<&str>> = nodes.iter().map(|n| (*n, vec![])).collect();
        for (a, b) in edges {
            g.entry(a).or_default().push(b);
        }
        g
    }

    #[test]
    fn reports_symfony_message() {
        let g = graph(&[("a", "b"), ("b", "c"), ("c", "a")], &["a", "b", "c"]);
        let path = find_cycle(&g).unwrap();
        let e = BuildError::CircularReference {
            id: path[0].clone(),
            path,
        };
        assert_eq!(
            e.to_string(),
            "Circular reference detected for service \"a\", path: \"a -> b -> c -> a\"."
        );
    }

    #[test]
    fn self_reference_and_diamond() {
        assert_eq!(
            find_cycle(&graph(&[("a", "a")], &["a"])).unwrap(),
            ["a", "a"]
        );
        let diamond = graph(
            &[("a", "b"), ("a", "c"), ("b", "d"), ("c", "d")],
            &["a", "b", "c", "d"],
        );
        assert!(find_cycle(&diamond).is_none());
    }

    const NAMES: [&str; 8] = ["s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7"];

    proptest! {
        /// Edges only from lower to higher index form a DAG: never a cycle.
        #[test]
        fn dag_has_no_cycle(edges in prop::collection::vec((0usize..8, 0usize..8), 0..30)) {
            let edges: Vec<_> = edges.into_iter().filter(|(a, b)| a < b).map(|(a, b)| (NAMES[a], NAMES[b])).collect();
            prop_assert!(find_cycle(&graph(&edges, &NAMES)).is_none());
        }

        /// Adding a back edge on a forward chain always yields a valid cycle path.
        #[test]
        fn back_edge_creates_reported_cycle(
            edges in prop::collection::vec((0usize..8, 0usize..8), 0..30),
            lo in 0usize..7, len in 1usize..8,
        ) {
            let hi = (lo + len).min(7);
            let mut e: Vec<_> = edges.into_iter().filter(|(a, b)| a < b).map(|(a, b)| (NAMES[a], NAMES[b])).collect();
            for i in lo..hi { e.push((NAMES[i], NAMES[i + 1])); }
            e.push((NAMES[hi], NAMES[lo]));
            let g = graph(&e, &NAMES);
            let path = find_cycle(&g).expect("cycle");
            prop_assert_eq!(path.first(), path.last());
            for w in path.windows(2) {
                prop_assert!(g[w[0].as_str()].contains(&w[1].as_str()), "{} -> {} is not an edge", w[0], w[1]);
            }
        }
    }
}
