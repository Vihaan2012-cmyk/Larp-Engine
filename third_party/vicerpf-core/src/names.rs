//! Entry names. Archives store only hashes of them (crate::hash), so names come from a local list that
//! `vicerpf names build` collects from the user's own copy of the game: one name per line. The build
//! keeps how it found each name (a game file, or one of the [`RULES`]), which `names build --with-source`
//! writes beside the list: names/vicerpf-names.tsv.gz in the repository is that file for Xbox 1.0.2.1.

use crate::hash::name64;
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Names {
    by_hash: HashMap<u64, String>,
    /// how each name added by `add_how` was found: a game file or a rule of [`RULES`]
    how: HashMap<u64, String>,
    pub path: Option<PathBuf>,
}

/// The rules `names build` makes names by, each a name and what it does. Every name a rule makes is
/// kept only when an entry of the package has its 64-bit hash.
pub const RULES: &[(&str, &str)] = &[
    ("format", "a printf format string found in a game file, its numbers filled in"),
    ("pattern", "a naming pattern of the archives (PATTERNS), its numbers filled in"),
    ("start", "the start of a known name, cut before a _ / or @"),
    ("swap", "a map swap of a navmeshes_swaps manifest joined to a known grid cell"),
    ("join", "the start of one known name joined to the end of another"),
    ("wrap", "a known name inside a wrapping seen around other known names"),
    ("number", "a known name with one or two of its numbers changed"),
    ("series", "a known name with one number run through 0 to 99,999"),
    ("letter", "a known name with one single letter changed (a to z)"),
    ("sibling", "a start and an end of names in the same archive, joined"),
    ("decimal", "a number from 0 to 4,294,967,295 written in decimal"),
    ("affix", "a known name inside a wrapping that known names show around other known names, its numbers filled in"),
    ("archive", "the name of the entry's archive with a number"),
    ("data", "a map file's parent, a word of its folder's names, a counter and numbers of its own data, checked against the name hash it holds"),
    ("hairpart", "a known hair or fur drawable without its _full, one to three part words and a LOD suffix"),
    ("scene", "scenario@ and the path of a known ambient@scenarios@ clip dictionary, a body and build, and a scene suffix"),
    ("scripted", "a known scripted@ dictionary cut at an @, its last part or a known leaf again, and a take or part number"),
    ("hairwide", "a known name of a ped model or motion archive without its LOD, one or two of HAIR_PARTS3 and a LOD suffix"),
    ("speech", "a scripted speech file name tools/speechsearch found from the game's words (how: speech: <its round>)"),
    ("lodrange", "a map file's parent, a word of its archive's path, its LOD level and place, and the range of its entities' LOD distances, checked against the name hash it holds"),
    ("lodchildren", "a known drawable, map file, tile or terrain folder name, a LOD level and `children` with a number: the bounds of a LOD level's children"),
    ("search", "a name the statistical search over the game's words, SCOWL and our own names found (how: search: <its rule>)"),
    ("data2", "a map file's parent and up to three words of its path, its folder's and the map files' names, with a counter or numbers near its own data, checked against the name hash it holds"),
    ("sformat", "a format string of the executable with a %s, filled with a known name (and a number below 100)"),
    ("count", "a known name with a number from 0 to 99 put after it (`x_part` gives `x_part0`)"),
];

/// The first line of a list written with how each name was found.
pub const HOW_HEADER: &str = "# vicerpf names (MIT): name<TAB>how, how being the game file the name was found in or the rule that made it\n";

