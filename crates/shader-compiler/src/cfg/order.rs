use super::Cfg;

pub fn reverse_postorder(cfg: &Cfg) -> Vec<u32> {
    postorder(cfg.len(), &[0], |b| cfg.successors(b)).into_iter().rev().collect()
}

/// Iterative depth-first postorder from the given roots.
pub(super) fn postorder<'a>(nodes: usize, roots: &[u32], successors: impl Fn(u32) -> &'a [u32]) -> Vec<u32> {
    let mut order = Vec::with_capacity(nodes);
    let mut seen = vec![false; nodes];
    let mut stack: Vec<(u32, u32)> = Vec::with_capacity(64);
    for &root in roots {
        if seen[root as usize] {
            continue;
        }
        seen[root as usize] = true;
        stack.push((root, 0));
        while let Some((node, next)) = stack.last_mut() {
            let succs = successors(*node);
            if let Some(&s) = succs.get(*next as usize) {
                *next += 1;
                if !seen[s as usize] {
                    seen[s as usize] = true;
                    stack.push((s, 0));
                }
            } else {
                order.push(*node);
                stack.pop();
            }
        }
    }
    order
}
