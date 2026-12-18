use super::function::{Function, NO_BLOCK, Terminator, Value};
use crate::cfg::{Cfg, Dominators};

/// Checks that the function is valid SSA: every use is dominated by its definition.
pub fn verify(f: &Function, cfg: &Cfg, dominators: &Dominators) -> Result<(), String> {
    let mut position = vec![(NO_BLOCK, 0usize); f.nodes.len()];
    for (b, block) in f.blocks.iter().enumerate() {
        for (i, &v) in block.phis.iter().chain(&block.body).enumerate() {
            position[v.0 as usize] = (b as u32, i);
        }
    }
    let defined = |v: Value| f.node(v).block == NO_BLOCK;
    let dominates_end = |def: Value, block: u32| {
        let (db, _) = position[def.0 as usize];
        defined(def) || db == block || dominators.dominates(db, block)
    };

    for (b, block) in f.blocks.iter().enumerate() {
        let b = b as u32;
        for &phi in &block.phis {
            let predecessors = cfg.predecessors(b);
            for (slot, &arg) in f.args(phi).iter().enumerate() {
                if arg.0 == u32::MAX {
                    return Err(format!("b{b}: {} has an empty slot {slot}", f.line(phi)));
                }
                let from = predecessors.get(slot).copied();
                if let Some(p) = from
                    && !dominates_end(arg, p)
                {
                    return Err(format!("b{b}: {} slot {slot} (from b{p}) not dominated", f.line(phi)));
                }
            }
        }
        for &v in &block.body {
            let (_, at) = position[v.0 as usize];
            for &arg in f.args(v) {
                let (ab, ai) = position[arg.0 as usize];
                let ok = defined(arg) || (ab == b && ai < at) || (ab != b && dominators.dominates(ab, b));
                if !ok {
                    return Err(format!("b{b}: {} uses v{} before it is defined", f.line(v), arg.0));
                }
            }
        }
        if let Terminator::Branch { condition, .. } = block.terminator
            && !dominates_end(condition, b)
        {
            return Err(format!("b{b}: branch condition v{} not dominated", condition.0));
        }
    }
    Ok(())
}
