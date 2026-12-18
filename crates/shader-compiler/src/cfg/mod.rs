mod blocks;
mod dominators;
mod edges;
mod frontiers;
mod loops;
mod order;

pub use blocks::build;
pub use dominators::Dominators;
pub use edges::Edges;
pub use frontiers::frontiers;
pub use loops::{Loop, Loops};
pub use order::reverse_postorder;

pub const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Exit {
    /// Falls into the next block.
    Fall,
    /// Successor: the target.
    Jump,
    /// Successors: the target, then the fall-through.
    Branch,
    /// Successors: the callee, then the return point.
    Call,
    End,
}

#[derive(Clone, Copy, Debug)]
pub struct Block {
    pub first: u32,
    pub end: u32,
    pub exit: Exit,
}

pub struct Cfg {
    pub blocks: Vec<Block>,
    pub successors: Edges,
    pub predecessors: Edges,
}

impl Cfg {
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn successors(&self, block: u32) -> &[u32] {
        self.successors.of(block)
    }

    pub fn predecessors(&self, block: u32) -> &[u32] {
        self.predecessors.of(block)
    }
}

/// Everything the later stages ask of a program's control flow.
pub struct Analysis {
    pub cfg: Cfg,
    pub rpo: Vec<u32>,
    pub dominators: Dominators,
    pub post_dominators: Dominators,
    pub loops: Loops,
}

impl Analysis {
    pub fn of(program: &crate::decoder::Program) -> Self {
        let cfg = build(program);
        let rpo = reverse_postorder(&cfg);
        let dominators = Dominators::forward(&cfg, &rpo);
        let post_dominators = Dominators::backward(&cfg);
        let loops = Loops::find(&cfg, &rpo, &dominators);
        Self { cfg, rpo, dominators, post_dominators, loops }
    }
}
