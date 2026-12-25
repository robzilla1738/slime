//! Describe native element storage to the private LLVM slice ABI.
//! All helper functions operate on one fixed-size value or derive a child
//! view in place. None allocates or iterates over a borrowed slice.
use crate::native_values::Conversion;
use slime_interop::{AbiType as Abi, ExportModule};
use slime_mir::{Module, Type};
use std::fmt::Write as _;

pub const DECLARATION: &str = r#"
typedef struct __slime_view {
    const void *ptr;
    size_t len, stride, alignment_mask;
    void (*load)(const void *, unsigned char *);
    void (*store)(void *, const unsigned char *);
    void (*project)(const void *, const size_t *, size_t, struct __slime_view *);
} __slime_view;
"#;

pub struct View<'a> {
    pub api: &'a ExportModule,
    pub mir: &'a Module,
    pub mutable: bool,
    pub layouts: std::collections::BTreeMap<String, String>,
}

impl View<'_> {
    pub fn layout(
        &mut self,
        helpers: &mut String,
        name: &str,
        abi: &Abi,
        ty: &Type,
    ) -> Result<String, String> {
        let item = slime_interop::c_emit::c_type_name(self.api, abi);
        // Each nested array may be reached through its parent or a view
        // split from that parent. Generate its callbacks only once.
        if let Some(previous) = self.layouts.get(&item) {
            return Ok(previous.clone());
        }
        let layout = format!("sizeof({item}), _Alignof({item}) - 1");
        if !self.mir.adapted_slice_elements.contains(ty) {
            return Ok(format!("{layout}, 0, 0, 0"));
        }
        let conversion = |encode| {
            Conversion {
                api: self.api,
                mir: self.mir,
                encode,
            }
            .transfer(abi, ty, "(*item)", "bytes")
        };
        let read = conversion(true)?;
        let _ = writeln!(
            helpers,
            "static void {name}_load(const void *src, unsigned char *bytes) {{
                const {item} *item = src;
                {read}
            }}"
        );
        let store = if self.mutable {
            let write = conversion(false)?;
            let _ = writeln!(
                helpers,
                "static void {name}_store(void *dst, const unsigned char *bytes) {{
                    {item} *item = dst;
                    {write}
                }}"
            );
            format!("{name}_store")
        } else {
            "0".into()
        };
        let mut project = String::new();
        self.project(helpers, &mut project, name, abi, ty, "(*item)", 0, false)?;
        let projection = if project.is_empty() {
            "0".into()
        } else {
            let _ = writeln!(helpers,
                "static void {name}_project(const void *src, const size_t *path, size_t depth, __slime_view *out) {{
                    const {item} *item = src;
                    {project}
                    __slime_trap(13);
                }}");
            format!("{name}_project")
        };
        let layout = format!("{layout}, {name}_load, {store}, {projection}");
        self.layouts.insert(item, layout.clone());
        Ok(layout)
    }

    // Project a fixed array in foreign storage, so a subslice continues to
    // point into the caller's array even after the enclosing access ends.
    #[allow(clippy::too_many_arguments)]
    fn project(
        &mut self,
        helpers: &mut String,
        out: &mut String,
        name: &str,
        abi: &Abi,
        ty: &Type,
        value: &str,
        depth: usize,
        inline: bool,
    ) -> Result<(), String> {
        let mut field = |view: &mut Self,
                         index: usize,
                         part: &Abi,
                         storage: &Type,
                         path: &str,
                         inline: bool|
         -> Result<(), String> {
            let mut child = String::new();
            view.project(
                helpers,
                &mut child,
                &format!("{name}_{index}"),
                part,
                storage,
                path,
                depth + 1,
                inline,
            )?;
            if !child.is_empty() {
                let _ = writeln!(
                    out,
                    "if (depth > {depth} && path[{depth}] == {index}) {{ {child} }}"
                );
            }
            Ok(())
        };
        match (abi, ty) {
            (Abi::Array(elem, n), Type::Array(inner, _)) => {
                let data = if inline {
                    value.to_owned()
                } else {
                    format!("{value}.data")
                };
                let layout = self.layout(helpers, &format!("{name}_item"), elem, inner)?;
                let _=writeln!(out,"if (depth == {depth}) {{ *out = (__slime_view){{ {data}, {n}, {layout} }}; return; }}");
                let mut child = String::new();
                self.project(
                    helpers,
                    &mut child,
                    &format!("{name}_elem"),
                    elem,
                    inner,
                    &format!("{data}[path[{depth}]]"),
                    depth + 1,
                    inline,
                )?;
                if !child.is_empty() {
                    let _ = writeln!(
                        out,
                        "if (depth > {depth} && path[{depth}] < {n}) {{ {child} }}"
                    );
                }
            }
            (Abi::Struct(id), Type::Struct(sid)) => {
                for (i, (f, t)) in self.api.structs[id.0]
                    .fields
                    .iter()
                    .zip(&self.mir.structs[sid.index()].fields)
                    .enumerate()
                {
                    field(self, i, &f.ty, &t.ty, &format!("{value}.{}", f.name), true)?;
                }
            }
            (Abi::Tuple(parts), Type::Tuple(storage)) => {
                for (i, (part, t)) in parts.iter().zip(storage).enumerate() {
                    field(self, i, part, t, &format!("{value}._{i}"), false)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
