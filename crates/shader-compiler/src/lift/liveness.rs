use super::access::BlockAccess;
use super::registers::VarSet;
use crate::cfg::Cfg;

/// Registers live on entry to each block: a backward fixpoint over bitsets, visited in postorder.
pub fn live_in(cfg: &Cfg, access: &BlockAccess, rpo: &[u32]) -> Vec<VarSet> {
    let mut live = access.reads_first.clone();
    let mut changed = true;
    while changed {
        changed = false;
        for &b in rpo.iter().rev() {
            let mut out = VarSet::default();
            for &s in cfg.successors(b) {
                out.union(&live[s as usize]);
            }
            let new = VarSet::flow(&access.reads_first[b as usize], &out, &access.writes[b as usize]);
            if new != live[b as usize] {
                live[b as usize] = new;
                changed = true;
            }
        }
    }
    live
}