fn joaat_more(mut h: u32, s: &[u8]) -> u32 {
    for &c in s {
        h = h.wrapping_add(c.to_ascii_lowercase() as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h
}

fn joaat_end(mut h: u32) -> u32 {
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// Names made of `stem` and, joined by `_` in every order, at most one of `words`, a counter below 64
/// and none, one or two of `numbers` (each value of a pair from `numbers`): only those whose joaat is
/// `joaat` (the hash a map file holds of its own name) reach `f`. Searches up to
/// (words + 1) x 64 x (1 + n + n^2) x 24 joins for n numbers.
pub fn data_names(stem: &str, words: &[String], numbers: &[u32], joaat: u32, mut f: impl FnMut(&str)) {
    let base = joaat_more(0, stem.as_bytes());
    let mut picks: Vec<Vec<String>> = vec![vec![]];
    for &a in numbers {
        picks.push(vec![a.to_string()]);
        for &b in numbers {
            picks.push(vec![a.to_string(), b.to_string()]);
        }
    }
    let mut items: Vec<String> = Vec::with_capacity(4);
    for w in std::iter::once(None).chain(words.iter().map(Some)) {
        for c in 0..64u32 {
            for p in &picks {
                items.clear();
                items.extend(w.cloned());
                items.push(c.to_string());
                items.extend(p.iter().cloned());
                permute(&mut items, 0, &mut |order: &[String]| {
                    let mut h = base;
                    for it in order {
                        h = joaat_more(joaat_more(h, b"_"), it.as_bytes());
                    }
                    if joaat_end(h) == joaat {
                        f(&std::iter::once(stem.to_string()).chain(order.iter().cloned()).collect::<Vec<_>>().join("_"));
                    }
                });
            }
        }
    }
}

/// Names made of `stem`, one to three of `pool` (different ones, in order), then either a counter below
/// 100 or a counter below 64 and two numbers within 8 of `lo` and `hi`, all joined by `_`: only those whose
/// joaat is `joaat` reach `f`. The joaat is carried along the parts, so each try costs a few bytes of
/// hashing. Searches about pool^3 x 100 + pool x 64 x 17 x 17 joins.
pub fn data_names2(stem: &str, pool: &[String], lo: u32, hi: u32, joaat: u32, mut f: impl FnMut(&str)) {
    let top = (hi + 8).max(999);
    let nums: Vec<String> = (0..=top).map(|v| v.to_string()).collect();
    let more = |h: u32, s: &str| joaat_more(joaat_more(h, b"_"), s.as_bytes());
    let mut found = |parts: &[&str]| f(&std::iter::once(stem).chain(parts.iter().copied()).collect::<Vec<_>>().join("_"));
    // every sequence of one to three different words, with the joaat after it
    let mut seqs: Vec<(Vec<usize>, u32)> = Vec::new();
    let mut stack = vec![(Vec::new(), joaat_more(0, stem.as_bytes()))];
    while let Some((seq, h)) = stack.pop() {
        if !seq.is_empty() {
            seqs.push((seq.clone(), h));
        }
        if seq.len() < 3 {
            for (i, w) in pool.iter().enumerate().filter(|(i, _)| !seq.contains(i)) {
                let mut s2 = seq.clone();
                s2.push(i);
                stack.push((s2, more(h, w)));
            }
        }
    }
    for (seq, h) in seqs {
        let words: Vec<&str> = seq.iter().map(|&i| pool[i].as_str()).collect();
        if joaat_end(h) == joaat {
            found(&words);
        }
        for (c, cs) in nums.iter().enumerate().take(100) {
            let hc = more(h, cs);
            if joaat_end(hc) == joaat {
                found(&[&words[..], &[cs.as_str()]].concat());
            }
            if c >= 64 || words.len() > 1 {
                continue;
            }
            for a in lo.saturating_sub(8)..=(lo + 8).min(top) {
                let ha = more(hc, &nums[a as usize]);
                for b in hi.saturating_sub(8).max(a)..=hi + 8 {
                    if joaat_end(more(ha, &nums[b as usize])) == joaat {
                        found(&[&words[..], &[cs.as_str(), &nums[a as usize], &nums[b as usize]]].concat());
                    }
                }
            }
        }
    }
}

/// The part words of hair and fur motion: English guesses and the words found joined to known hair names.
pub const HAIR_PARTS: &str = "top bottom front back side sides mid middle left right upper lower inner outer under over base filler flyaways flyaway fringe bangs bun ponytail braid braids twists clumps clump tail head body neck ear ears nape crown part hairline temple temples sideburns beard mustache moustache brow brows lash lashes eyelash eyelashes chest back1 front1 top1 loop loops strand strands lock locks curl curls wisps wisp fuzz tuft tufts ends end tip tips root roots mass main extra detail small large big long short medium lite heavy light dark white thin thick wide a b c d e f g h 01 02 03 1 2 3 4 5 6 00 0 accs back_base back_crown back_filler base2 base3 base_back base_bottom base_braids base_clumps base_filler base_filler_bottom base_flyaways base_fringe base_front base_hairline base_ponytail base_top bottom_base bottom_braids bottom_clumps bottom_filler bottom_hairline braid_base braid_filler braids_bottom braids_fringe braids_top bun_braid bun_clumps bun_flyaways buns buzz curls_base fade fade2 fill filler_back filler_braids filler_front flyaways_top fringe_braids fringe_filler front_clumps front_filler locks_short locks_top loose main2 main_extra ponytail_base ponytail_braids ponytail_clumps ponytail_filler ponytail_flyaways scalp short_base top2 top_02 top_base top_braids top_clumps top_filler top_flyaways top_front tubes";
/// The part words that come up to three at a time.
pub const HAIR_PARTS3: &str = "02 accs back bangs base base2 base3 bottom braid braids bun buns buzz clumps crown curls detail ear extra fade fade2 fill filler flyaways fringe front hairline left locks long loose main main2 mid middle nape ponytail right roots scalp short side sideburns sides tail top top2 tubes twists";

/// Names of hair and fur motion: `base` (a known drawable name without `_full`), up to two of HAIR_PARTS
/// or three of HAIR_PARTS3, joined by `_`, then no LOD or `_lod0` to `_lod4`.
pub fn hair_parts(base: &str, mut f: impl FnMut(&str)) {
    let (p2, p3): (Vec<&str>, Vec<&str>) = (HAIR_PARTS.split(' ').collect(), HAIR_PARTS3.split(' ').collect());
    let mut buf = String::new();
    let mut put = |mid: &[&str], f: &mut dyn FnMut(&str)| {
        for lod in ["", "_lod0", "_lod1", "_lod2", "_lod3", "_lod4"] {
            buf.clear();
            buf.push_str(base);
            for m in mid {
                buf.push('_');
                buf.push_str(m);
            }
            buf.push_str(lod);
            f(&buf);
        }
    };
    put(&[], &mut f);
    for a in &p2 {
        put(&[a], &mut f);
        for b in &p2 {
            put(&[a, b], &mut f);
        }
    }
    for a in &p3 {
        for b in &p3 {
            for c in &p3 {
                put(&[a, b, c], &mut f);
            }
        }
    }
}

/// Like `hair_parts` for any base: up to two of HAIR_PARTS3 joined by `_`, then no LOD or `_lod0` to `_lod4`.
pub fn hair_parts_wide(base: &str, mut f: impl FnMut(&str)) {
    let p3: Vec<&str> = HAIR_PARTS3.split(' ').collect();
    for a in std::iter::once("").chain(p3.iter().copied()) {
        for b in std::iter::once("").chain(p3.iter().copied()) {
            if a.is_empty() && !b.is_empty() {
                continue;
            }
            for lod in ["", "_lod0", "_lod1", "_lod2", "_lod3", "_lod4"] {
                let mid = [a, b].iter().filter(|x| !x.is_empty()).map(|x| format!("_{x}")).collect::<String>();
                f(&format!("{base}{mid}{lod}"));
            }
        }
    }
}

/// The scripted speech names tools/speechsearch found (`name<TAB>round`): mission ids and words the game
/// holds, joined, each kept only because an entry has its hash; the build checks them again.
pub const SPEECH_NAMES: &str = include_str!("names_speech.tsv");

/// Other names the statistical search found (`name<TAB>rule`): waypoint recordings, scenes, hair and
/// cloth, from SCOWL words and our own names; the build checks them again.
pub const SEARCH_NAMES: &str = include_str!("names_search.tsv");

/// The LOD level words among `names`' words: `hd`, `lod` and `slod` with or without a digit.
pub fn lod_words<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut v: Vec<String> = names
        .flat_map(|n| n.split(['_', '@', '/']))
        .filter(|t| *t == "hd" || *t == "lod" || (t.starts_with("slod") && t.len() <= 5 && t[4..].bytes().all(|b| b.is_ascii_digit())))
        .map(str::to_string)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    v.sort();
    v
}

/// Map files named by their LOD level and range: `parent`, no word or `_<word>` of `words`, `_<level>`
/// of `levels`, `_<i>` (a place below 81), and the least and greatest LOD distance of its entities, as
/// they are for hd and within 7 for the other levels. Only names whose joaat is `joaat` reach `f`.
pub fn lod_ranges(parent: &str, words: &[String], levels: &[String], lo: u32, hi: u32, joaat: u32, mut f: impl FnMut(&str)) {
    let more = |h: u32, s: &str| joaat_more(joaat_more(h, b"_"), s.as_bytes());
    let nums: Vec<String> = (0..=(hi + 7).max(80)).map(|v| v.to_string()).collect();
    let base = joaat_more(0, parent.as_bytes());
    for w in std::iter::once(None).chain(words.iter().map(Some)) {
        let hw = w.map_or(base, |w| more(base, w));
        for level in levels {
            let hl = more(hw, level);
            let span = if level == "hd" { 0 } else { 7 };
            for (i, is) in nums.iter().enumerate().take(81) {
                let hi_ = more(hl, is);
                for a in lo.saturating_sub(span)..=lo + span {
                    let ha = more(hi_, &nums[a as usize]);
                    for b in hi.saturating_sub(span).max(a)..=hi + span {
                        if joaat_end(more(ha, &nums[b as usize])) == joaat {
                            let mid = w.map_or(String::new(), |w| format!("_{w}"));
                            f(&format!("{parent}{mid}_{level}_{i}_{a}_{b}"));
                        }
                    }
                }
            }
        }
    }
}

/// The bounds of a LOD level's children: `stem`, no word or `_waterveg`, `_<level>_children`, then no number
/// or one below 32 put straight after, for each `slod` level of `levels`.
pub fn lod_children(stem: &str, levels: &[String], mut f: impl FnMut(&str)) {
    for mid in ["", "_waterveg"] {
        for level in levels.iter().filter(|l| l.starts_with("slod")) {
            let base = format!("{stem}{mid}_{level}_children");
            f(&base);
            for k in 0..32 {
                f(&format!("{base}{k}"));
            }
        }
    }
}

/// Scenario scenes: `scenario@` + `path` (a known clip dictionary path without its ambient@scenarios@
/// start, cut after any of its parts) + no word or one of `words`, or a body and a build, + a scene suffix.
pub fn scenes(path: &str, words: &[String], mut f: impl FnMut(&str)) {
    const BODY: [&str; 9] = ["", "@male", "@female", "@he_male", "@he_female", "@male_a", "@female_a", "@male_b", "@female_b"];
    const BUILD: [&str; 9] = ["", "@average", "@xxl", "@base", "@var", "@a", "@b", "@fat", "@thin"];
    const END: [&str; 3] = ["@coreanimscene", "@scene", "@coreanimscene2"];
    for e in END {
        for b in BODY {
            for d in BUILD {
                f(&format!("scenario@{path}{b}{d}{e}"));
            }
        }
        for w in words {
            f(&format!("scenario@{path}@{w}{e}"));
        }
    }
}

/// Scripted scenes: `dict` (a known scripted@ name cut after its third or a later part) + `@` + its last
/// part with no suffix or a take or part number (`_3`, `_03`, `_p3`, `_t3`, `_trans_3`, `_trans_3_min`, `_min`).
pub fn scripted(dict: &str, mut f: impl FnMut(&str)) {
    let last = dict.rsplit('@').next().unwrap_or(dict);
    f(&format!("{dict}@{last}"));
    f(&format!("{dict}@{last}_min"));
    for n in 0..30 {
        for s in [format!("_{n}"), format!("_{n:02}"), format!("_p{n}"), format!("_t{n}"), format!("_trans_{n}"), format!("_trans_{n}_min")] {
            f(&format!("{dict}@{last}{s}"));
        }
    }
}

fn permute(v: &mut Vec<String>, k: usize, f: &mut impl FnMut(&[String])) {
    if k == v.len() {
        return f(v);
    }
    for i in k..v.len() {
        // equal items give one order once
        if v[k..i].contains(&v[i]) {
            continue;
        }
        v.swap(k, i);
        permute(v, k + 1, f);
        v.swap(k, i);
    }
}

/// A printf format string with one `%s` and at most one integer conversion, as `affix` takes it:
/// (prefix, suffix, bounds), the number below 100. Others give None.
pub fn s_format(fmt: &str) -> Option<(String, String, Vec<u64>)> {
    // %i and %u (with a width or not) as %d
    let mut f = String::new();
    let mut it = fmt.chars().peekable();
    while let Some(c) = it.next() {
        f.push(c);
        if c == '%' {
            while let Some(&d) = it.peek().filter(|d| d.is_ascii_digit()) { f.push(d); it.next(); }
            match it.next() { Some('i' | 'u') => f.push('d'), Some(x) => f.push(x), None => {} }
        }
    }
    let (p, s) = f.split_once("%s")?;
    if s.contains("%s") {
        return None;
    }
    let ints = f.matches('%').count() - 1 - 2 * f.matches("%%").count();
    let ok = |x: &str| {
        let mut it = x.chars().peekable();
        while let Some(c) = it.next() {
            if c == '%' {
                match it.peek() {
                    Some('%') => { it.next(); }
                    _ => {
                        while it.peek().is_some_and(char::is_ascii_digit) { it.next(); }
                        if it.next() != Some('d') { return false }
                    }
                }
            }
        }
        true
    };
    (ints <= 1 && ok(p) && ok(s) && p.len() + s.len() >= 3).then(|| (p.to_ascii_lowercase(), s.to_ascii_lowercase(), vec![100; ints]))
}

/// A known name's shape: its digit runs as `#`.
pub fn shape(name: &str) -> String {
    let mut out = String::new();
    let mut digit = false;
    for c in name.chars() {
        if c.is_ascii_digit() {
            if !digit {
                out.push('#');
            }
            digit = true;
        } else {
            out.push(c);
            digit = false;
        }
    }
    out
}

/// A wrapping known names show around other known names: prefix, the shape of the inner name (or `*`
/// for any), suffix, and the bound of each number (`%d`, `%0Nd`) in the prefix and suffix.
pub type Affix = (String, String, String, Vec<u64>);

/// The wrappings the known `names` show around other known names, numbers generalized (`a01_b02` inside
/// `a01_b02_003_part4` gives ("", "a#_b#", "_%03d_part%d")): for each name, the inner
/// known name that leaves the fewest numbers outside it (then the longest). A wrapping is kept for the
/// inner names of its shape when five names show it, and for any inner name when thirty names of ten
/// shapes or more do and its numbers take at most 100 values.
pub fn learn_affixes<'a>(names: impl Iterator<Item = &'a str> + Clone) -> Vec<Affix> {
    let set: HashSet<&str> = names.clone().collect();
    let gen = |s: &str| -> (String, Vec<u64>) {
        let (mut out, mut vals, mut i) = (String::new(), Vec::new(), 0);
        let b = s.as_bytes();
        while i < b.len() {
            if b[i].is_ascii_digit() {
                let st = i;
                while i < b.len() && b[i].is_ascii_digit() { i += 1 }
                let run = &s[st..i];
                if run.len() > 1 && run.starts_with('0') { out.push_str(&format!("%0{}d", run.len())) } else { out.push_str("%d") }
                vals.push(run.parse().unwrap_or(u64::MAX));
            } else {
                if b[i] == b'%' { out.push('%') }
                out.push(b[i] as char);
                i += 1;
            }
        }
        (out, vals)
    };
    let mut tri = HashMap::<(String, String, String), usize>::new();
    let mut pair = HashMap::<(String, String), (usize, HashSet<String>, Vec<u64>)>::new();
    for n in names {
        let seps: Vec<usize> = n.match_indices(['_', '@', '/', '-']).map(|(i, _)| i).collect();
        let mut best: Option<(usize, usize, (usize, usize))> = None;
        for i in std::iter::once(0).chain(seps.iter().map(|c| c + 1)) {
            for j in seps.iter().copied().chain(std::iter::once(n.len())).filter(|&j| j >= i + 4) {
                if (i, j) == (0, n.len()) || !set.contains(&n[i..j]) {
                    continue;
                }
                let score = (digit_runs(&n[..i]).len() + digit_runs(&n[j..]).len(), usize::MAX - (j - i));
                if best.is_none_or(|b| score < b.2) {
                    best = Some((i, j, score));
                }
            }
        }
        let Some((i, j, _)) = best else { continue };
        let ((p, pv), (s, sv)) = (gen(&n[..i]), gen(&n[j..]));
        let tm = shape(&n[i..j]);
        *tri.entry((p.clone(), tm.clone(), s.clone())).or_default() += 1;
        let e = pair.entry((p, s)).or_insert_with(|| (0, HashSet::new(), Vec::new()));
        e.0 += 1;
        e.1.insert(tm);
        for (k, v) in pv.into_iter().chain(sv).enumerate() {
            if e.2.len() <= k { e.2.push(0) }
            e.2[k] = e.2[k].max(v);
        }
    }
    let bound = |m: &[u64]| -> Option<Vec<u64>> { m.iter().map(|&v| [10, 100, 1000, 10_000, 100_000].into_iter().find(|&x| x > v)).collect() };
    let mut out = Vec::new();
    for ((p, s), (c, shapes, max)) in &pair {
        let Some(b) = bound(max) else { continue };
        if *c >= 30 && shapes.len() >= 10 && b.iter().product::<u64>() <= 100 {
            out.push((p.clone(), "*".to_string(), s.clone(), b));
        }
    }
    let wild: HashSet<(String, String)> = out.iter().map(|a| (a.0.clone(), a.2.clone())).collect();
    for ((p, tm, s), c) in tri {
        let (n, _, max) = &pair[&(p.clone(), s.clone())];
        let Some(b) = bound(max) else { continue };
        if c >= 5 && *n >= 5 && !wild.contains(&(p.clone(), s.clone())) && b.len() <= 2 && b.iter().product::<u64>() <= 100_000 && !(p.is_empty() && s.is_empty()) {
            out.push((p, tm, s, b));
        }
    }
    out.sort();
    out
}

/// Every name `prefix` + `inner` + `suffix` makes, each `%d` or `%0Nd` (and `%%`) of the prefix and suffix
/// filled with every value below its bound.
pub fn affix(prefix: &str, inner: &str, suffix: &str, bounds: &[u64], mut f: impl FnMut(&str)) {
    use std::fmt::Write;
    // literal parts and the widths of the conversions between them
    let (mut parts, mut widths) = (vec![String::new()], Vec::new());
    let mut it = prefix.chars().chain(std::iter::once('\0')).chain(suffix.chars()).peekable();
    while let Some(c) = it.next() {
        match c {
            '\0' => parts.last_mut().unwrap().push_str(inner),
            '%' if it.peek() == Some(&'%') => { it.next(); parts.last_mut().unwrap().push('%') }
            '%' => {
                let mut w = String::new();
                while let Some(&d) = it.peek().filter(|d| d.is_ascii_digit()) { w.push(d); it.next(); }
                if it.next() != Some('d') {
                    return;
                }
                widths.push(w.trim_start_matches('0').parse::<usize>().unwrap_or(0));
                parts.push(String::new());
            }
            c => parts.last_mut().unwrap().push(c),
        }
    }
    if widths.len() != bounds.len() {
        return;
    }
    let mut vals = vec![0u64; widths.len()];
    let mut buf = String::new();
    loop {
        buf.clear();
        for (i, p) in parts.iter().enumerate() {
            buf.push_str(p);
            if let Some(&w) = widths.get(i) {
                let _ = write!(buf, "{:0w$}", vals[i]);
            }
        }
        f(&buf);
        let mut i = vals.len();
        loop {
            if i == 0 { return }
            i -= 1;
            vals[i] += 1;
            if vals[i] < bounds[i] { break }
            vals[i] = 0;
        }
    }
}

impl Names {
    /// The user's vicerpf data folder: where the default list and the plugins are.
    pub fn data_dir() -> Option<PathBuf> {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share")))?;
        Some(base.join("vicerpf"))
    }

    /// The default list: `VICERPF_NAMES`, else `names.txt` in the user's vicerpf data folder.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("VICERPF_NAMES") {
            return Some(p.into());
        }
        Some(Self::data_dir()?.join("names.txt"))
    }

    /// The list at `path`; empty when there is none yet.
    pub fn load(path: Option<PathBuf>) -> Result<Names> {
        let mut n = Names { path: path.clone(), ..Names::default() };
        let Some(p) = path else { return Ok(n) };
        let text = match std::fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(n),
            Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
        };
        for line in text.lines() {
            n.add(line.trim());
        }
        Ok(n)
    }

    pub fn add(&mut self, name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        self.by_hash.insert(name64(name), name.to_ascii_lowercase()).is_none()
    }

    /// `add`, keeping `how` the name was found when the list has no way for it yet.
    pub fn add_how(&mut self, name: &str, how: &str) -> bool {
        let new = self.add(name);
        if !name.is_empty() {
            self.how.entry(name64(name)).or_insert_with(|| how.to_string());
        }
        new
    }

    pub fn how(&self, hash: u64) -> Option<&str> {
        self.how.get(&hash).map(String::as_str)
    }

    /// Writes `name<TAB>how` for every name whose way is known, sorted by name (gzip when `path` ends in
    /// .gz); `fix` may rewrite a way first (a file found by its place in the package, written as its
    /// path). Returns how many.
    pub fn save_how(&self, path: &Path, fix: impl Fn(&str) -> String) -> Result<usize> {
        let mut all: Vec<(&str, String)> = self.how.iter().filter_map(|(h, w)| Some((self.get(*h)?, fix(w)))).collect();
        all.sort_unstable();
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let text: String = std::iter::once(HOW_HEADER.to_string()).chain(all.iter().map(|(n, w)| format!("{n}\t{w}\n"))).collect();
        let bytes = if path.extension().is_some_and(|x| x == "gz") {
            use std::io::Write;
            let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
            z.write_all(text.as_bytes())?;
            z.finish()?
        } else {
            text.into_bytes()
        };
        std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))?;
        Ok(all.len())
    }

    pub fn get(&self, hash: u64) -> Option<&str> {
        self.by_hash.get(&hash).map(String::as_str)
    }

    pub fn all(&self) -> impl Iterator<Item = &str> {
        self.by_hash.values().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.by_hash.len()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let mut all: Vec<&str> = self.by_hash.values().map(String::as_str).collect();
        all.sort_unstable();
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut text = all.join("\n");
        text.push('\n');
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
    }
}

