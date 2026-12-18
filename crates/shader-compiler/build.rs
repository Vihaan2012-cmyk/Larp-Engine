use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::PathBuf;
use std::{env, fs};

use roxmltree::{Document, Node};

const SPEC_DIR: &str = "../../third_party/amd-isa";
const RDNA2: &str = "amdgpu_isa_rdna2.xml";
const RDNA1: &str = "amdgpu_isa_rdna1.xml";

/// The Xbox GPU keeps RDNA1's multiply-add family, so these opcodes take RDNA1's meaning.
const RDNA1_WINS: &[(&str, u32)] = &[("Vop2", 6), ("Vop3", 262), ("Vop3", 320)];

const FAMILIES: &[(&str, &str)] = &[
    ("ENC_SOP1", "Sop1"),
    ("ENC_SOPC", "Sopc"),
    ("ENC_SOPP", "Sopp"),
    ("ENC_SOPK", "Sopk"),
    ("SOPK_INST_LITERAL", "Sopk"),
    ("ENC_SOP2", "Sop2"),
    ("ENC_SMEM", "Smem"),
    ("ENC_VOP1", "Vop1"),
    ("ENC_VOPC", "Vopc"),
    ("ENC_VOP2", "Vop2"),
    ("VOP2_INST_LITERAL", "Vop2"),
    ("ENC_VINTRP", "Vintrp"),
    ("ENC_VOP3", "Vop3"),
    ("VOP3_SDST_ENC", "Vop3"),
    ("ENC_VOP3P", "Vop3p"),
    ("ENC_DS", "Ds"),
    ("ENC_MUBUF", "Mubuf"),
    ("ENC_MTBUF", "Mtbuf"),
    ("ENC_MIMG", "Mimg"),
    ("ENC_EXP", "Exp"),
    ("ENC_FLAT", "Flat"),
    ("ENC_FLAT_GLBL", "Global"),
    ("ENC_FLAT_SCRATCH", "Scratch"),
];

struct Encoding {
    name: String,
    bits: u32,
    ident: u128,
    fields: Vec<(String, Vec<(u32, u32)>)>,
}

struct Operand {
    field: Option<Vec<(u32, u32)>>,
    field_name: String,
    kind: String,
    format: String,
    bits: u32,
    output: bool,
    implicit: bool,
}

struct Row {
    family: &'static str,
    opcode: u32,
    dwords: u32,
    operands: Vec<Operand>,
}

struct Instruction {
    name: String,
    group: String,
    flags: u8,
    rows: Vec<Row>,
}

struct Spec {
    encodings: Vec<Encoding>,
    instructions: Vec<Instruction>,
}

fn main() {
    let dir = PathBuf::from(SPEC_DIR);
    println!("cargo:rerun-if-changed={}", dir.join(RDNA2).display());
    println!("cargo:rerun-if-changed={}", dir.join(RDNA1).display());

    let rdna2 = parse(&fs::read_to_string(dir.join(RDNA2)).expect("read rdna2 spec"));
    let rdna1 = parse(&fs::read_to_string(dir.join(RDNA1)).expect("read rdna1 spec"));
    let table = merge(rdna2.instructions, rdna1.instructions);

    let mut out = String::new();
    emit_enums(&mut out, &table);
    emit_family_match(&mut out, &rdna2.encodings);
    emit_instructions(&mut out, &table);
    emit_layouts(&mut out, &rdna2.encodings);

    let path = PathBuf::from(env::var("OUT_DIR").unwrap()).join("spec.rs");
    fs::write(path, out).expect("write spec.rs");
}

fn parse(xml: &str) -> Spec {
    let doc = Document::parse(xml).expect("parse spec");
    let encodings: Vec<Encoding> = doc.descendants().filter(|n| n.has_tag_name("Encoding")).map(parse_encoding).collect();
    let instructions = doc
        .descendants()
        .filter(|n| n.has_tag_name("Instruction"))
        .map(|n| parse_instruction(n, &encodings))
        .collect();
    Spec { encodings, instructions }
}

