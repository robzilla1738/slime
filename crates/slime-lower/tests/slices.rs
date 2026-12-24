//! Slices lent from function to function.

use slime_lower::compile_to_mir;

#[test]
fn a_function_is_copied_once_for_each_set_of_parameter_types() {
    let call = "s += outer([1u8, 2u8, 3u8])\n".repeat(30);
    let src = format!(
        "@no_alloc\nfn inner(a: [u8]) -> u32 {{ a.len().to_u32() }}\n\
         @no_alloc\nfn outer(a: [u8]) -> u32 {{ inner(a) + inner(a) }}\n\
         @no_alloc\npub fn go() -> u32 {{\nlet mut s = 0u32\n{call}s\n}}\n"
    );
    let m = compile_to_mir("t", &src)
        .unwrap_or_else(|d| panic!("{}", d.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join("\n")));
    let copies = m.functions.iter().filter(|f| f.name.contains("_mono_")).count();
    assert!(copies <= 3, "{copies} copies");
}
