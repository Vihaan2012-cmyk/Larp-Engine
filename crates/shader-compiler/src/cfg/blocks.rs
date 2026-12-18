use super::{Block, Cfg, Edges, Exit};
use crate::decoder::{Flow, Inst, Program};

pub fn build(program: &Program) -> Cfg {
    let insts = &program.insts;
    let starts: Vec<u32> = leaders(insts).iter().enumerate().filter(|(_, l)| **l).map(|(i, _)| i as u32).collect();
    let mut blocks: Vec<Block> = starts
        .iter()
        .enumerate()
        .map(|(k, &first)| Block { first, end: starts.get(k + 1).copied().unwrap_or(insts.len() as u32), exit: Exit::End })
        .collect();

    let block_of = |pc: u32| {
        let inst = insts.binary_search_by_key(&pc, |i| i.pc).expect("branch target decoded");
        blocks.binary_search_by_key(&(inst as u32), |b| b.first).expect("branch target starts a block") as u32
    };

    let mut pairs = Vec::with_capacity(blocks.len() * 2);
    let mut exits = Vec::with_capacity(blocks.len());
    for (b, block) in blocks.iter().enumerate() {
        let b = b as u32;
        let next = b + 1;
        let (exit, targets): (Exit, [Option<u32>; 2]) = match insts[block.end as usize - 1].flow {
            Flow::Next | Flow::Call(None) if (next as usize) < blocks.len() => (Exit::Fall, [Some(next), None]),
            Flow::Next | Flow::Call(None) | Flow::Exit => (Exit::End, [None, None]),
            Flow::Jump(t) => (Exit::Jump, [Some(block_of(t)), None]),
            Flow::Branch(t) => (Exit::Branch, [Some(block_of(t)), Some(next)]),
            Flow::Call(Some(t)) => (Exit::Call, [Some(block_of(t)), Some(next)]),
        };
        exits.push(exit);
        pairs.extend(targets.iter().flatten().map(|&to| (b, to)));
    }
    for (block, exit) in blocks.iter_mut().zip(exits) {
        block.exit = exit;
    }

    let successors = Edges::from_sorted(blocks.len(), &pairs);
    let predecessors = successors.reversed();
    Cfg { blocks, successors, predecessors }
}

fn leaders(insts: &[Inst]) -> Vec<bool> {
    let mut leader = vec![false; insts.len()];
    if let Some(first) = leader.first_mut() {
        *first = true;
    }
    let mark = |leader: &mut Vec<bool>, pc: u32| {
        if let Ok(i) = insts.binary_search_by_key(&pc, |i| i.pc) {
            leader[i] = true;
        }
    };
    for (i, inst) in insts.iter().enumerate() {
        let splits = !matches!(inst.flow, Flow::Next | Flow::Call(None));
        let gap = insts.get(i + 1).is_some_and(|n| n.pc != inst.pc + inst.bytes());
        if (splits || gap) && i + 1 < insts.len() {
            leader[i + 1] = true;
        }
        match inst.flow {
            Flow::Branch(t) | Flow::Jump(t) | Flow::Call(Some(t)) => mark(&mut leader, t),
            _ => {}
        }
    }
    leader
}
