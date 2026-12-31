//! Convert tagged C values to Slime's internal word-aligned enum storage.
//! Only the active payload is read. Field access uses the C compiler's layout.
use slime_interop::{AbiType as Abi, ExportModule};
use slime_llvm::{emit::llvm_type_size_align, Target};
use slime_mir::{align_up, Module, Type};
use std::fmt::Write as _;

/// Walk every exported value shape before emitting any adapter. The same
/// widened MIR type may occur at several nesting depths or appear through
/// two ABI types, e.g. [u8; 3] and [u32; 3].
pub fn register_views(api: &ExportModule, mir: &mut Module) -> Vec<(Abi, Type)> {
    let mut registry = Registry {
        api,
        mir,
        elements: Vec::new(),
        slices: Vec::new(),
        seen: Default::default(),
    };
    for export in &api.functions {
        let Some(func) = mir.func_by_name(&export.name) else {
            continue;
        };
        for (param, local) in export.params.iter().zip(func.param_locals()) {
            let ty = match &local.ty {
                Type::Ref { inner, .. } => inner.as_ref(),
                t => t,
            };
            registry.visit(&param.ty, ty);
        }
        registry.visit(&export.ret, &func.ret_ty);
    }
    let Registry {
        elements, slices, ..
    } = registry;
    mir.adapted_slice_elements = elements;
    slices
}

struct Registry<'a> {
    api: &'a ExportModule,
    mir: &'a Module,
    elements: Vec<Type>,
    slices: Vec<(Abi, Type)>,
    seen: std::collections::HashSet<(Abi, Type)>,
}

