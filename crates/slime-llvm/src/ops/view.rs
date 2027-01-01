//! Native views keep the public pointer and length at the front of the
//! descriptor. The private tail describes the storage of the current view.
//! A null load function denotes ordinary Slime storage.
use super::super::*;

// Layout facts and dereferenceable attributes use 56 bytes on every
// native target. Each of the three trailing callbacks loses four bytes
// on a 32-bit CPU. Reserve them at the end, as the C adapter does.
fn needs_padding(opts: &CodegenOptions) -> bool {
    crate::lookup_target(&opts.native_triple)
        .is_some_and(|desc| desc.usize_rule.pointer_size_bytes == 4)
}

pub(crate) fn declaration(opts: &CodegenOptions) -> &'static str {
    if needs_padding(opts) {
        "%slime.View = type { ptr, i64, i64, i64, ptr, ptr, ptr, [12 x i8] }"
    } else {
        "%slime.View = type { ptr, i64, i64, i64, ptr, ptr, ptr }"
    }
}

fn empty_view(opts: &CodegenOptions, len: u32, size: u32, align: u32) -> String {
    let padding = if needs_padding(opts) {
        ", [12 x i8] zeroinitializer"
    } else {
        ""
    };
    let mask = align - 1;
    format!(
        "{{ ptr null, i64 {len}, i64 {size}, i64 {mask}, ptr null, ptr null, ptr null{padding} }}"
    )
}