fn path_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'/' | b'\\' | b':' | b' ' | b'@' | b'&' | b'+' | b'#' | b'%' | b'$')
}

/// The strings in `data` that could be names: runs of path characters 2 to 255 long, as ASCII and as
/// UTF-16LE (4 or more characters).
pub fn tokens(data: &[u8], mut f: impl FnMut(&str)) {
    let mut start = None;
    for i in 0..=data.len() {
        match (i < data.len() && path_char(data[i]), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if (2..256).contains(&(i - s)) {
                    f(std::str::from_utf8(&data[s..i]).unwrap());
                }
                start = None;
            }
            _ => {}
        }
    }
    let mut run = String::new();
    for pair in data.chunks(2).chain(std::iter::once(&[1u8, 1][..])) {
        if pair.len() == 2 && pair[1] == 0 && path_char(pair[0]) {
            run.push(pair[0] as char);
        } else {
            if (4..256).contains(&run.len()) {
                f(&run);
            }
            run.clear();
        }
    }
}

/// The names a string found in a file may stand for: the path without its mount prefix
/// (`platform:/`), its parts, and each without its extension.
pub fn variants(token: &str, mut f: impl FnMut(&str)) {
    let t = token.trim_matches(|c: char| c == ' ' || c == '.').replace('\\', "/").to_ascii_lowercase();
    let t = t.trim_start_matches('/');
    let rel = t.split_once(":/").map_or(t, |(_, r)| r).trim_start_matches('/');
    let mut emit = |s: &str| {
        if !s.is_empty() {
            f(s);
            if let Some((stem, _)) = s.rsplit_once('.') {
                if !stem.is_empty() {
                    f(stem);
                }
            }
        }
    };
    emit(t);
    if rel != t {
        emit(rel);
    }
    // every suffix of the path: a/b/c, b/c, c (archives nested in others name their files relative to themselves)
    let mut rest = rel;
    while let Some((_, r)) = rest.split_once('/') {
        emit(r);
        rest = r;
    }
    // words separated by spaces, for strings that list several names
    if rel.contains(' ') {
        for w in rel.split(' ') {
            emit(w);
        }
    }
}

