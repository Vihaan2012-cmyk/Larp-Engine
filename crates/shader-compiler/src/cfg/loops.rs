use super::{Cfg, Dominators, NONE};

#[derive(Clone, Copy, Debug)]
pub struct Loop {
    pub header: u32,
    pub parent: u32,
    pub depth: u32,
}

/// The loop forest: natural loops from back edges, each block mapped to its innermost loop.
pub struct Loops {
    pub loops: Vec<Loop>,
    pub innermost: Vec<u32>,
    pub irreducible: Vec<(u32, u32)>,
}

impl Loops {
    pub fn find(cfg: &Cfg, rpo: &[u32], dominators: &Dominators) -> Self {
        let mut loops: Vec<Loop> = Vec::new();
        let mut innermost = vec![NONE; cfg.len()];
        let mut work = Vec::new();

        for &header in rpo.iter().rev() {
            work.clear();
            work.extend(cfg.predecessors(header).iter().copied().filter(|&p| dominators.dominates(header, p)));
            if work.is_empty() {
                continue;
            }
            let id = loops.len() as u32;
            loops.push(Loop { header, parent: NONE, depth: 0 });
            innermost[header as usize] = id;

            while let Some(block) = work.pop() {
                let inner = innermost[block as usize];
                if inner == NONE {
                    innermost[block as usize] = id;
                    work.extend_from_slice(cfg.predecessors(block));
                    continue;
                }
                let mut top = inner;
                while loops[top as usize].parent != NONE {
                    top = loops[top as usize].parent;
                }
                if top != id {
                    loops[top as usize].parent = id;
                    work.extend_from_slice(cfg.predecessors(loops[top as usize].header));
                }
            }
        }

        for i in (0..loops.len()).rev() {
            let parent = loops[i].parent;
            loops[i].depth = if parent == NONE { 1 } else { loops[parent as usize].depth + 1 };
        }

        let mut number = vec![NONE; cfg.len()];
        for (i, &b) in rpo.iter().enumerate() {
            number[b as usize] = i as u32;
        }
        let irreducible = (0..cfg.len() as u32)
            .flat_map(|from| cfg.successors(from).iter().map(move |&to| (from, to)))
            .filter(|&(from, to)| number[to as usize] <= number[from as usize] && !dominators.dominates(to, from))
            .collect();

        Self { loops, innermost, irreducible }
    }
}