pub(crate) fn header(m: &Module, ty: &Type) -> &'static str {
    if m.adapted_slice(ty) {
        "%slime.View"
    } else {
        "%slime.Slice"
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Access {
    Read,
    Write,
    BorrowMut,
    Exchange,
    Array,
}

pub(crate) struct Writeback {
    destination: String,
    scratch: String,
    load: String,
    store: String,
    element: Type,
    // Two disjoint field loans may share an element. Merge the changed
    // projection into the current element so the other loan survives.
    projection: Option<(String, String)>,
}

impl FnEmitter<'_> {
    pub(crate) fn view_field(&mut self, ptr: &str, index: usize, ty: &str) -> String {
        let field = self.next_tmp();
        let value = self.next_tmp();
        let _ = writeln!(
            self.out,
            "  {field} = getelementptr %slime.View, ptr {ptr}, i32 0, i32 {index}"
        );
        let _ = writeln!(self.out, "  {value} = load {ty}, ptr {field}");
        value
    }

    pub(crate) fn index_address(
        &mut self,
        elem: &Type,
        shape: Option<&NarrowShape>,
        descriptor: Option<&str>,
        data: &str,
        index: &str,
    ) -> String {
        let result = self.next_tmp();
        if let Some(ptr) = descriptor {
            let stride = self.view_field(ptr, 2, "i64");
            let offset = self.next_tmp();
            let _ = writeln!(self.out, "  {offset} = mul i64 {index}, {stride}");
            let _ = writeln!(
                self.out,
                "  {result} = getelementptr inbounds i8, ptr {data}, i64 {offset}"
            );
        } else {
            let _ = writeln!(
                self.out,
                "  {result} = getelementptr inbounds {}, ptr {data}, i64 {index}",
                shaped_storage_type(self.m, elem, shape)
            );
        }
        result
    }

    pub(crate) fn make_view(
        &mut self,
        elem: &Type,
        shape: Option<&NarrowShape>,
        descriptor: Option<&str>,
        base: &str,
        length: &str,
    ) -> String {
        let (header, initial) = if self.m.adapted_slice_elements.contains(elem) {
            let initial = if let Some(source) = descriptor {
                let inherited = self.next_tmp();
                let _ = writeln!(self.out, "  {inherited} = load %slime.View, ptr {source}");
                inherited
            } else {
                let (size, align) = shaped_storage_layout(self.m, elem, self.opts.target, shape);
                empty_view(self.opts, 0, size, align)
            };
            ("%slime.View", initial)
        } else {
            ("%slime.Slice", "undef".into())
        };
        let partial = self.next_tmp();
        let result = self.next_tmp();
        let _ = writeln!(
            self.out,
            "  {partial} = insertvalue {header} {initial}, ptr {base}, 0"
        );
        let _ = writeln!(
            self.out,
            "  {result} = insertvalue {header} {partial}, {length}, 1"
        );
        result
    }

    /// Materialize just the selected element, never the slice. Allocate in
    /// the function entry so the bound is independent of loop iterations.
    pub(crate) fn view_element(
        &mut self,
        header: &str,
        address: &str,
        elem: &Type,
        access: Access,
        whole: bool,
    ) -> (String, Option<Writeback>) {
        let ty = llvm_type(self.m, elem);
        let load = self.view_field(header, 4, "ptr");
        let scratch = self.next_tmp();
        let _ = writeln!(self.scratch, "  {scratch} = alloca {ty}");
        let foreign = self.next_tmp();
        let _ = writeln!(self.out, "  {foreign} = icmp ne ptr {load}, null");
        if !(whole && access == Access::Write) {
            let read = self.next_lbl("view_load");
            let done = self.next_lbl("view_ready");
            let _ = writeln!(
                self.out,
                "  br i1 {foreign}, label %{read}, label %{done}\n{read}:"
            );
            let _ = writeln!(self.out, "  store {ty} zeroinitializer, ptr {scratch}");
            let _ = writeln!(self.out, "  call void {load}(ptr {address}, ptr {scratch})");
            let _ = writeln!(self.out, "  br label %{done}\n{done}:");
        }
        let pointer = self.next_tmp();
        let _ = writeln!(
            self.out,
            "  {pointer} = select i1 {foreign}, ptr {scratch}, ptr {address}"
        );
        let write = (access != Access::Read).then(|| Writeback {
            destination: address.into(),
            scratch,
            load,
            store: self.view_field(header, 5, "ptr"),
            element: elem.clone(),
            projection: None,
        });
        (pointer, write)
    }

    pub(crate) fn defer_write(
        &mut self,
        mut write: Writeback,
        access: Access,
        ptr: &str,
        ty: &Type,
    ) {
        if matches!(access, Access::BorrowMut | Access::Exchange) && ty != &write.element {
            write.projection = Some((ptr.into(), llvm_type(self.m, ty)));
        }
        if access == Access::BorrowMut {
            self.borrow_writes.push(write);
        } else {
            self.direct_writes.push(write);
        }
    }
    pub(crate) fn finish_writes(&mut self, borrowed: bool) {
        let pending = if borrowed {
            &mut self.borrow_writes
        } else {
            &mut self.direct_writes
        };
        for write in std::mem::take(pending) {
            let Writeback {
                destination,
                scratch,
                load,
                store,
                element,
                projection,
            } = write;
            let foreign = self.next_tmp();
            let copy = self.next_lbl("view_store");
            let done = self.next_lbl("view_stored");
            let _ = writeln!(self.out, "  {foreign} = icmp ne ptr {load}, null");
            let _ = writeln!(
                self.out,
                "  br i1 {foreign}, label %{copy}, label %{done}\n{copy}:"
            );
            if let Some((field, ty)) = projection {
                let changed = self.next_tmp();
                let _ = writeln!(self.out, "  {changed} = load {ty}, ptr {field}");
                let _ = writeln!(
                    self.out,
                    "  store {} zeroinitializer, ptr {scratch}",
                    llvm_type(self.m, &element)
                );
                let _ = writeln!(
                    self.out,
                    "  call void {load}(ptr {destination}, ptr {scratch})"
                );
                let _ = writeln!(self.out, "  store {ty} {changed}, ptr {field}");
            }
            let _ = writeln!(
                self.out,
                "  call void {store}(ptr {destination}, ptr {scratch})"
            );
            let _ = writeln!(self.out, "  br label %{done}\n{done}:");
        }
    }
}

pub(crate) struct ArrayPath {
    pub header: String,
    pub address: String,
    pub steps: Vec<String>,
}

