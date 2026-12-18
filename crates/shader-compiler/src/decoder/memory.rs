use super::operand::Operands;
use super::spec::layout::{enc_flat_glbl as flat, enc_mtbuf as mtbuf, enc_mubuf as mubuf};
use super::spec::{Family, Field};

const SADDR_OFF: [u32; 2] = [0x7D, 0x7F];

pub fn shape_buffer(operands: &mut Operands, family: Family, words: &[u32]) {
    let (idxen, offen, tfe, vaddr, vdata) = match family {
        Family::Mtbuf => (mtbuf::IDXEN, mtbuf::OFFEN, mtbuf::TFE, mtbuf::VADDR, mtbuf::VDATA),
        _ => (mubuf::IDXEN, mubuf::OFFEN, mubuf::TFE, mubuf::VADDR, mubuf::VDATA),
    };
    let addresses = (idxen.get(words) + offen.get(words)) as u8;
    let tfe = tfe.get(words) as u8;

    for op in operands.as_mut_slice() {
        if op.field == Some(vaddr) {
            op.dwords = addresses;
        } else if op.field == Some(vdata) && op.output {
            op.dwords += tfe;
        }
    }
    if addresses == 0 {
        remove(operands, vaddr);
    }
}

pub fn shape_flat(operands: &mut Operands, family: Family, words: &[u32]) {
    let saddr_off = SADDR_OFF.contains(&flat::SADDR.get(words));
    match (family, saddr_off) {
        (Family::Global, true) => {
            remove(operands, flat::SADDR);
            set_dwords(operands, flat::ADDR, 2);
        }
        (Family::Global, false) => set_dwords(operands, flat::ADDR, 1),
        (Family::Scratch, true) => remove(operands, flat::SADDR),
        (Family::Scratch, false) => remove(operands, flat::ADDR),
        _ => {}
    }
}

fn set_dwords(operands: &mut Operands, field: Field, dwords: u8) {
    for op in operands.as_mut_slice() {
        if op.field == Some(field) {
            op.dwords = dwords;
        }
    }
}

fn remove(operands: &mut Operands, field: Field) {
    if let Some(i) = operands.as_slice().iter().position(|o| o.field == Some(field)) {
        operands.remove(i);
    }
}
