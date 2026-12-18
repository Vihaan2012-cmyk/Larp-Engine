/// Adjacency lists in one array (compressed sparse rows), in insertion order per node.
pub struct Edges {
    start: Vec<u32>,
    targets: Vec<u32>,
}

impl Edges {
    /// `pairs` must be grouped by source in ascending order.
    pub fn from_sorted(nodes: usize, pairs: &[(u32, u32)]) -> Self {
        let mut start = vec![0u32; nodes + 1];
        for &(from, _) in pairs {
            start[from as usize + 1] += 1;
        }
        for i in 0..nodes {
            start[i + 1] += start[i];
        }
        Self { start, targets: pairs.iter().map(|&(_, to)| to).collect() }
    }

    pub fn reversed(&self) -> Self {
        let nodes = self.start.len() - 1;
        let mut start = vec![0u32; nodes + 1];
        for &to in &self.targets {
            start[to as usize + 1] += 1;
        }
        for i in 0..nodes {
            start[i + 1] += start[i];
        }
        let mut fill = start.clone();
        let mut targets = vec![0u32; self.targets.len()];
        for from in 0..nodes as u32 {
            for &to in self.of(from) {
                targets[fill[to as usize] as usize] = from;
                fill[to as usize] += 1;
            }
        }
        Self { start, targets }
    }

    pub fn of(&self, node: u32) -> &[u32] {
        &self.targets[self.start[node as usize] as usize..self.start[node as usize + 1] as usize]
    }

    pub fn count(&self) -> usize {
        self.targets.len()
    }
}