impl FnEmitter<'_> {
    // Intermediate slice headers reside inside the converted parent. Only
    // the innermost projection can address a fixed array in C storage.
    pub(crate) fn projects_final_view(
        &self,
        place: &Place,
        step: usize,
    ) -> Result<bool, CodegenError> {
        let mut prefix = Place::local(place.local);
        prefix
            .projections
            .extend_from_slice(&place.projections[..=step]);
        for next in &place.projections[step + 1..] {
            if matches!(next, Projection::Index(_))
                && place_type(self.m, self.f, &prefix)
                    .map_err(CodegenError::new)?
                    .0
                    .is_slice()
            {
                return Ok(false);
            }
            prefix.projections.push(next.clone());
        }
        Ok(true)
    }

    // Project through the actual C struct fields rather than returning a
    // pointer into an element temporary. Indices were checked by resolve_place.
    pub(crate) fn project_array(
        &mut self,
        path: ArrayPath,
        ptr: &str,
        elem: &Type,
        len: u32,
        shape: Option<&NarrowShape>,
    ) -> String {
        let result = self.next_tmp();
        let _ = writeln!(self.scratch, "  {result} = alloca %slime.View");
        let callback = self.view_field(&path.header, 6, "ptr");
        let native = self.next_tmp();
        let raw = self.next_lbl("native_array");
        let project = self.next_lbl("foreign_array");
        let done = self.next_lbl("array_ready");
        let _ = writeln!(self.out, "  {native} = icmp eq ptr {callback}, null");
        let _ = writeln!(
            self.out,
            "  br i1 {native}, label %{raw}, label %{project}\n{raw}:"
        );
        let (size, align) = shaped_storage_layout(self.m, elem, self.opts.target, shape);
        let initial = empty_view(self.opts, len, size, align);
        let _ = writeln!(self.out, "  store %slime.View {initial}, ptr {result}");
        let _ = writeln!(self.out, "  store ptr {ptr}, ptr {result}");
        let _ = writeln!(self.out, "  br label %{done}\n{project}:");
        let depth = path.steps.len();
        let steps = if depth == 0 {
            "null".into()
        } else {
            let steps = self.next_tmp();
            let _ = writeln!(self.scratch, "  {steps} = alloca [{depth} x i64]");
            for (i, value) in path.steps.iter().enumerate() {
                let part = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {part} = getelementptr i64, ptr {steps}, i64 {i}"
                );
                let _ = writeln!(self.out, "  store i64 {value}, ptr {part}");
            }
            steps
        };
        let _ = writeln!(
            self.out,
            "  call void {callback}(ptr {}, ptr {steps}, i64 {depth}, ptr {result})",
            path.address
        );
        let _ = writeln!(self.out, "  br label %{done}\n{done}:");
        result
    }
}

/// Physical width can change at a reference argument. An array inside a
/// materialized record uses wide MIR carriers, whereas a helper borrowing a
/// fixed array directly uses its declared packed width. Scalar references
/// to packed fields have the opposite conversion.
pub(crate) struct BorrowStorage {
    pub original: String,
    pub argument: String,
    pub ty: Type,
    pub source: Option<NarrowShape>,
    pub target: Option<NarrowShape>,
}

impl FnEmitter<'_> {
    pub(crate) fn borrow_argument(
        &mut self,
        callee: &Operand,
        index: usize,
        arg: &Operand,
        ty: &Type,
        value: String,
        writebacks: &mut Vec<BorrowStorage>,
    ) -> String {
        let (
            Type::Ref { inner, mutable },
            Operand::FuncRef(fid),
            Operand::Copy(p) | Operand::Move(p),
        ) = (ty, callee, arg)
        else {
            return value;
        };
        let Some(source) = self.borrow_shapes.get(&p.local).cloned() else {
            return value;
        };
        let func = &self.m.functions[fid.index()];
        let target = if self.opts.target == Target::Native {
            func.local_narrow_shape(func.param_locals()[index].id)
        } else {
            None
        };
        if source == target
            || !(inner.is_int_or_int_array() || matches!(&**inner, Type::Array(..) | Type::Tuple(_)))
        {
            return value;
        }
        let argument = self.next_tmp();
        let _ = writeln!(
            self.scratch,
            "  {argument} = alloca {}",
            shaped_storage_type(self.m, inner, target.as_ref())
        );
        let borrow = BorrowStorage {
            original: value,
            argument: argument.clone(),
            ty: (**inner).clone(),
            source,
            target,
        };
        self.transfer_borrow(&borrow, false);
        if *mutable {
            writebacks.push(borrow);
        }
        argument
    }

    pub(crate) fn transfer_borrow(&mut self, borrow: &BorrowStorage, returning: bool) {
        let BorrowStorage {
            original,
            argument,
            ty,
            source,
            target,
        } = borrow;
        let (from, to, source, target) = if returning {
            (argument, original, target, source)
        } else {
            (original, argument, source, target)
        };
        let loaded = self.next_tmp();
        let _ = writeln!(
            self.out,
            "  {loaded} = load {}, ptr {from}",
            shaped_storage_type(self.m, ty, source.as_ref())
        );
        let wide = if let Some(ref shape) = source {
            self.convert_storage_shape(&loaded, ty, shape, true)
        } else {
            loaded
        };
        let stored = if let Some(ref shape) = target {
            self.convert_storage_shape(&wide, ty, shape, false)
        } else {
            wide
        };
        let _ = writeln!(
            self.out,
            "  store {} {stored}, ptr {to}",
            shaped_storage_type(self.m, ty, target.as_ref())
        );
    }
}
