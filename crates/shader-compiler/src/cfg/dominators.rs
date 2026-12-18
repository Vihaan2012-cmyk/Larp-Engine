use super::order::postorder;
use super::{Cfg, Edges, Exit, NONE};

/// A dominator tree: immediate dominators plus tree intervals for constant-time `dominates`.
pub struct Dominators {
    idom: Vec<u32>,
    children: Edges,
    root: u32,
    enter: Vec<u32>,
    leave: Vec<u32>,
}

impl Dominators {
    pub fn forward(cfg: &Cfg, rpo: &[u32]) -> Self {
        let idom = cooper_harvey_kennedy(cfg.len(), rpo, |b| cfg.predecessors(b));
        Self::with_tree(idom, rpo[0])
    }

    /// Post-dominators, rooted at a virtual exit (index `cfg.len()`) that every ending block reaches.
    pub fn backward(cfg: &Cfg) -> Self {
        let exit = cfg.len() as u32;
        let mut pairs = Vec::with_capacity(cfg.predecessors.count() + cfg.len());
        for b in 0..exit {
            pairs.extend(cfg.predecessors(b).iter().map(|&p| (b, p)));
        }
        pairs.extend(cfg.blocks.iter().enumerate().filter(|(_, b)| b.exit == Exit::End).map(|(i, _)| (exit, i as u32)));
        let successors = Edges::from_sorted(cfg.len() + 1, &pairs);
        let predecessors = successors.reversed();

        let mut rpo = postorder(cfg.len() + 1, &[exit], |b| successors.of(b));
        rpo.reverse();
        let idom = cooper_harvey_kennedy(cfg.len() + 1, &rpo, |b| predecessors.of(b));
        Self::with_tree(idom, exit)
    }

    pub fn idom(&self, node: u32) -> Option<u32> {
        let d = self.idom[node as usize];
        (d != NONE && d != node).then_some(d)
    }

    pub fn root(&self) -> u32 {
        self.root
    }

    pub fn children(&self, node: u32) -> &[u32] {
        self.children.of(node)
    }

    pub fn reaches(&self, node: u32) -> bool {
        self.idom[node as usize] != NONE
    }

    pub fn dominates(&self, a: u32, b: u32) -> bool {
        let (a, b) = (a as usize, b as usize);
        self.enter[a] != NONE && self.enter[b] != NONE && self.enter[a] <= self.enter[b] && self.leave[b] <= self.leave[a]
    }

    fn with_tree(idom: Vec<u32>, root: u32) -> Self {
        let nodes = idom.len();
        let pairs: Vec<(u32, u32)> = {
            let mut p: Vec<(u32, u32)> =
                (0..nodes as u32).filter(|&n| n != root && idom[n as usize] != NONE).map(|n| (idom[n as usize], n)).collect();
            p.sort_unstable();
            p
        };
        let children = Edges::from_sorted(nodes, &pairs);

        let (mut enter, mut leave) = (vec![NONE; nodes], vec![NONE; nodes]);
        let mut clock = 0;
        let mut stack = vec![(root, 0u32)];
        enter[root as usize] = clock;
        while let Some((node, next)) = stack.last_mut() {
            if let Some(&child) = children.of(*node).get(*next as usize) {
                *next += 1;
                clock += 1;
                enter[child as usize] = clock;
                stack.push((child, 0));
            } else {
                clock += 1;
                leave[*node as usize] = clock;
                stack.pop();
            }
        }
        Self { idom, children, root, enter, leave }
    }
}

/// Cooper, Harvey and Kennedy, "A Simple, Fast Dominance Algorithm", over reverse-postorder numbers.
fn cooper_harvey_kennedy<'a>(nodes: usize, rpo: &[u32], predecessors: impl Fn(u32) -> &'a [u32]) -> Vec<u32> {
    let mut number = vec![NONE; nodes];
    for (i, &b) in rpo.iter().enumerate() {
        number[b as usize] = i as u32;
    }
    let mut idom = vec![NONE; rpo.len()];
    if idom.is_empty() {
        return vec![NONE; nodes];
    }
    idom[0] = 0;

    let mut changed = true;
    while changed {
        changed = false;
        for i in 1..rpo.len() {
            let mut new = NONE;
            for &p in predecessors(rpo[i]) {
                let p = number[p as usize];
                if p == NONE || idom[p as usize] == NONE {
                    continue;
                }
                new = if new == NONE { p } else { intersect(&idom, p, new) };
            }
            if idom[i] != new {
                idom[i] = new;
                changed = true;
            }
        }
    }

    let mut result = vec![NONE; nodes];
    for (i, &d) in idom.iter().enumerate() {
        if d != NONE {
            result[rpo[i] as usize] = rpo[d as usize];
        }
    }
    result
}

fn intersect(idom: &[u32], mut a: u32, mut b: u32) -> u32 {
    while a != b {
        while a > b {
            a = idom[a as usize];
        }
        while b > a {
            b = idom[b as usize];
        }
    }
    a
}