impl Registry<'_> {
    fn visit(&mut self, abi: &Abi, ty: &Type) {
        if !self.seen.insert((abi.clone(), ty.clone())) {
            return;
        }
        match (abi, ty) {
            (Abi::Slice { elem, .. }, Type::Slice { elem: storage, .. }) => {
                self.slices.push((abi.clone(), (**storage).clone()));
                self.element(elem, storage);
            }
            // Splitting an array creates a view of its elements too.
            (Abi::Array(elem, _), Type::Array(storage, _)) => self.element(elem, storage),
            (Abi::Struct(id), Type::Struct(sid)) => {
                for (f, t) in self.api.structs[id.0]
                    .fields
                    .iter()
                    .zip(&self.mir.structs[sid.index()].fields)
                {
                    self.visit(&f.ty, &t.ty);
                }
            }
            (Abi::Tuple(parts), Type::Tuple(fields)) => {
                for (part, t) in parts.iter().zip(fields) {
                    self.visit(part, t);
                }
            }
            (_, Type::Enum(id)) => {
                for (i, variant) in self.mir.enums[id.index()].variants.iter().enumerate() {
                    let payload = match abi {
                        Abi::Option(t) if i == 1 => Some(t.as_ref()),
                        Abi::Result { ok, err } => {
                            Some(if i == 0 { ok.as_ref() } else { err.as_ref() })
                        }
                        Abi::Enum(e) => self.api.enums[e.0].variants[i].payload.as_ref(),
                        _ => None,
                    };
                    if let Some(payload) = payload {
                        match variant.payload.as_slice() {
                            [one] => self.visit(payload, one),
                            parts => self.visit(payload, &Type::Tuple(parts.to_vec())),
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn element(&mut self, abi: &Abi, ty: &Type) {
        let width = match abi {
            Abi::I8 | Abi::U8 => Some(8),
            Abi::I16 | Abi::U16 => Some(16),
            _ => None,
        };
        if !self.elements.contains(ty) && requires_conversion(self.api, self.mir, abi, ty, width) {
            self.elements.push(ty.clone());
        }
        self.visit(abi, ty);
    }
}

fn requires_conversion(
    api: &ExportModule,
    mir: &Module,
    abi: &Abi,
    ty: &Type,
    width: Option<u32>,
) -> bool {
    match (abi, ty) {
        // A nested descriptor can expand when any other export registers
        // the same storage type. Convert its enclosing aggregate explicitly.
        (Abi::Slice { .. } | Abi::Str | Abi::Option(_) | Abi::Result { .. }, _) => true,
        (Abi::Enum(id), _) => !api.enums[id.0].is_unit_only(),
        (Abi::Struct(id), Type::Struct(sid)) => api.structs[id.0]
            .fields
            .iter()
            .zip(&mir.structs[sid.index()].fields)
            .enumerate()
            .any(|(i, (field, storage))| {
                let bits = mir.field_narrow_shape(*sid, i).and_then(|s| s.as_bits());
                requires_conversion(api, mir, &field.ty, &storage.ty, bits)
            }),
        (Abi::Tuple(parts), Type::Tuple(fields)) => parts
            .iter()
            .zip(fields)
            .any(|(part, field)| requires_conversion(api, mir, part, field, None)),
        (Abi::Array(inner, _), Type::Array(storage, _)) => {
            requires_conversion(api, mir, inner, storage, width)
        }
        (Abi::I8 | Abi::U8, _) => width != Some(8),
        (Abi::I16 | Abi::U16, _) => width != Some(16),
        _ => false,
    }
}

pub fn needs_conversion(api: &ExportModule, ty: &Abi) -> bool {
    match ty {
        Abi::Option(_) | Abi::Result { .. } | Abi::Enum(_) | Abi::Tuple(_) => true,
        Abi::Struct(id) => api.structs[id.0].fields.iter().any(|f| {
            matches!(f.ty, Abi::Bool | Abi::Str | Abi::Slice { .. }) || needs_conversion(api, &f.ty)
        }),
        Abi::Array(inner, _) => {
            matches!(
                inner.as_ref(),
                Abi::Bool | Abi::I8 | Abi::I16 | Abi::U8 | Abi::U16 | Abi::Str | Abi::Slice { .. }
            ) || needs_conversion(api, inner)
        }
        _ => false,
    }
}

// c_emit declares arrays in user structs as C arrays at every dimension.
// Function values, tagged payloads and tuple slots use SlimeArray wrappers.
#[derive(Clone, Copy)]
enum ArrayLayout {
    Inline,
    Wrapper,
}

pub struct Conversion<'a> {
    pub api: &'a ExportModule,
    pub mir: &'a Module,
    pub encode: bool,
    pub native32: bool,
}

impl Conversion<'_> {
    pub fn transfer(
        &self,
        abi: &Abi,
        ty: &Type,
        value: &str,
        bytes: &str,
    ) -> Result<String, String> {
        let mut out = String::new();
        self.write(&mut out, abi, ty, value, bytes, ArrayLayout::Wrapper)?;
        Ok(out)
    }

    fn write(
        &self,
        out: &mut String,
        abi: &Abi,
        ty: &Type,
        value: &str,
        bytes: &str,
        arrays: ArrayLayout,
    ) -> Result<(), String> {
        let layout = |t| llvm_type_size_align(self.mir, t, Target::Native);
        match (abi, ty) {
            (Abi::Void, Type::Unit) => {}
            (Abi::Slice { .. } | Abi::Str, Type::Slice { .. })
                if self.native32 || self.mir.adapted_slice(ty) =>
            {
                if self.encode && self.mir.adapted_slice(ty) {
                    let constructor = crate::native_views::constructor(self.api, abi);
                    let _=writeln!(out, "{{ __slime_view view = {constructor}({value}); __builtin_memcpy({bytes}, &view, sizeof(view)); }}");
                } else if self.encode {
                    let _ = writeln!(out, "{{ __slime_slice view = {{{value}.ptr, {value}.len}}; __builtin_memcpy({bytes}, &view, sizeof(view)); }}");
                } else if self.native32 {
                    // The first two fields of a projected view use the
                    // same private header as an ordinary native slice.
                    let _ = writeln!(out, "{{ __slime_slice view; __builtin_memcpy(&view, {bytes}, sizeof(view)); {value}.ptr = (void *)view.ptr; {value}.len = (size_t)view.len; }}");
                } else {
                    let _ = writeln!(
                        out,
                        "__builtin_memcpy(&({value}), {bytes}, sizeof({value}));"
                    );
                }
            }
            (Abi::Bool, Type::Bool) => {
                if self.encode {
                    let _ = writeln!(out, "if ({value} > 1) __slime_trap(13);");
                }
                self.copy(out, value, bytes, 1);
            }
            (_, Type::Enum(id)) => {
                let def = &self.mir.enums[id.index()];
                let (tag, reverse) = match abi {
                    Abi::Option(_) => (format!("{value}.is_some"), false),
                    Abi::Result { .. } => (format!("{value}.is_ok"), true),
                    Abi::Enum(e) if self.api.enums[e.0].is_unit_only() => (value.to_owned(), false),
                    Abi::Enum(_) => (format!("{value}.tag"), false),
                    _ => return Err(format!("no C tag for {}", def.name)),
                };
                let flip = if reverse { " ^ 1u" } else { "" };
                if self.encode {
                    let _ = writeln!(out,"{{ uint32_t tag = (uint32_t)({tag}){flip}; __builtin_memcpy({bytes}, &tag, 4);");
                } else {
                    let _ = writeln!(
                        out,
                        "{{ uint32_t tag; __builtin_memcpy(&tag, {bytes}, 4); {tag} = tag{flip};"
                    );
                }
                out.push_str("switch (tag) {\n");
                for (n, variant) in def.variants.iter().enumerate() {
                    let _ = writeln!(out, "case {n}: {{");
                    let field = match abi {
                        Abi::Option(inner) if n == 1 => Some(("value", inner.as_ref())),
                        Abi::Result { ok, err } => Some(if n == 0 {
                            ("payload.ok", ok.as_ref())
                        } else {
                            ("payload.err", err.as_ref())
                        }),
                        Abi::Enum(e) => {
                            let v = &self.api.enums[e.0].variants[n];
                            if let Some(payload) = &v.payload {
                                let ty = match variant.payload.as_slice() {
                                    [one] => one,
                                    parts => &Type::Tuple(parts.to_vec()),
                                };
                                self.write(
                                    out,
                                    payload,
                                    ty,
                                    &format!("{value}.payload.{}", v.name),
                                    &format!("{bytes} + 8"),
                                    ArrayLayout::Wrapper,
                                )?;
                            }
                            None
                        }
                        _ => None,
                    };
                    if let Some((path, payload)) = field {
                        if !matches!(payload, Abi::Void) {
                            let inner = variant.payload.first().ok_or("missing MIR payload")?;
                            self.write(
                                out,
                                payload,
                                inner,
                                &format!("{value}.{path}"),
                                &format!("{bytes} + 8"),
                                ArrayLayout::Wrapper,
                            )?;
                        }
                    }
                    out.push_str("break; }\n");
                }
                out.push_str("default: __slime_trap(13); __builtin_unreachable(); } }\n");
            }
            (Abi::Struct(id), Type::Struct(sid)) => {
                let mut offset = 0;
                for (i, f) in self.api.structs[id.0].fields.iter().enumerate() {
                    let field = &self.mir.structs[sid.index()].fields[i];
                    let bits = self.mir.field_narrow_shape(*sid, i).and_then(|s| s.as_bits());
                    let (size, align) =
                        slime_llvm::emit::storage_layout(self.mir, &field.ty, Target::Native, bits);
                    offset = align_up(offset, align);
                    let dst = format!("{bytes} + {offset}");
                    let src = format!("{value}.{}", f.name);
                    if bits.is_some() {
                        self.copy(out, &src, &dst, size);
                    } else {
                        self.write(out, &f.ty, &field.ty, &src, &dst, ArrayLayout::Inline)?;
                    }
                    offset += size;
                }
            }
            (Abi::Tuple(parts), Type::Tuple(types)) => {
                let mut offset = 0;
                for (i, (part, t)) in parts.iter().zip(types).enumerate() {
                    let (size, align) = layout(t);
                    offset = align_up(offset, align);
                    self.write(
                        out,
                        part,
                        t,
                        &format!("{value}._{i}"),
                        &format!("{bytes} + {offset}"),
                        ArrayLayout::Wrapper,
                    )?;
                    offset += size;
                }
            }
            (Abi::Array(inner, n), Type::Array(t, _)) => {
                let data = match arrays {
                    ArrayLayout::Inline => "",
                    ArrayLayout::Wrapper => ".data",
                };
                let stride = layout(t).0;
                let index = format!("i{}", value.len());
                let _ = writeln!(out, "for (size_t {index}=0; {index}<{n}; ++{index}) {{");
                self.write(
                    out,
                    inner,
                    t,
                    &format!("{value}{data}[{index}]"),
                    &format!("{bytes} + {index} * {stride}"),
                    arrays,
                )?;
                out.push_str("}\n");
            }
            (Abi::I8 | Abi::I16 | Abi::U8 | Abi::U16, _) => {
                let word = if matches!(abi, Abi::I8 | Abi::I16) {
                    "int32_t"
                } else {
                    "uint32_t"
                };
                if self.encode {
                    let _ = writeln!(
                        out,
                        "{{ {word} wide = {value}; __builtin_memcpy({bytes}, &wide, 4); }}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{{ {word} wide; __builtin_memcpy(&wide, {bytes}, 4); {value} = wide; }}"
                    );
                }
            }
            _ => self.copy(out, value, bytes, layout(ty).0),
        }
        Ok(())
    }

    fn copy(&self, out: &mut String, value: &str, bytes: &str, size: u32) {
        let _ = writeln!(
            out,
            "_Static_assert(sizeof({value}) == {size}, \"C payload size mismatch\");"
        );
        if self.encode {
            let _ = writeln!(out, "__builtin_memcpy({bytes}, &({value}), {size});");
        } else {
            let _ = writeln!(out, "__builtin_memcpy(&({value}), {bytes}, {size});");
        }
    }
}
