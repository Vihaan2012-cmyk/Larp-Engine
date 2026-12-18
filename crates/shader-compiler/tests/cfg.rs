use shader_compiler::cfg::{Block, Cfg, Dominators, Edges, Exit, Loops, reverse_postorder};

fn graph(nodes: usize, edges: &[(u32, u32)]) -> Cfg {
    let successors = Edges::from_sorted(nodes, edges);
    let predecessors = successors.reversed();
    let blocks = (0..nodes as u32)
        .map(|b| Block { first: b, end: b + 1, exit: if successors.of(b).is_empty() { Exit::End } else { Exit::Fall } })
        .collect();
    Cfg { blocks, successors, predecessors }
}

/// 0 → 1 → {2, 3} → 4 → {1, 5}: a loop around a diamond.
fn loop_around_diamond() -> Cfg {
    graph(6, &[(0, 1), (1, 2), (1, 3), (2, 4), (3, 4), (4, 1), (4, 5)])
}

#[test]
fn immediate_dominators() {
    let cfg = loop_around_diamond();
    let dom = Dominators::forward(&cfg, &reverse_postorder(&cfg));
    let idoms: Vec<_> = (0..6).map(|b| dom.idom(b)).collect();
    assert_eq!(idoms, [None, Some(0), Some(1), Some(1), Some(1), Some(4)]);
    assert!(dom.dominates(1, 5) && !dom.dominates(2, 4));
}

#[test]
fn immediate_post_dominators() {
    let cfg = loop_around_diamond();
    let post = Dominators::backward(&cfg);
    let ipdoms: Vec<_> = (0..5).map(|b| post.idom(b)).collect();
    assert_eq!(ipdoms, [Some(1), Some(4), Some(4), Some(4), Some(5)]);
}

#[test]
fn natural_loop_with_its_body() {
    let cfg = loop_around_diamond();
    let rpo = reverse_postorder(&cfg);
    let loops = Loops::find(&cfg, &rpo, &Dominators::forward(&cfg, &rpo));
    assert_eq!(loops.loops.len(), 1);
    assert_eq!(loops.loops[0].header, 1);
    let body: Vec<u32> = (0..6).filter(|&b| loops.innermost[b as usize] == 0).collect();
    assert_eq!(body, [1, 2, 3, 4]);
    assert!(loops.irreducible.is_empty());
}

#[test]
fn nested_loops_know_their_parent() {
    let cfg = graph(5, &[(0, 1), (1, 2), (2, 2), (2, 3), (3, 1), (3, 4)]);
    let rpo = reverse_postorder(&cfg);
    let loops = Loops::find(&cfg, &rpo, &Dominators::forward(&cfg, &rpo));
    let inner = loops.loops.iter().find(|l| l.header == 2).unwrap();
    let outer = loops.loops.iter().position(|l| l.header == 1).unwrap() as u32;
    assert_eq!((inner.parent, inner.depth), (outer, 2));
}

#[test]
fn two_entry_cycle_is_irreducible() {
    let cfg = graph(4, &[(0, 1), (0, 2), (1, 2), (1, 3), (2, 1)]);
    let rpo = reverse_postorder(&cfg);
    let loops = Loops::find(&cfg, &rpo, &Dominators::forward(&cfg, &rpo));
    assert!(loops.loops.is_empty());
    assert_eq!(loops.irreducible.len(), 1);
}
