use shader_compiler::dxil::container::{self, Stage};
use shader_compiler::dxil::function::{BinOp, Builder, Pred};
use shader_compiler::dxil::module::Module;
use shader_compiler::dxil::psv::Psv;
use shader_compiler::dxil::{ops, write};

fn heap_store(flags: u64) -> Vec<u8> {
    build(flags, false)
}

fn build(flags: u64, helper: bool) -> Vec<u8> {
    let mut m = Module::new();
    let t = &mut m.types;
    let void = t.void();
    let i1 = t.i1();
    let i8 = t.i8();
    let i32 = t.i32();
    let i8p = t.pointer(i8, 0);
    let handle = t.named("dx.types.Handle", vec![i8p]);
    let props = t.named("dx.types.ResourceProperties", vec![i32, i32]);
    let resret = t.named("dx.types.ResRet.i32", vec![i32; 5]);
    let main_ty = t.function(void, vec![]);

    let thread_id = ops::declare(&mut m, ops::THREAD_ID, Some(i32), i32, vec![i32]);
    let from_heap = ops::declare(&mut m, ops::CREATE_HANDLE_FROM_HEAP, None, handle, vec![i32, i1, i1]);
    let wave_op = ops::declare(&mut m, ops::WAVE_ACTIVE_OP, Some(i32), i32, vec![i32, i8, i8]);
    let load = ops::declare(&mut m, ops::RAW_BUFFER_LOAD, Some(i32), resret, vec![handle, i32, i32, i8, i32]);
    let store = ops::declare(&mut m, ops::RAW_BUFFER_STORE, Some(i32), void, vec![handle, i32, i32, i32, i32, i32, i32, i8, i32]);
    let annotate = ops::declare(&mut m, ops::ANNOTATE_HANDLE, None, handle, vec![handle, props]);

    let c = |m: &mut Module, v| m.i32(v);
    let op_thread = c(&mut m, 93);
    let op_heap = c(&mut m, 218);
    let op_annotate = c(&mut m, 216);
    let op_wave = c(&mut m, 119);
    let op_load = c(&mut m, 139);
    let op_store = c(&mut m, 140);
    let zero = c(&mut m, 0);
    let one = c(&mut m, 1);
    let two = c(&mut m, 2);
    let four = c(&mut m, 4);
    let seven = c(&mut m, 7);
    let raw_uav = c(&mut m, 4107);
    let fals = m.i1(false);
    let sum = m.i8(0);
    let unsigned = m.i8(1);
    let mask = m.i8(1);
    let undef = m.undef(i32);
    let properties = m.aggregate(props, &[raw_uav, zero]);

    let helper_fn = helper.then(|| {
        let ty = m.types.function(i32, vec![i32]);
        let mut h = Builder::new(&mut m, ty);
        let e = h.new_block();
        h.start(e);
        let r = h.binary(BinOp::Shl, shader_compiler::dxil::module::Value::Arg(0), two);
        h.ret(Some(r));
        h.finish("helper")
    });
    let mut b = Builder::new(&mut m, main_ty);
    let blocks = [b.new_block(), b.new_block(), b.new_block()];
    b.start(blocks[0]);
    let x = b.call(thread_id, vec![op_thread, zero]);
    let y = b.call(thread_id, vec![op_thread, one]);
    let h = b.call(from_heap, vec![op_heap, y, fals, fals]);
    let h = b.call(annotate, vec![op_annotate, h, properties]);
    let s = b.call(wave_op, vec![op_wave, x, sum, unsigned]);
    let small = b.compare(Pred::Ult, x, seven);
    b.cond_br(small, 1, 2);
    b.start(blocks[1]);
    let r = b.call(load, vec![op_load, h, s, undef, mask, four]);
    let v = b.extract(r, 0);
    b.br(2);
    b.start(blocks[2]);
    let p = b.phi(i32);
    b.set_incoming(p, vec![(v, 1), (s, 0)]);
    let a = match helper_fn {
        Some(f) => b.call(f, vec![x]),
        None => b.binary(BinOp::Shl, x, two),
    };
    b.call(store, vec![op_store, h, a, undef, p, undef, undef, undef, mask, four]);
    b.ret(None);
    let main = b.finish("main");

    let ident = m.md_string("larpengine");
    let ident = m.md_node(vec![Some(ident)]);
    m.name("llvm.ident", vec![ident]);
    let (v1, v6, v8) = (m.md_i32(1), m.md_i32(6), m.md_i32(8));
    let version = m.md_node(vec![Some(v1), Some(v6)]);
    m.name("dx.version", vec![version]);
    let valver = m.md_node(vec![Some(v1), Some(v8)]);
    m.name("dx.valver", vec![valver]);
    let cs = m.md_string("cs");
    let model = m.md_node(vec![Some(cs), Some(v6), Some(v6)]);
    m.name("dx.shaderModel", vec![model]);
    let main_value = m.md_value(shader_compiler::dxil::module::Value::Global(main));
    let name = m.md_string("main");
    let flags_tag = m.md_i32(0);
    let flags = m.md_i64(flags);
    let threads_tag = m.md_i32(4);
    let v64 = m.md_i32(64);
    let threads = m.md_node(vec![Some(v64), Some(v1), Some(v1)]);
    let props = m.md_node(vec![Some(flags_tag), Some(flags), Some(threads_tag), Some(threads)]);
    let entry = m.md_node(vec![Some(main_value), Some(name), None, None, Some(props)]);
    m.name("dx.entryPoints", vec![entry]);

    let bitcode = write::bitcode(&mut m);
    container::assemble(&[
        container::features(0x0200_4000),
        container::empty_signature(*b"ISG1"),
        container::empty_signature(*b"OSG1"),
        Psv::compute([64, 1, 1], "main").part(),
        container::Part { fourcc: *b"DXIL", data: container::program(Stage::Compute, &bitcode) },
    ])
}

#[test]
fn heap_store_validates() {
    let mut blob = heap_store(0x4008_0000);
    let out = std::env::var("DXIL_DUMP").ok();
    if let Some(path) = &out {
        std::fs::write(path, &blob).unwrap();
    }
    shader_compiler::dxil::validate::sign(&mut blob).unwrap();
    assert_ne!(&blob[4..20], &[0; 16], "validator did not sign");
}

#[test]
fn wrong_flags_are_rejected() {
    let mut blob = heap_store(0);
    let error = shader_compiler::dxil::validate::sign(&mut blob).unwrap_err();
    assert!(error.contains("lags"), "{error}");
}

#[test]
fn helper_function_validates() {
    let mut blob = build(0x4008_0000, true);
    shader_compiler::dxil::validate::sign(&mut blob).unwrap();
}
