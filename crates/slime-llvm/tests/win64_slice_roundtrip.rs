//! A C slice return consumes the first Win64 register. The descriptor argument
//! then occupies one pointer register, leaving the next for the integer.
use slime_llvm::{emit_module, CodegenOptions, Target};
use slime_mir::{Function, Module, Operand, Span, Terminator, Type};

#[test]
fn win64_slice_return_and_argument_match_clang_on_both_environments() {
    let span = Span::new(0, 0, 1);
    let slice = Type::Slice {
        mutable: false,
        elem: Box::new(Type::I32),
    };
    let mut module = Module::new("win64_slice");
    let mut pick = Function::new("pick", slice.clone(), span);
    pick.is_pub = true;
    let param = pick.add_param("s", slice, false, span);
    pick.add_param("n", Type::U64, false, span);
    let block = pick.add_block();
    pick.block_mut(block).set_term(Terminator::Return {
        value: Operand::copy_local(param),
        span,
    });
    let id = module.add_function(pick);
    module.entry_points.push(id);

    for triple in ["x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu"] {
        let options = CodegenOptions {
            target: Target::Native,
            native_triple: triple.into(),
            ..Default::default()
        };
        let ir = emit_module(&module, &options)
            .expect("emit slice identity")
            .llvm_ir;
        let signature = ir
            .lines()
            .find(|s| s.starts_with("define ") && s.contains("@pick("))
            .expect("public pick");
        assert!(
            signature
                .contains("void @pick(ptr sret(%slime.Slice) align 8 %__sret, ptr %p0, i64 %p1)"),
            "{triple}: {signature}"
        );
    }
}