/// The starts and ends of `names`, cut before each `_`, `/` or `@`, that each occur in at least `min`
/// names: map tiles and placements share their parts (`n07_w13_005` + `_slod_children3`), so a start
/// joined to an end is a candidate name.
pub fn parts<'a>(names: impl Iterator<Item = &'a str>, min: usize) -> (Vec<String>, Vec<String>) {
    let (mut starts, mut ends) = (HashMap::<&str, usize>::new(), HashMap::<&str, usize>::new());
    for n in names {
        for (i, _) in n.match_indices(['_', '/', '@']).filter(|&(i, _)| i > 0) {
            *starts.entry(&n[..i]).or_default() += 1;
            *ends.entry(&n[i..]).or_default() += 1;
        }
    }
    let keep = |m: HashMap<&str, usize>| m.into_iter().filter(|&(_, c)| c >= min).map(|(s, _)| s.to_string()).collect();
    (keep(starts), keep(ends))
}

/// The wrappings names put around other names: for each name, the longest part of it (cut at `_`, `@`,
/// `+` or `-`, four bytes or more) that is itself a name gives a (before, after) pair; the `max` most
/// common pairs seen in at least `min` names. Cloth and collision data, levels of detail and the like
/// are named after their model (`clothsim_<model>_cloth001`), so a pair around any name is a candidate.
pub fn wraps<'a>(names: impl Iterator<Item = &'a str> + Clone, min: usize, max: usize) -> Vec<(String, String)> {
    let set: HashSet<&str> = names.clone().collect();
    let mut pairs = HashMap::<(&str, &str), usize>::new();
    for n in names {
        let cuts: Vec<usize> = n.match_indices(['_', '@', '+', '-']).map(|(i, _)| i).collect();
        let mut best: Option<(usize, usize)> = None;
        for i in std::iter::once(0).chain(cuts.iter().map(|c| c + 1)) {
            for j in cuts.iter().copied().chain(std::iter::once(n.len())).filter(|&j| j >= i + 4) {
                if (i, j) != (0, n.len()) && best.is_none_or(|(a, b)| j - i > b - a) && set.contains(&n[i..j]) {
                    best = Some((i, j));
                }
            }
        }
        if let Some((i, j)) = best {
            *pairs.entry((&n[..i], &n[j..])).or_default() += 1;
        }
    }
    let mut v: Vec<_> = pairs.into_iter().filter(|&(_, c)| c >= min).collect();
    v.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.into_iter().take(max).map(|((a, b), _)| (a.to_string(), b.to_string())).collect()
}