fn parse_encoding(node: Node) -> Encoding {
    let ident = child(node, "EncodingIdentifiers")
        .and_then(|n| child(n, "EncodingIdentifier"))
        .map(|n| u128::from_str_radix(n.text().unwrap().trim(), 2).unwrap())
        .unwrap_or(0);
    let fields = node
        .descendants()
        .filter(|n| n.has_tag_name("Field"))
        .filter_map(|f| {
            let name = text(f, "FieldName");
            let ranges = f
                .descendants()
                .filter(|n| n.has_tag_name("Range"))
                .map(|r| (number(r, "BitOffset"), number(r, "BitCount")))
                .collect();
            (!name.is_empty()).then_some((name, ranges))
        })
        .collect();
    Encoding { name: text(node, "EncodingName"), bits: number(node, "BitCount"), ident, fields }
}

fn parse_instruction(node: Node, encodings: &[Encoding]) -> Instruction {
    let flag_names = ["IsBranch", "IsConditionalBranch", "IsIndirectBranch", "IsProgramTerminator", "IsImmediatelyExecuted"];
    let flags_node = child(node, "InstructionFlags").unwrap();
    let flags = flag_names
        .iter()
        .enumerate()
        .filter(|(_, f)| text(flags_node, f) == "TRUE")
        .fold(0u8, |acc, (i, _)| acc | 1 << i);
    let group = child(node, "FunctionalGroup").map(|g| text(g, "Name")).unwrap_or_default();

    let rows = node
        .descendants()
        .filter(|n| n.has_tag_name("InstructionEncoding"))
        .filter(|e| text(*e, "EncodingCondition") == "default")
        .filter_map(|e| {
            let enc_name = text(e, "EncodingName");
            let family = FAMILIES.iter().find(|(n, _)| *n == enc_name)?.1;
            let enc = encodings.iter().find(|x| x.name == enc_name)?;
            let operands = e.descendants().filter(|n| n.has_tag_name("Operand")).map(|o| parse_operand(o, enc)).collect();
            Some(Row { family, opcode: number(e, "Opcode"), dwords: enc.bits / 32, operands })
        })
        .collect();

    Instruction { name: text(node, "InstructionName").to_lowercase(), group, flags, rows }
}

fn parse_operand(node: Node, enc: &Encoding) -> Operand {
    let field_name = text(node, "FieldName");
    let field = enc.fields.iter().find(|(n, _)| *n == field_name).map(|(_, r)| r.clone());
    Operand {
        field,
        field_name,
        kind: text(node, "OperandType"),
        format: text(node, "DataFormatName"),
        bits: number(node, "OperandSize"),
        output: node.attribute("Output") == Some("true"),
        implicit: node.attribute("IsImplicit") == Some("true"),
    }
}

const LEGACY: u8 = 1 << 5;

fn merge(rdna2: Vec<Instruction>, rdna1: Vec<Instruction>) -> Vec<Instruction> {
    let key = |r: &Row| (r.family, r.opcode);
    let rdna1_wins = |r: &Row| RDNA1_WINS.contains(&key(r));
    let present: BTreeSet<(&str, u32)> = rdna2.iter().flat_map(|i| i.rows.iter().map(key)).collect();

    let mut table: Vec<Instruction> = rdna2
        .into_iter()
        .map(|mut i| {
            i.rows.retain(|r| !rdna1_wins(r));
            i
        })
        .collect();
    for mut ins in rdna1 {
        ins.rows.retain(|r| rdna1_wins(r) || !present.contains(&key(r)));
        ins.flags |= LEGACY;
        table.push(ins);
    }
    table.retain(|i| !i.rows.is_empty());
    table
}

fn emit_enums(out: &mut String, table: &[Instruction]) {
    let mut families: Vec<&str> = FAMILIES.iter().map(|(_, f)| *f).collect();
    families.dedup();
    let rows = table.iter().flat_map(|i| &i.rows);
    let kinds = sorted(rows.clone().flat_map(|r| r.operands.iter().map(|o| camel(&o.kind, "OPR_"))));
    let formats = sorted(rows.flat_map(|r| r.operands.iter().map(|o| camel(&o.format, "FMT_"))));
    let groups = sorted(table.iter().map(|i| camel(&i.group, "")));

    emit_enum(out, "Family", &families);
    emit_enum(out, "OperandKind", &kinds);
    emit_enum(out, "DataFormat", &formats);
    emit_enum(out, "Group", &groups);
}

