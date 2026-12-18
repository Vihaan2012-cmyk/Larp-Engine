use super::access::BlockAccess;
use super::registers::{VARS, Var, VarSet, type_of};
use crate::cfg::Cfg;
use crate::ir::{Function, Value};

/// Phis where a register's definitions meet and it is still live: the iterated dominance frontier
/// of the blocks that write it, kept where it is live on entry (Cytron et al., pruned).
pub fn place(f: &mut Function, cfg: &Cfg, frontiers: &[Vec<u32>], access: &BlockAccess, live_in: &[VarSet]) -> Vec<Vec<(Var, Value)>> {
    let blocks = cfg.len();
    let mut phis: Vec<Vec<(Var, Value)>> = vec![Vec::new(); blocks];
    let mut writers: Vec<Vec<u32>> = vec![Vec::new(); VARS];
    for (b, writes) in access.writes.iter().enumerate() {
        writes.iter().for_each(|v| writers[v as usize].push(b as u32));
    }

    let mut has_phi = vec![u32::MAX; blocks];
    let mut queued = vec![u32::MAX; blocks];
    let mut work = Vec::new();
    for (var, defs) in writers.iter().enumerate().filter(|(_, d)| !d.is_empty()) {
        let stamp = var as u32;
        work.clear();
        for &b in defs.iter().chain(std::iter::once(&0)) {
            queued[b as usize] = stamp;
            work.push(b);
        }
        while let Some(x) = work.pop() {
            for &y in &frontiers[x as usize] {
                if has_phi[y as usize] == stamp {
                    continue;
                }
                has_phi[y as usize] = stamp;
                if live_in[y as usize].contains(var as Var) {
                    let slots = cfg.predecessors(y).len() + (y == 0) as usize;
                    let phi = f.add_phi(y, type_of(var as Var), slots);
                    phis[y as usize].push((var as Var, phi));
                }
                if queued[y as usize] != stamp {
                    queued[y as usize] = stamp;
                    work.push(y);
                }
            }
        }
    }
    phis
}
