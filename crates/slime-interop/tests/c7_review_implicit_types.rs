//! Header filtering still needs compiler-owned scalar type information.
use slime_interop::{bind::CType, parse_clang_ast_json, TargetAbi};

#[test]
fn implicit_scalar_resolves_declared_field_without_becoming_an_export() {
    let ast = r#"{"inner":[
        {"kind":"TypedefDecl","name":"machine_word","isImplicit":true,
         "type":{"qualType":"unsigned short"}},
        {"kind":"FunctionDecl","name":"compiler_hook","isImplicit":true,
         "type":{"qualType":"int (void)"}},
        {"kind":"RecordDecl","name":"Packet","isImplicit":false,
         "loc":{"file":"wire.h"},"completeDefinition":true,"tagUsed":"struct",
         "inner":[{"kind":"FieldDecl","name":"length","type":{"qualType":"machine_word"}}]},
        {"kind":"FunctionDecl","name":"accept","type":{"qualType":"int (void)"}}
    ]}"#;
    for system in [false, true] {
        let bound =
            parse_clang_ast_json(ast, "wire.h", "wire", TargetAbi::NATIVE64, system).expect("bind");
        assert!(bound.typedefs.is_empty());
        assert_eq!(bound.functions.len(), 1);
        assert_eq!(bound.functions[0].name, "accept");
        assert_eq!(bound.structs.len(), 1);
        let field = &bound.structs[0].fields[0];
        assert_eq!(field.ty, CType::U16);
        assert_eq!(field.size, Some(2));
    }
}
