//! Commit order (Doctrine's `CommitOrderCalculator`): a topological sort of entities by
//! foreign-key dependencies, breaking cycles through nullable foreign keys.

/// `before` must be written before `after` (for inserts: `after` holds a foreign key to
/// `before`). A nullable edge can be deferred: the row is inserted with NULL and updated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub before: usize,
    pub after: usize,
    pub nullable: bool,
}

/// The result: node order, and the indices (into the edge slice) of deferred edges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitOrder {
    pub order: Vec<usize>,
    pub deferred: Vec<usize>,
}

/// Sorts nodes `0..n`. Ties keep index order, so independent entities are written in the
/// order they were persisted. Fails with the nodes of a cycle that has no nullable edge.
pub fn sort(n: usize, edges: &[Edge]) -> Result<CommitOrder, Vec<usize>> {
    let mut active: Vec<bool> = edges.iter().map(|e| e.before != e.after).collect();
    let mut deferred: Vec<usize> = edges
        .iter()
        .enumerate()
        .filter(|(_, e)| e.before == e.after)
        .map(|(i, _)| i)
        .collect();
    let mut done = vec![false; n];
    let mut order = Vec::with_capacity(n);
    while order.len() < n {
        let ready = (0..n).find(|&v| {
            !done[v]
                && !edges
                    .iter()
                    .enumerate()
                    .any(|(i, e)| active[i] && e.after == v && !done[e.before])
        });
        match ready {
            Some(v) => {
                done[v] = true;
                order.push(v);
            }
            None => {
                // Stuck: every remaining node waits on another one. Defer one nullable edge
                // between remaining nodes (the first, for determinism), or report the cycle.
                let breakable = edges.iter().enumerate().position(|(i, e)| {
                    active[i] && e.nullable && !done[e.before] && !done[e.after]
                });
                match breakable {
                    Some(i) => {
                        active[i] = false;
                        deferred.push(i);
                    }
                    None => return Err((0..n).filter(|&v| !done[v]).collect()),
                }
            }
        }
    }
    deferred.sort_unstable();
    Ok(CommitOrder { order, deferred })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn e(before: usize, after: usize, nullable: bool) -> Edge {
        Edge {
            before,
            after,
            nullable,
        }
    }

    #[test]
    fn parents_come_first() {
        let r = sort(3, &[e(2, 0, false), e(1, 2, false)]).unwrap();
        assert_eq!(r.order, vec![1, 2, 0]);
        assert!(r.deferred.is_empty());
    }

    #[test]
    fn self_references_are_deferred() {
        let r = sort(1, &[e(0, 0, true)]).unwrap();
        assert_eq!(
            r,
            CommitOrder {
                order: vec![0],
                deferred: vec![0]
            }
        );
    }

    #[test]
    fn nullable_cycles_are_broken() {
        let r = sort(2, &[e(0, 1, false), e(1, 0, true)]).unwrap();
        assert_eq!(r.order, vec![0, 1]);
        assert_eq!(r.deferred, vec![1]);
    }

    #[test]
    fn non_nullable_cycles_fail() {
        // Node 2 is independent and gets sorted; 0 and 1 form the reported cycle.
        assert_eq!(sort(3, &[e(0, 1, false), e(1, 0, false)]), Err(vec![0, 1]));
    }

    fn graph() -> impl Strategy<Value = (usize, Vec<Edge>)> {
        (1usize..8).prop_flat_map(|n| {
            let edge = (0..n, 0..n, any::<bool>()).prop_map(|(a, b, nl)| e(a, b, nl));
            (Just(n), prop::collection::vec(edge, 0..14))
        })
    }

    proptest! {
        /// Every node appears once, and every edge that was not deferred is respected.
        #[test]
        fn order_respects_non_deferred_edges((n, edges) in graph()) {
            if let Ok(r) = sort(n, &edges) {
                let mut seen = r.order.clone();
                seen.sort_unstable();
                prop_assert_eq!(seen, (0..n).collect::<Vec<_>>());
                let pos = |v: usize| r.order.iter().position(|&x| x == v).unwrap();
                for (i, edge) in edges.iter().enumerate() {
                    if !r.deferred.contains(&i) {
                        prop_assert!(pos(edge.before) < pos(edge.after), "edge {:?} violated", edge);
                    } else {
                        prop_assert!(edge.nullable || edge.before == edge.after);
                    }
                }
            }
        }

        /// Without cycles nothing is deferred; with only nullable edges sorting never fails.
        #[test]
        fn acyclic_graphs_defer_nothing((n, edges) in graph()) {
            let forward: Vec<Edge> = edges.iter().filter(|x| x.before < x.after).copied().collect();
            let r = sort(n, &forward).unwrap();
            prop_assert!(r.deferred.is_empty());
            let nullable: Vec<Edge> = edges.iter().map(|x| e(x.before, x.after, true)).collect();
            prop_assert!(sort(n, &nullable).is_ok());
        }
    }
}