/// The runs of digits in `name`, as byte ranges.
pub fn digit_runs(name: &str) -> Vec<(usize, usize)> {
    let b = name.as_bytes();
    let mut v = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let s = i;
            while i < b.len() && b[i].is_ascii_digit() { i += 1 }
            v.push((s, i));
        } else {
            i += 1;
        }
    }
    v
}

/// `name` with the digit runs `which` replaced by a placeholder (and their width when zero-padded): names
/// with the same template expand to the same candidates.
pub fn template(name: &str, runs: &[(usize, usize)], which: &[usize]) -> String {
    let mark = char::from(1u8);
    let mut t = String::new();
    let mut at = 0;
    for &k in which {
        let (s, e) = runs[k];
        t.push_str(&name[at..s]);
        let pad = if e - s > 1 && name.as_bytes()[s] == b'0' { e - s } else { 0 };
        t.push(mark);
        t.push_str(&pad.to_string());
        t.push(mark);
        at = e;
    }
    t.push_str(&name[at..]);
    t
}

/// Names that differ from `name` in the digit runs `which` (one or two): each takes every value up to a
/// bound, at the same width when zero-padded.
pub fn expand(name: &str, runs: &[(usize, usize)], which: &[usize], mut f: impl FnMut(&str)) {
    // 0..10^w for short runs; within 1000 of the value seen for long ones; grids up to 1000 x 1000
    let cap = if which.len() == 1 { 10_000 } else { 1000 };
    let range = |(s, e): (usize, usize)| -> (u64, u64, usize) {
        let w = e - s;
        let v: u64 = name[s..e].parse().unwrap_or(0);
        let (lo, hi) = if w <= 3 { (0, 10u64.pow(w as u32)) } else { (v.saturating_sub(1000), v + 1000) };
        (lo, hi.min(lo + cap), if w > 1 && name.as_bytes()[s] == b'0' { w } else { 0 })
    };
    let ranges: Vec<_> = which.iter().map(|&k| range(runs[k])).collect();
    let mut vals: Vec<u64> = ranges.iter().map(|r| r.0).collect();
    let mut buf = String::new();
    loop {
        use std::fmt::Write;
        buf.clear();
        let mut at = 0;
        for (i, &k) in which.iter().enumerate() {
            buf.push_str(&name[at..runs[k].0]);
            let _ = write!(buf, "{:0w$}", vals[i], w = ranges[i].2);
            at = runs[k].1;
        }
        buf.push_str(&name[at..]);
        f(&buf);
        // next combination
        let mut i = vals.len();
        loop {
            if i == 0 { return }
            i -= 1;
            vals[i] += 1;
            if vals[i] < ranges[i].1 { break }
            vals[i] = ranges[i].0;
        }
    }
}

