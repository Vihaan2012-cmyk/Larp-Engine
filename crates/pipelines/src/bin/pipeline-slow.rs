//! How long our compiler and the driver take over chosen programs, compiled fresh: `pipeline-slow <recorded dir>
//! <name>...`, a name being a boot compute program's or a graphics container's key (hex), whose first recorded
//! pipeline is built. `sizes` counts programs by stage and size; `sample <n>` times every nth mesh program's pipeline alone; `scale <count> <threads> [skip]` times the biggest boot
//! compute programs built side by side. Each program's DXIL is written beside the working directory as `<name>.dxil`. A driver
//! cache can make a repeat look quick: change the program to time it cold.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use pipelines::desc::Desc;
use pipelines::driver::Driver;
use pipelines::list;
use shader_compiler::compile::{self, Link};
use shader_compiler::corpus;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let recorded = PathBuf::from(&args[0]);
    let units = corpus::exposed(&recorded.join("exposed-compute"));
    let containers = list::shaders(&recorded.join("pipelines.shaders")).expect("shaders");
    let records = list::records(&recorded.join("pipelines.list")).expect("list");
    let driver = Driver::new(true).expect("a D3D12 device");
    let unit = |k: u64| containers.get(&k).and_then(|c| corpus::units("pipeline", c).into_iter().next());
    let mut cache: HashMap<(u64, String), Arc<Vec<u8>>> = HashMap::new();
    let mut program = |k: u64, link: Link| -> Option<Arc<Vec<u8>>> {
        if k == 0 {
            return None;
        }
        let id = (k, format!("{link:?}"));
        if let Some(d) = cache.get(&id) {
            return Some(d.clone());
        }
        let d = Arc::new(compile::compile(&unit(k)?, link).ok()?);
        cache.insert(id, d.clone());
        Some(d)
    };
    if args.get(1).map(|s| s.as_str()) == Some("identity") {
        let shaders: Vec<pipelines::programs::Shader> = containers.values().filter_map(|c| corpus::units("pipeline", c).into_iter().next()).map(pipelines::programs::Shader::new).collect();
        let mut groups: HashMap<u64, Vec<&pipelines::programs::Shader>> = HashMap::new();
        for s in &shaders {
            groups.entry(s.id).or_default().push(s);
        }
        let (mut same, mut differ) = (0, 0);
        for g in groups.values().filter(|g| g.len() > 1 && g.iter().any(|s| s.unit.outputs != g[0].unit.outputs || s.unit.inputs != g[0].unit.inputs)).take(300) {
            let other = g.iter().find(|s| s.unit.outputs != g[0].unit.outputs || s.unit.inputs != g[0].unit.inputs).unwrap();
            match (compile::compile(&g[0].unit, Link::default()), compile::compile(&other.unit, Link::default())) {
                (Ok(a), Ok(b)) if a == b => same += 1,
                (Err(a), Err(b)) if a.to_string() == b.to_string() => same += 1,
                _ => differ += 1,
            }
        }
        println!("{} graphics programs, {} identities; pairs with different declared signatures: {same} same, {differ} differ", shaders.len(), groups.len());
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("sample") {
        let every: usize = args[2].parse().unwrap();
        let mut mesh: Vec<u64> = containers.iter().filter(|(_, c)| corpus::units("pipeline", c).first().is_some_and(|u| matches!(u.setup, corpus::Setup::Mesh(_)))).map(|(&k, _)| k).collect();
        mesh.sort_unstable();
        let mut total = std::time::Duration::ZERO;
        let mut count = 0;
        for &k in mesh.iter().step_by(every) {
            let Some(r) = records.iter().find(|r| r.ms == k) else { continue };
            let Some(ms) = program(k, Link::default()) else { continue };
            let ps = program(r.ps, Link { reads: None, inputs: Some(compile::attribute_places(&ms)) });
            let Ok(desc) = Desc::new(r, None, ps, Some(ms), driver.dynamic_bias) else { continue };
            let t = Instant::now();
            let _ = driver.build(&desc, None);
            total += t.elapsed();
            count += 1;
        }
        println!("{count} mesh pipelines (every {every}th program), alone: {total:.1?} in all, {:.2?} each", total / count.max(1) as u32);
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("mesh-blob") {
        let mut mesh: Vec<u64> = containers.iter().filter(|(_, c)| corpus::units("pipeline", c).first().is_some_and(|u| matches!(u.setup, corpus::Setup::Mesh(_)))).map(|(&k, _)| k).collect();
        mesh.sort_unstable();
        for &k in mesh.iter().take(400) {
            let Some(r) = records.iter().find(|r| r.ms == k) else { continue };
            let Some(ms) = program(k, Link::default()) else { continue };
            let ps = program(r.ps, Link { reads: None, inputs: Some(compile::attribute_places(&ms)) });
            let Ok(desc) = Desc::new(r, None, ps, Some(ms), driver.dynamic_bias) else { continue };
            let Ok(p) = driver.build(&desc, None) else { continue };
            let blob = pipelines::driver::Driver::blob(&p).expect("blob");
            let again = driver.build(&desc, Some(&blob));
            println!("mesh {k:x} bias {}: blob {} bytes, reloaded: {:?}", desc.bias.is_some(), blob.len(), again.as_ref().map(|_| ()).map_err(|e| e.message()));
            let mut plain = desc;
            plain.bias = None;
            if let Ok(p) = driver.build(&plain, None) {
                let blob = pipelines::driver::Driver::blob(&p).expect("blob");
                println!("without the dynamic bias: reloaded {:?}", driver.build(&plain, Some(&blob)).as_ref().map(|_| ()).map_err(|e| e.message()));
            }
            return;
        }
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("scale") {
        let (count, threads): (usize, usize) = (args[2].parse().unwrap(), args[3].parse().unwrap());
        let skip: usize = args.get(4).map_or(10, |s| s.parse().unwrap());
        let mut big: Vec<&corpus::Unit> = units.iter().collect();
        big.sort_by_key(|u| std::cmp::Reverse(u.code.len()));
        let dxil: Vec<Vec<u8>> = big.iter().skip(skip).take(count).filter_map(|u| compile::compile(u, Link::default()).ok()).collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let t = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    while let Some(d) = dxil.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                        let _ = driver.compute(d, None);
                    }
                });
            }
        });
        println!("{} giants on {threads} threads: {:.1?}", dxil.len(), t.elapsed());
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("mesh-census") {
        use shader_compiler::ir::{Action, ImageAction, Op, Space};
        let mut keys: Vec<u64> = Vec::new();
        let mesh: Vec<corpus::Unit> = if args.get(2).map(|s| s.as_str()) == Some("compute") {
            corpus::exposed(&recorded.join("exposed-compute"))
        } else {
            let mut keyed: Vec<(u64, corpus::Unit)> = containers.iter().filter_map(|(&k, c)| corpus::units("pipeline", c).into_iter().next().map(|u| (k, u))).filter(|(_, u)| matches!(u.setup, corpus::Setup::Mesh(_))).collect();
            keyed.sort_by_key(|(k, _)| *k);
            keys = keyed.iter().map(|(k, _)| *k).collect();
            keyed.into_iter().map(|(_, u)| u).collect()
        };
        let mut kinds: HashMap<(bool, bool, bool), usize> = HashMap::new();
        let mut traded_ops: HashMap<String, usize> = HashMap::new();
        let mut kinds2: HashMap<&str, usize> = HashMap::new();
        let mut combos: HashMap<String, usize> = HashMap::new();
        let mut shown = 0;
        for (i, u) in mesh.iter().enumerate() {
            let Ok(p) = shader_compiler::decoder::Program::decode(&u.code, u.wave32) else { continue };
            let a = shader_compiler::cfg::Analysis::of(&p);
            let mut f = shader_compiler::lift::lift(&p, &a, u.vector_inputs, u.pixel);
            shader_compiler::simplify::simplify(&mut f, &a);
            let ops: Vec<Op> = f.blocks.iter().flat_map(|b| b.body.iter()).map(|&v| f.op(v)).collect();
            let barrier = ops.iter().any(|o| matches!(o, Op::Barrier));
            let shared = ops.iter().any(|o| matches!(o, Op::Memory(m) if m.space == Space::Shared))
                || ops.iter().any(|o| matches!(o, Op::Memory(m) if matches!(m.space, Space::Buffer | Space::Global) && m.action != Action::Load))
                || ops.iter().any(|o| matches!(o, Op::Image(i) if matches!(i.action, ImageAction::Store | ImageAction::Atomic { .. })));
            let uniform = shader_compiler::ir::uniform(&f, &a);
            let traded = shader_compiler::emit::trading(&f, &a, &uniform);
            for &v in &traded {
                let arg = f.args(v).first().map(|&x| format!("{:?}", f.op(x)).chars().take(48).collect::<String>()).unwrap_or_default();
                *traded_ops.entry(format!("{:?} of {arg}", f.op(v))).or_default() += 1;
            }
            let looped = |v: shader_compiler::ir::Value| a.loops.innermost[f.node(v).block as usize] != u32::MAX;
            let carry = traded.iter().all(|&v| shader_compiler::emit::carriable(&f, v));
            if !traded.is_empty() && !carry && i < keys.len() && std::env::var("LIST_LOOPED").is_ok() {
                println!("looped {:016x}", keys[i]);
            }
            if !traded.is_empty() {
                *kinds2.entry(if carry { "carry" } else if traded.iter().any(|&v| looped(v)) { "in loop" } else { "other" }).or_default() += 1;
                if !carry && !traded.iter().any(|&v| looped(v)) {
                    let mut set: Vec<String> = traded.iter().map(|&v| match f.op(v) {
                        Op::Wave(shader_compiler::ir::WaveOp::ReadFirstLane) if f.op(f.args(v)[1]) == Op::Bool(true) => "first".to_string(),
                        Op::Wave(w) => format!("{w:?}"),
                        o => format!("{o:?}").chars().take(12).collect(),
                    }).collect();
                    set.sort();
                    set.dedup();
                    let e = combos.entry(set.join("+")).or_default();
                    *e += 1;
                    if *e <= 2 && i < keys.len() {
                        println!("example {:016x}: {}", keys[i], set.join("+"));
                    }
                }
            }
            let trades = !traded.is_empty();
            if trades && shown < 6 && !shared && i < keys.len() {
                shown += 1;
                println!("trading {:016x}: {} ops", keys[i], traded.len());
            }
            *kinds.entry((barrier, shared, trades)).or_default() += 1;
        }
        let mut ops: Vec<_> = traded_ops.into_iter().collect();
        ops.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        for (op, n) in ops.iter().take(25) {
            println!("{n:7} {op}");
        }
        println!("trading programs: {kinds2:?}");
        let mut c: Vec<_> = combos.into_iter().collect();
        c.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        for (k, n) in c.iter().take(12) {
            println!("{n:6} {k}");
        }
        let mut kinds: Vec<_> = kinds.into_iter().collect();
        kinds.sort();
        for ((barrier, shared, trades), n) in kinds {
            println!("barrier {barrier:5} shared memory or writes {shared:5} cross-half wave ops {trades:5}: {n}");
        }
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("split") {
        for name in &args[2..] {
            let u = units.iter().find(|u| &u.name == name).expect("boot compute program");
            split(&driver, u);
        }
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("pair-census") {
        use shader_compiler::ir::{Op, Space};
        let times: HashMap<String, f64> = std::fs::read_to_string(&args[2]).unwrap().lines().filter_map(|l| {
            let (n, t) = l.split_once('\t')?;
            Some((n.to_string(), t.parse::<f64>().ok()? / 1000.0))
        }).collect();
        let mut kinds: std::collections::BTreeMap<String, (usize, f64)> = Default::default();
        for u in &units {
            let corpus::Setup::Compute(cs) = u.setup else { continue };
            let threads: u32 = cs.threads.iter().product();
            let Ok(p) = shader_compiler::decoder::Program::decode(&u.code, u.wave32) else { continue };
            let a = shader_compiler::cfg::Analysis::of(&p);
            let mut f = shader_compiler::lift::lift(&p, &a, u.vector_inputs, u.pixel);
            shader_compiler::simplify::simplify(&mut f, &a);
            let lds = f.blocks.iter().flat_map(|b| b.body.iter()).any(|&v| matches!(f.op(v), Op::Memory(m) if m.space == Space::Shared));
            let uniform = shader_compiler::ir::uniform(&f, &a);
            let trades = !u.wave32 && threads > 32 && !shader_compiler::emit::trading(&f, &a, &uniform).is_empty();
            let kind = format!("{} {}threads {} {}", if u.wave32 { "wave32" } else { "wave64" }, if threads > 32 { ">32 " } else { "<=32 " }, if lds { "lds" } else { "no lds" }, if trades { "trades" } else { "no trades" });
            let e = kinds.entry(kind).or_default();
            e.0 += 1;
            e.1 += times.get(&u.name).copied().unwrap_or(0.0);
        }
        for (k, (n, t)) in kinds {
            println!("{n:6} {t:9.0} thread-s  {k}");
        }
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("trades") {
        let u = match units.iter().find(|u| u.name == args[2]) {
            Some(u) => corpus::Unit { code: u.code.clone(), name: u.name.clone(), group: u.group.clone(), inputs: u.inputs.clone(), outputs: u.outputs.clone(), ..*u },
            None => unit(u64::from_str_radix(&args[2], 16).unwrap()).expect("program"),
        };
        let p = shader_compiler::decoder::Program::decode(&u.code, u.wave32).unwrap();
        let a = shader_compiler::cfg::Analysis::of(&p);
        let mut f = shader_compiler::lift::lift(&p, &a, u.vector_inputs, u.pixel);
        shader_compiler::simplify::simplify(&mut f, &a);
        let uniform = shader_compiler::ir::uniform(&f, &a);
        let trades = shader_compiler::emit::trading(&f, &a, &uniform);
        std::fs::write(format!("{}.ir", args[2]), f.to_string()).unwrap();
        let mut t: Vec<_> = trades.into_iter().collect();
        t.sort_by_key(|v| v.0);
        let barriers = f.blocks.iter().flat_map(|b| b.body.iter()).filter(|&&v| f.op(v) == shader_compiler::ir::Op::Barrier).count();
        let waves = f.blocks.iter().flat_map(|b| b.body.iter()).filter(|&&v| matches!(f.op(v), shader_compiler::ir::Op::Wave(_))).count();
        println!("{:?}: {} words, {} blocks, {} nodes, {} barriers, {} wave ops, {} traded, {} loops", u.setup, u.code.len(), f.blocks.len(), f.nodes.len(), barriers, waves, t.len(), a.loops.loops.len());
        for v in t.iter().take(12) {
            println!("b{} {}", f.node(*v).block, f.line(*v));
        }
        for x in &args[3..] {
            let v: u32 = x.trim_start_matches('v').parse().unwrap();
            println!("v{v} uniform {}", uniform[v as usize]);
        }
        return;
    }
    if args.get(1).map(|s| s.as_str()) == Some("sizes") {
        let graphics: Vec<corpus::Unit> = containers.values().filter_map(|c| corpus::units("pipeline", c).into_iter().next()).collect();
        let mut by: HashMap<String, Vec<usize>> = HashMap::new();
        for u in graphics.iter().chain(units.iter()) {
            let stage = format!("{:?}", u.setup).split(['(', ' ', '{']).next().unwrap_or("").to_string();
            by.entry(stage).or_default().push(u.code.len());
        }
        for (stage, mut w) in by {
            w.sort_unstable_by(|a, b| b.cmp(a));
            let over = |n: usize| w.iter().filter(|&&x| x >= n).count();
            println!("{stage:>10}: {} programs, words >=20k {} >=10k {} >=5k {} >=2k {}, total {} k words", w.len(), over(20000), over(10000), over(5000), over(2000), w.iter().sum::<usize>() / 1000);
        }
        return;
    }
    for name in &args[1..] {
        if let Some(u) = units.iter().find(|u| &u.name == name) {
            let t = Instant::now();
            let dxil = match compile::compile(u, Link::default()) {
                Ok(d) => d,
                Err(e) => {
                    println!("{name}: {e}");
                    continue;
                }
            };
            let ours = t.elapsed();
            let _ = std::fs::write(format!("{name}.dxil"), &dxil);
            let t = Instant::now();
            let ok = driver.compute(&dxil, None).is_ok();
            println!("{name}: {} bytes, compiled in {ours:.2?}, pipeline {ok} in {:.2?}", dxil.len(), t.elapsed());
            continue;
        }
        let Ok(k) = u64::from_str_radix(name, 16) else {
            println!("{name}: no such program");
            continue;
        };
        let Some(r) = records.iter().find(|r| r.vs == k || r.ms == k || r.ps == k) else {
            println!("{name}: in no recorded pipeline");
            continue;
        };
        let t = Instant::now();
        let before = program(r.vs, Link::default()).or_else(|| program(r.ms, Link::default()));
        let places = before.as_ref().map(|d| compile::attribute_places(d));
        let ps = program(r.ps, Link { reads: None, inputs: places });
        let ours = t.elapsed();
        let (vs, ms) = if r.ms != 0 { (None, before.clone()) } else { (before.clone(), None) };
        let main = if k == r.ps { &ps } else if r.ms != 0 { &ms } else { &vs };
        let Some(main) = main.clone() else {
            println!("{name}: did not compile");
            continue;
        };
        let _ = std::fs::write(format!("{name}.dxil"), main.as_slice());
        let desc = match Desc::new(r, vs, ps, ms, driver.dynamic_bias) {
            Ok(d) => d,
            Err(e) => {
                println!("{name}: {e}");
                continue;
            }
        };
        let t = Instant::now();
        let built = driver.build(&desc, None);
        let took = t.elapsed();
        println!("{name}: {} bytes, compiled in {ours:.2?}, pipeline {} in {took:.2?} {:?}", main.len(), built.is_ok(), driver.messages());
    }
}

/// Whether cutting a program in two (the first part leaving its live values in memory, the second reading them
/// back) costs the driver less than the whole: times the whole program and both parts, cold.
fn split(driver: &Driver, u: &corpus::Unit) {
    use shader_compiler::cfg::{reverse_postorder, Analysis, Cfg, Dominators, Edges, Loops, NONE};
    use shader_compiler::ir::{Action, Compare, Element, Function, Input, IntOp, Memory, Op, Space, Terminator, Test, Number, Type, Value};
    let target = compile::target(u, Link::default()).unwrap();
    let program = shader_compiler::decoder::Program::decode(&u.code, u.wave32).unwrap();
    let analysis = Analysis::of(&program);
    let mut f = shader_compiler::lift::lift(&program, &analysis, u.vector_inputs, u.pixel);
    shader_compiler::simplify::simplify(&mut f, &analysis);

    let rebuild = |f: &Function| -> Analysis {
        let n = f.blocks.len();
        let mut pairs = Vec::new();
        for (b, block) in f.blocks.iter().enumerate() {
            match block.terminator {
                Terminator::Jump(t) => pairs.push((b as u32, t)),
                Terminator::Branch { taken, fall, .. } => {
                    pairs.push((b as u32, taken));
                    pairs.push((b as u32, fall));
                }
                Terminator::Exit => {}
            }
        }
        let successors = Edges::from_sorted(n, &pairs);
        let predecessors = successors.reversed();
        let blocks = vec![shader_compiler::cfg::Block { first: 0, end: 0, exit: shader_compiler::cfg::Exit::End }; n];
        let cfg = Cfg { blocks, successors, predecessors };
        let rpo = reverse_postorder(&cfg);
        let dominators = Dominators::forward(&cfg, &rpo);
        let post_dominators = Dominators::backward(&cfg);
        let loops = Loops::find(&cfg, &rpo, &dominators);
        Analysis { cfg, rpo, dominators, post_dominators, loops }
    };

    let total: usize = analysis.rpo.iter().map(|&b| f.blocks[b as usize].body.len()).sum();
    let mut seen = 0usize;
    let mut cut = None;
    for &b in &analysis.rpo {
        let candidate = b != 0 && analysis.loops.innermost[b as usize] == NONE && analysis.post_dominators.dominates(b, 0);
        if candidate && cut.is_none_or(|(_, at): (u32, usize)| seen.abs_diff(total / 2) < at.abs_diff(total / 2)) {
            cut = Some((b, seen));
        }
        seen += f.blocks[b as usize].body.len();
    }
    let Some((c, at)) = cut else {
        println!("{}: no cut point", u.name);
        return;
    };
    let mut after = vec![false; f.blocks.len()];
    let mut work = vec![c];
    while let Some(b) = work.pop() {
        if std::mem::replace(&mut after[b as usize], true) {
            continue;
        }
        work.extend_from_slice(analysis.cfg.successors(b));
    }
    let before = |v: Value| {
        let b = f.node(v).block;
        b != u32::MAX && !after[b as usize]
    };
    let mut live: Vec<Value> = Vec::new();
    let note = |v: Value, live: &mut Vec<Value>| {
        if v.0 != u32::MAX && before(v) && !live.contains(&v) {
            live.push(v);
        }
    };
    for (b, block) in f.blocks.iter().enumerate() {
        if !after[b] {
            continue;
        }
        for &v in block.phis.iter().chain(block.body.iter()) {
            if b == c as usize && block.phis.contains(&v) {
                continue;
            }
            for &a in f.args(v) {
                note(a, &mut live);
            }
        }
        if let Terminator::Branch { condition, .. } = block.terminator {
            note(condition, &mut live);
        }
    }
    live.extend(f.blocks[c as usize].phis.iter().copied());
    let width = |f: &Function, v: Value| match f.ty(v) {
        Type::Tuple(n) => n as u32,
        _ => 1,
    };
    let words: u32 = live.iter().map(|&v| width(&f, v)).sum();
    let address = |f: &mut Function, block: u32, k: u32| -> (Value, Value) {
        let tid = f.add_input(Op::Input(Input::Vector(0)), Type::Bits);
        let stride = f.constant(words * 4);
        let scaled = f.add(block, Op::Int(IntOp::Mul), Type::Bits, &[tid, stride]);
        let off = f.constant(k * 4);
        let lo = f.add(block, Op::Int(IntOp::Add), Type::Bits, &[scaled, off]);
        let hi = f.constant(0x10);
        (lo, hi)
    };

    let mut a = f.clone();
    a.blocks[c as usize].body.clear();
    a.blocks[c as usize].terminator = Terminator::Exit;
    let yes = a.boolean(true);
    let mut k = 0;
    for &v in &live {
        let parts: Vec<Value> = match a.ty(v) {
            Type::Tuple(n) => (0..n).map(|i| a.add(c, Op::Extract(i), Type::Bits, &[v])).collect(),
            Type::Bool => {
                let (one, zero) = (a.constant(1), a.constant(0));
                vec![a.add(c, Op::Select, Type::Bits, &[v, one, zero])]
            }
            _ => vec![v],
        };
        let (lo, hi) = address(&mut a, c, k);
        let mut args = vec![lo, hi];
        args.extend(&parts);
        args.push(yes);
        a.add(c, Op::Memory(Memory { space: Space::Global, action: Action::Store, dwords: parts.len() as u8, element: Element::Dword }), Type::Void, &args);
        k += parts.len() as u32;
    }

    let mut b = f.clone();
    b.blocks[0].phis.clear();
    b.blocks[0].body.clear();
    b.blocks[0].terminator = Terminator::Jump(c);
    b.blocks[c as usize].phis.clear();
    let yes = b.boolean(true);
    let mut map = std::collections::HashMap::new();
    let mut k = 0;
    for &v in &live {
        let n = width(&b, v);
        let (lo, hi) = address(&mut b, 0, k);
        let load = b.add(0, Op::Memory(Memory { space: Space::Global, action: Action::Load, dwords: n as u8, element: Element::Dword }), Type::Tuple(n as u8), &[lo, hi, yes]);
        let r = match b.ty(v) {
            Type::Tuple(_) => load,
            Type::Bool => {
                let x = b.add(0, Op::Extract(0), Type::Bits, &[load]);
                let zero = b.constant(0);
                b.add(0, Op::Compare(Compare { test: Test::Ne, ty: Number::U32 }), Type::Bool, &[x, zero])
            }
            _ => b.add(0, Op::Extract(0), Type::Bits, &[load]),
        };
        map.insert(v, r);
        k += n;
    }
    b.map_args(|x| map.get(&x).copied().unwrap_or(x));

    let whole_analysis = &analysis;
    let (aa, ab) = (rebuild(&a), rebuild(&b));
    let time = |f: &mut Function, an: &Analysis| -> Option<(usize, f64)> {
        let dxil = shader_compiler::emit::compile(f, an, &target).map_err(|e| println!("  emit: {e}")).ok()?;
        let t = Instant::now();
        driver.compute(&dxil, None).map_err(|e| println!("  driver: {e:?}")).ok()?;
        Some((dxil.len(), t.elapsed().as_secs_f64()))
    };
    let whole = time(&mut f.clone(), whole_analysis);
    let first = time(&mut a, &aa);
    let second = time(&mut b, &ab);
    println!(
        "{}: cut at block {c} ({at} of {total} nodes), {} live values ({words} dwords); whole {:?}, parts {:?} + {:?}",
        u.name,
        live.len(),
        whole,
        first,
        second
    );
}
