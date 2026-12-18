use super::{Cfg, Dominators};

/// Dominance frontiers: for each block, the joins where its dominance ends
/// (Cooper, Harvey and Kennedy's walk from each join's predecessors up to its immediate dominator).
pub fn frontiers(cfg: &Cfg, dominators: &Dominators) -> Vec<Vec<u32>> {
    let mut frontier: Vec<Vec<u32>> = vec![Vec::new(); cfg.len()];
    for join in 0..cfg.len() as u32 {
        let predecessors = cfg.predecessors(join);
        if predecessors.len() < 2 && join != dominators.root() {
            continue;
        }
        let stop = dominators.idom(join);
        for &p in predecessors {
            let mut runner = Some(p);
            while let Some(r) = runner {
                if Some(r) == stop || !dominators.reaches(r) {
                    break;
                }
                let list = &mut frontier[r as usize];
                if list.last() != Some(&join) {
                    list.push(join);
                }
                runner = dominators.idom(r);
            }
        }
    }
    frontier
}