/// Names that differ from `name` in its digit run `k` where `expand` stops: an unpadded run of up to
/// three digits takes every value below 1000 (`tw5_14_instances_9` gives `_12`), and an unpadded run of
/// two to four digits also every smaller value zero-padded to its width (`tw5_10` gives `tw5_07`).
pub fn widen(name: &str, runs: &[(usize, usize)], k: usize, mut f: impl FnMut(&str)) {
    use std::fmt::Write;
    let (s, e) = runs[k];
    let w = e - s;
    if w > 1 && name.as_bytes()[s] == b'0' {
        return;
    }
    let mut buf = String::new();
    let mut put = |v: u32, pad: usize| {
        buf.clear();
        buf.push_str(&name[..s]);
        let _ = write!(buf, "{v:0pad$}");
        buf.push_str(&name[e..]);
        f(&buf);
    };
    if w <= 3 {
        (10u32.pow(w as u32)..1000).for_each(|v| put(v, 0));
    }
    if (2..=4).contains(&w) {
        (0..10u32.pow(w as u32 - 1)).for_each(|v| put(v, w));
    }
}

/// The places of `name` that hold a single letter between non-letters (`e` of `gfa_e17`, `b` of `01b`).
pub fn letter_slots(name: &str) -> Vec<usize> {
    let b = name.as_bytes();
    let alpha = |j: usize| b.get(j).is_some_and(u8::is_ascii_lowercase);
    (0..b.len()).filter(|&i| alpha(i) && !(i > 0 && alpha(i - 1)) && !alpha(i + 1)).collect()
}

/// `name` with the letter at `i` (a place of `letter_slots`) changed to each of a to z.
pub fn letters(name: &str, i: usize, mut f: impl FnMut(&str)) {
    let mut c = name.as_bytes().to_vec();
    for l in b'a'..=b'z' {
        c[i] = l;
        f(std::str::from_utf8(&c).unwrap());
    }
}