fn emit_enum(out: &mut String, name: &str, variants: &[impl AsRef<str>]) {
    writeln!(out, "#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]\npub enum {name} {{").unwrap();
    for v in variants {
        writeln!(out, "    {},", v.as_ref()).unwrap();
    }
    writeln!(out, "}}\n").unwrap();
}

fn emit_family_match(out: &mut String, encodings: &[Encoding]) {
    let mut rules: Vec<(u32, u32, &str)> = FAMILIES
        .iter()
        .filter(|(e, _)| e.starts_with("ENC_") && *e != "ENC_FLAT_GLBL" && *e != "ENC_FLAT_SCRATCH")
        .map(|(e, family)| {
            let enc = encodings.iter().find(|x| x.name == *e).expect("base encoding");
            let (_, ranges) = enc.fields.iter().find(|(n, _)| n == "ENCODING").expect("ENCODING field");
            let (at, len) = ranges[0];
            let mask = ((1u64 << len) - 1) as u32;
            ((mask << at), (field(enc.ident, ranges) << at), *family)
        })
        .collect();
    rules.sort_by_key(|(mask, _, _)| std::cmp::Reverse(mask.count_ones()));

    assert!(rules.iter().all(|(mask, _, _)| mask & !0xFF80_0000 == 0), "families decided by the top 9 bits");
    writeln!(out, "/// Encoding family by the top 9 bits of an instruction's first dword.").unwrap();
    writeln!(out, "pub static FAMILY_BY_TOP_BITS: [Option<Family>; 512] = [").unwrap();
    for top in 0u32..512 {
        let word = top << 23;
        match rules.iter().find(|(mask, value, _)| word & mask == *value) {
            Some((_, _, family)) => writeln!(out, "    Some(Family::{family}),").unwrap(),
            None => writeln!(out, "    None,").unwrap(),
        }
    }
    writeln!(out, "];\n").unwrap();
}

fn emit_instructions(out: &mut String, table: &[Instruction]) {
    writeln!(out, "pub static INSTRUCTIONS: [Instruction; {}] = [", table.len()).unwrap();
    for ins in table {
        let group = camel(&ins.group, "");
        writeln!(out, "    Instruction {{ name: {:?}, group: Group::{group}, flags: {} }},", ins.name, ins.flags).unwrap();
    }
    writeln!(out, "];\n").unwrap();

    let mut by_family: BTreeMap<&str, Vec<(u32, usize)>> = BTreeMap::new();
    let mut rows = String::new();
    let mut count = 0usize;
    for (index, ins) in table.iter().enumerate() {
        for row in &ins.rows {
            by_family.entry(row.family).or_default().push((row.opcode, count));
            write!(rows, "    Row {{ instruction: {index}, dwords: {}, control: Control::{}, operands: &[", row.dwords, control(ins)).unwrap();
            for op in &row.operands {
                write!(rows, "{}, ", operand_spec(op)).unwrap();
            }
            writeln!(rows, "] }},").unwrap();
            count += 1;
        }
    }
    writeln!(out, "pub static ROWS: [Row; {count}] = [\n{rows}];\n").unwrap();

    let mut lookup = String::from("pub fn opcode_rows(family: Family) -> &'static [u16] {\n    match family {\n");
    let mut families: Vec<&str> = FAMILIES.iter().map(|(_, f)| *f).collect();
    families.dedup();
    for family in families {
        let entries = by_family.remove(family).unwrap_or_default();
        let size = entries.iter().map(|(op, _)| op + 1).max().unwrap_or(0) as usize;
        let mut slots = vec![u16::MAX; size];
        for (op, row) in entries {
            assert_eq!(slots[op as usize], u16::MAX, "{family} opcode {op} twice");
            slots[op as usize] = row as u16;
        }
        let name = family.to_uppercase();
        writeln!(out, "static OPCODES_{name}: [u16; {size}] = {slots:?};").unwrap();
        writeln!(lookup, "        Family::{family} => &OPCODES_{name},").unwrap();
    }
    writeln!(out, "\n{lookup}    }}\n}}\n").unwrap();
}

