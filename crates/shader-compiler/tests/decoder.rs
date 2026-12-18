use shader_compiler::decoder::{Program, Value};

fn one(words: &[u32]) -> (String, u8, Vec<Value>) {
    let program = Program::decode(words, false).expect("decodes");
    let inst = &program.insts[0];
    let values = program.operands(inst).iter().map(|o| o.value).collect();
    (program.listing().next().unwrap().to_string(), inst.dwords, values)
}

#[test]
fn nop_marker_carries_a_literal() {
    let (text, dwords, _) = one(&[0xd58083e7, 0x03ffbfb9, 0x10866e4d, 0xbf810000]);
    assert_eq!((text.as_str(), dwords), ("v_nop_e64", 3));
}

#[test]
fn fmaak_constant_is_part_of_the_instruction() {
    let (text, dwords, _) = one(&[0x5a4c4926, 0x3db4962e, 0xbf810000]);
    assert_eq!((text.as_str(), dwords), ("v_fmaak_f32_e32 v38, v38, v36, 0x3db4962e", 2));
}

#[test]
fn fmaak_literal_source_shares_the_constant() {
    let (_, dwords, values) = one(&[0x5a4444ff, 0x457ff800, 0xbf810000]);
    assert_eq!(dwords, 2);
    assert!(values.contains(&Value::Literal(0x457ff800)));
}

#[test]
fn data_after_endpgm_is_not_decoded() {
    let program = Program::decode(&[0xbf810000, 0x00000020, 0x3e633333], false).expect("decodes");
    assert_eq!(program.insts.len(), 1);
}