/// Every name `name` gives with its digit run `k` replaced by each number below 100,000 (below 10^w at
/// the same width when zero-padded): for series, names that share a template many times
/// (`core_5708`: core_0 to core_16383 in a gesture archive), whose numbers go well past the ones seen.
pub fn expand_series(name: &str, runs: &[(usize, usize)], k: usize, mut f: impl FnMut(&str)) {
    use std::fmt::Write;
    let (s, e) = runs[k];
    let w = e - s;
    let padded = w > 1 && name.as_bytes()[s] == b'0';
    let hi = if padded { 10u64.pow(w.min(5) as u32) } else { 100_000 };
    let mut buf = String::new();
    for v in 0..hi {
        buf.clear();
        buf.push_str(&name[..s]);
        let _ = if padded { write!(buf, "{v:0w$}") } else { write!(buf, "{v}") };
        buf.push_str(&name[e..]);
        f(&buf);
    }
}

/// Naming conventions seen in the archives whose names appear nowhere as strings (checked against the
/// 1.0.2.1 entries); expanded like the format strings found in the game's files.
pub const PATTERNS: &[&str] = &["navmesh[%d][%d]", "coverregion[%d][%d]"];

/// Every name a printf-style format string with one or two integer conversions (`%d`, `%i`, `%u`, `%02d`)
/// and nothing else can produce, numbers up to 10000 (one) or 1000 x 1000 (two). Other formats give none.
pub fn format_names(fmt: &str, mut f: impl FnMut(&str)) {
    // split into literal parts and conversion widths
    let mut parts = vec![String::new()];
    let mut widths = Vec::new();
    let mut it = fmt.chars().peekable();
    while let Some(c) = it.next() {
        if c != '%' {
            parts.last_mut().unwrap().push(c);
            continue;
        }
        let mut spec = String::new();
        while let Some(&d) = it.peek() {
            if d.is_ascii_digit() { spec.push(d); it.next(); } else { break }
        }
        match it.next() {
            Some('d' | 'i' | 'u') => {
                let w = spec.trim_start_matches('0').parse::<usize>().unwrap_or(0);
                if w > 8 {
                    return;
                }
                widths.push(w);
                parts.push(String::new());
            }
            Some('%') if spec.is_empty() => parts.last_mut().unwrap().push('%'),
            _ => return,
        }
    }
    let n = match widths.len() { 1 => 10_000, 2 => 1000, _ => return };
    let mut vals = vec![0usize; widths.len()];
    let mut buf = String::new();
    loop {
        use std::fmt::Write;
        buf.clear();
        for (i, p) in parts.iter().enumerate() {
            buf.push_str(p);
            if let Some(&w) = widths.get(i) {
                let _ = write!(buf, "{:0w$}", vals[i]);
            }
        }
        f(&buf);
        let mut i = vals.len();
        loop {
            if i == 0 { return }
            i -= 1;
            vals[i] += 1;
            if vals[i] < n { break }
            vals[i] = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parts_seen_often_enough_are_kept() {
        let names = ["n01_w02_slod", "n01_w02_lod", "n03_w04_slod"];
        let (mut s, mut e) = super::parts(names.into_iter(), 2);
        s.sort();
        e.sort();
        assert_eq!(s, ["n01", "n01_w02"]);
        assert_eq!(e, ["_slod"]);
    }

    #[test]
    fn numbers_widen_and_letters_change() {
        let mut v = Vec::new();
        widen("tw5_14_instances_9", &digit_runs("tw5_14_instances_9"), 2, |s| v.push(s.to_string()));
        assert!(v.contains(&"tw5_14_instances_12".to_string()) && v.len() == 990, "{}", v.len());
        v.clear();
        widen("tw5_10", &digit_runs("tw5_10"), 1, |s| v.push(s.to_string()));
        assert!(v.contains(&"tw5_07".to_string()) && v.contains(&"tw5_999".to_string()) && !v.contains(&"tw5_7".to_string()));
        v.clear();
        widen("x_05", &digit_runs("x_05"), 0, |s| v.push(s.to_string()));
        assert!(v.is_empty());
        assert_eq!(letter_slots("int_con_1_gfa_e17_01b"), [14, 20]);
        let mut l = Vec::new();
        letters("a_01b", 4, |s| l.push(s.to_string()));
        assert_eq!((l.len(), l[0].as_str(), l[25].as_str()), (26, "a_01a", "a_01z"));
    }

    #[test]
    fn data_names_are_found_by_their_joaat() {
        let want = "a01_b02_hd_3_25_37";
        let mut v = Vec::new();
        data_names("a01_b02", &["lod".into(), "hd".into()], &[25, 37], crate::hash::joaat(want), |s| v.push(s.to_string()));
        assert!(v.contains(&want.to_string()), "{v:?}");
        assert_eq!(s_format("%s_lod_%03i"), Some(("".into(), "_lod_%03d".into(), vec![100])));
        assert_eq!(s_format("x%s%s"), None);
        assert_eq!(s_format("%s.%f"), None);
    }

    #[test]
    fn data_names2_take_words_and_near_numbers() {
        let pool: Vec<String> = ["alpha", "beta", "gamma"].map(String::from).to_vec();
        for want in ["a01_beta_gamma_alpha_7", "a01_gamma_12_30_47", "a01_alpha_beta"] {
            let mut v = Vec::new();
            data_names2("a01", &pool, 25, 40, crate::hash::joaat(want), |s| v.push(s.to_string()));
            assert!(v.contains(&want.to_string()), "{want}: {v:?}");
        }
    }

    #[test]
    fn hair_scene_and_scripted_names() {
        let mut v = HashSet::new();
        hair_parts("hairbun_mr1_034", |s| { v.insert(s.to_string()); });
        assert!(v.contains("hairbun_mr1_034_top_filler_lod3") && v.contains("hairbun_mr1_034_base"));
        scenes("beachchair@lying", &["cellphone".into()], |s| { v.insert(s.to_string()); });
        assert!(v.contains("scenario@beachchair@lying@male@average@coreanimscene") && v.contains("scenario@beachchair@lying@cellphone@coreanimscene"));
        scripted("scripted@activities@pool@acpo@ig2_idles", |s| { v.insert(s.to_string()); });
        assert!(v.contains("scripted@activities@pool@acpo@ig2_idles@ig2_idles") && v.contains("scripted@activities@pool@acpo@ig2_idles@ig2_idles_p3"));
    }

    #[test]
    fn lod_rules_make_their_names() {
        let levels = lod_words(["a01_hd", "b02_slod2_x", "c_lod", "slodx"].into_iter());
        assert_eq!(levels, ["hd", "lod", "slod2"]);
        let want = "a01_b02_part_lod_3_95_140";
        let mut v = Vec::new();
        lod_ranges("a01_b02", &["part".into()], &levels, 100, 137, crate::hash::joaat(want), |s| v.push(s.to_string()));
        assert_eq!(v, [want]);
        let mut w = Vec::new();
        lod_children("a01_b02_003", &levels, |s| w.push(s.to_string()));
        assert!(w.contains(&"a01_b02_003_slod2_children7".to_string()) && w.contains(&"a01_b02_003_waterveg_slod2_children".to_string()));
    }

    #[test]
    fn affixes_fill_their_numbers() {
        let mut v = Vec::new();
        affix("", "a01_b02", "_%03d_part%d", &[2, 3], |s| v.push(s.to_string()));
        assert_eq!(v, ["a01_b02_000_part0", "a01_b02_000_part1", "a01_b02_000_part2", "a01_b02_001_part0", "a01_b02_001_part1", "a01_b02_001_part2"]);
        v.clear();
        affix("x@", "a01_b02_6", "", &[], |s| v.push(s.to_string()));
        assert_eq!(v, ["x@a01_b02_6"]);
        assert_eq!(shape("a01_b02_part"), "a#_b#_part");
        let mut known: Vec<String> = (1..=5).flat_map(|t| ["a01_b0", "c02_d0"].map(|g| format!("{g}{t}"))).collect();
        known.extend((1..=5).flat_map(|t| (0..3).map(move |k| format!("a01_b0{t}_00{k}_part{k}"))));
        let learned = learn_affixes(known.iter().map(String::as_str));
        assert!(learned.contains(&(String::new(), "a#_b#".to_string(), "_%03d_part%d".to_string(), vec![10, 10])), "{learned:?}");
    }

    #[test]
    fn ways_are_kept_for_new_names_only() {
        let mut n = Names::default();
        assert!(n.add_how("Tw5_14", "a.rpf/b.zmt"));
        assert!(!n.add_how("tw5_14", "number"));
        assert_eq!(n.how(name64("tw5_14")), Some("a.rpf/b.zmt"));
        let p = std::env::temp_dir().join(format!("vicerpf-how-{}.tsv", std::process::id()));
        assert_eq!(n.save_how(&p, |w| w.to_uppercase()).unwrap(), 1);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), format!("{HOW_HEADER}tw5_14\tA.RPF/B.ZMT\n"));
        std::fs::remove_file(p).unwrap();
        let gz = std::env::temp_dir().join(format!("vicerpf-how-{}.tsv.gz", std::process::id()));
        n.save_how(&gz, str::to_string).unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&std::fs::read(&gz).unwrap()[..]), &mut text).unwrap();
        assert_eq!(text, format!("{HOW_HEADER}tw5_14\ta.rpf/b.zmt\n"));
        std::fs::remove_file(gz).unwrap();
    }

    #[test]
    fn format_strings_expand() {
        let mut v = Vec::new();
        format_names("block%02d_%i", |s| v.push(s.to_string()));
        assert_eq!((v.len(), v[1].as_str(), v[1001].as_str()), (1_000_000, "block00_1", "block01_1"));
        let mut none = 0;
        format_names("a%sb%d", |_| none += 1);
        format_names("plain", |_| none += 1);
        assert_eq!(none, 0);
    }

    #[test]
    fn numbers_expand_singly_and_in_pairs() {
        let n = "navmesh[120][7]";
        let r = digit_runs(n);
        let mut v = std::collections::HashSet::new();
        expand(n, &r, &[0, 1], |s| { v.insert(s.to_string()); });
        assert!(v.contains("navmesh[999][0]") && v.contains("navmesh[4][7]") && v.len() == 1000 * 10);
        assert_eq!(template(n, &r, &[0]), template("navmesh[40][7]", &digit_runs("navmesh[40][7]"), &[0]));
        let mut w = std::collections::HashSet::new();
        expand("tw2_05", &digit_runs("tw2_05"), &[1], |s| { w.insert(s.to_string()); });
        assert!(w.contains("tw2_17") && !w.contains("tw2_5") && !w.contains("tw7_05"));
    }

    use super::*;

    #[test]
    fn variants_cover_mounts_suffixes_and_extensions() {
        let mut v = Vec::new();
        variants("platform:/Data/UI/gps.meta", |s| v.push(s.to_string()));
        for want in ["data/ui/gps.meta", "data/ui/gps", "ui/gps", "gps.meta", "gps"] {
            assert!(v.iter().any(|s| s == want), "{want} missing from {v:?}");
        }
        let mut t = Vec::new();
        tokens(b"\x00\x01common:/data/version.txt\x00ab\x00x\x00", |s| t.push(s.to_string()));
        assert_eq!(t, ["common:/data/version.txt", "ab"]);
        let mut u = Vec::new();
        tokens(b"\x01\x00g\x00p\x00s\x00.\x00x\x00\x00\x00", |s| u.push(s.to_string()));
        assert!(u.contains(&"gps.x".to_string()), "{u:?}");
    }

    #[test]
    fn names_round_trip_through_a_file() {
        let dir = std::env::temp_dir().join(format!("vicerpf-names-{}", std::process::id()));
        let p = dir.join("names.txt");
        let mut n = Names::default();
        assert!(n.add("Data/Version.txt"));
        assert!(!n.add("data/version.txt"));
        n.save(&p).unwrap();
        let m = Names::load(Some(p)).unwrap();
        assert_eq!(m.get(0xb251_91f9_e85d_fda4), Some("data/version.txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod wrap_tests {
    #[test]
    fn wrappings_are_learned_around_whole_names() {
        let names = ["van_01", "car_02", "clothsim_van_01_cloth001", "clothsim_car_02_cloth001", "car_02_lod", "loner"];
        let w = super::wraps(names.iter().copied(), 2, 10);
        assert_eq!(w, [("clothsim_".to_string(), "_cloth001".to_string())]);
    }
}