fn control(ins: &Instruction) -> &'static str {
    const BRANCH: u8 = 1;
    const CONDITIONAL: u8 = 2;
    const END: u8 = 8;
    match ins.name.as_str() {
        "s_getpc_b64" => "GetPc",
        "s_mov_b32" => "Move",
        "s_add_u32" | "s_addc_u32" => "Add",
        "s_sub_u32" | "s_subb_u32" => "Sub",
        "s_setpc_b64" => "SetPc",
        "s_swappc_b64" => "SwapPc",
        "s_call_b64" => "Call",
        "s_trap" => "Plain",
        "s_rfe_b64" => "End",
        _ if ins.flags & END != 0 => "End",
        _ if ins.flags & CONDITIONAL != 0 => "Branch",
        _ if ins.flags & BRANCH != 0 => "Jump",
        _ => "Plain",
    }
}

fn operand_spec(op: &Operand) -> String {
    let field = op.field.as_ref().map_or("None".into(), |r| format!("Some({})", field_expr(r)));
    let scale = match op.field_name.as_str() {
        "SBASE" => 2,
        "SRSRC" | "SSAMP" => 4,
        _ => 1,
    };
    format!(
        "OperandSpec {{ field: {field}, kind: OperandKind::{}, format: DataFormat::{}, bits: {}, output: {}, implicit: {}, scale: {scale} }}",
        camel(&op.kind, "OPR_"),
        camel(&op.format, "FMT_"),
        op.bits,
        op.output,
        op.implicit,
    )
}

fn emit_layouts(out: &mut String, encodings: &[Encoding]) {
    writeln!(out, "pub mod layout {{").unwrap();
    let mut seen = Vec::new();
    for enc in encodings {
        let module = enc.name.to_lowercase();
        if seen.contains(&module) {
            continue;
        }
        seen.push(module.clone());
        writeln!(out, "    pub mod {module} {{\n        use crate::decoder::spec::Field;").unwrap();
        writeln!(out, "        pub const DWORDS: usize = {};", enc.bits / 32).unwrap();
        let mut names = Vec::new();
        for (name, ranges) in &enc.fields {
            if names.contains(name) {
                continue;
            }
            names.push(name.clone());
            writeln!(out, "        pub const {name}: Field = {};", field_expr(ranges)).unwrap();
        }
        writeln!(out, "    }}").unwrap();
    }
    writeln!(out, "}}").unwrap();
}

fn field_expr(ranges: &[(u32, u32)]) -> String {
    match ranges {
        [(at, len)] => format!("Field::one({at}, {len})"),
        [(at, len), (at2, len2)] => format!("Field::two({at}, {len}, {at2}, {len2})"),
        _ => panic!("field with {} ranges", ranges.len()),
    }
}

fn field(bits: u128, ranges: &[(u32, u32)]) -> u32 {
    let (at, len) = ranges[0];
    ((bits >> at) & ((1u128 << len) - 1)) as u32
}

fn camel(name: &str, prefix: &str) -> String {
    let name = name.strip_prefix(prefix).unwrap_or(name);
    if name.is_empty() {
        return "None".into();
    }
    name.split('_')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            let first = c.next().unwrap().to_ascii_uppercase();
            std::iter::once(first).chain(c.map(|x| x.to_ascii_lowercase())).collect::<String>()
        })
        .collect()
}

fn sorted(items: impl Iterator<Item = String>) -> Vec<String> {
    let mut v: Vec<String> = items.collect();
    v.sort();
    v.dedup();
    v
}

fn child<'a, 'i>(node: Node<'a, 'i>, tag: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.has_tag_name(tag))
}

fn text(node: Node, tag: &str) -> String {
    child(node, tag).and_then(|n| n.text()).map(|t| t.trim().to_string()).unwrap_or_default()
}

fn number(node: Node, tag: &str) -> u32 {
    text(node, tag).parse().unwrap_or_else(|_| panic!("{tag} is not a number"))
}
