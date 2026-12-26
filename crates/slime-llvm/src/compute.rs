//! Optional Wasm batch adapter. One JS call loops over a chunk of GPU-layout records.
use super::*;
use std::ops::Range;

pub struct Batch {
    pub function: String,
    pub symbol: String,
    pub buffers: Vec<Buffer>,
}

pub struct Buffer {
    /// Zero for a broadcast uniform.
    pub stride: u32,
    /// Byte ranges occupied by the packed CPU value in a shader record.
    pub fields: Vec<Range<u32>>,
}

impl Buffer {
    fn needs_pack(&self) -> bool {
        self.fields.len() != 1 || self.fields[0].start != 0
    }

    fn transfer(&self, ir: &mut String, index: usize, output: bool) {
        let mut packed = 0;
        for field in &self.fields {
            let start = field.start;
            let size = field.end - start;
            let src = format!("%source{index}_{start}");
            let dst = format!("%dest{index}_{start}");
            let _ = writeln!(
                ir,
                "  {src} = getelementptr i8, ptr %element{index}, i32 {start}"
            );
            let _ = writeln!(
                ir,
                "  {dst} = getelementptr i8, ptr %packed{index}, i32 {packed}"
            );
            let (from, to) = if output { (dst, src) } else { (src, dst) };
            let _ = writeln!(
                ir,
                "  call void @llvm.memcpy.p0.p0.i64(ptr {to}, ptr {from}, i64 {size}, i1 false)"
            );
            packed += size;
        }
    }
}

/// The last buffer is the destination. All views use WebGPU strides so both
/// backends accept the same arrays, even when a record contains a vec3.
pub(super) fn append_batch(
    ir: &mut String,
    module: &Module,
    opts: &CodegenOptions,
    func: &Function,
    symbol: &str,
    buffers: &[Buffer],
) -> Result<(), String> {
    let out = func.param_locals().len();
    if buffers.len() != out + 1 || opts.target != Target::Wasm32 {
        return Err(format!("invalid Wasm compute signature for {}", func.name));
    }
    let _ = write!(ir, "\ndefine void @{symbol}(i32 %count");
    for i in 0..buffers.len() {
        let _ = write!(ir, ", ptr %buf{i}");
    }
    let _ = writeln!(ir, ") nounwind {{\nentry:");
    let types = func
        .param_locals()
        .iter()
        .map(|p| &p.ty)
        .chain([&func.ret_ty]);
    let mut body = String::new();
    let mut args = Vec::new();
    for (i, (buffer, ty)) in buffers.iter().zip(types).enumerate() {
        let (size, align) = llvm_type_size_align(module, ty, Target::Wasm32);
        let bytes: u32 = buffer.fields.iter().map(|f| f.end - f.start).sum();
        if size != bytes || size == 0 || align > 4 {
            return Err(format!("incompatible compute layout for {} buffer {i}: CPU {size} bytes, GPU {bytes} live bytes", func.name));
        }
        let lty = llvm_type(module, ty);
        let _ = writeln!(body, "  %offset{i} = mul i32 %i, {}", buffer.stride);
        let _ = writeln!(
            body,
            "  %element{i} = getelementptr i8, ptr %buf{i}, i32 %offset{i}"
        );
        let ptr = if buffer.needs_pack() {
            let _ = writeln!(ir, "  %packed{i} = alloca {lty}, align 4");
            if i != out {
                buffer.transfer(&mut body, i, false);
            }
            format!("%packed{i}")
        } else {
            format!("%element{i}")
        };
        if i == out {
            let _ = writeln!(
                body,
                "  %result = call {lty} @{}({})",
                func.name,
                args.join(", ")
            );
            let _ = writeln!(body, "  store {lty} %result, ptr {ptr}, align 4");
            if buffer.needs_pack() {
                buffer.transfer(&mut body, i, true);
            }
        } else if let Some(prefix) = abi::indirect(module, ty, opts) {
            args.push(format!("{prefix} {ptr}"));
        } else {
            let _ = writeln!(body, "  %arg{i} = load {lty}, ptr {ptr}, align 4");
            args.push(format!("{lty} %arg{i}"));
        }
    }
    let _ = writeln!(
        ir,
        "  %empty = icmp eq i32 %count, 0
  br i1 %empty, label %done, label %loop
loop:
  %i = phi i32 [0, %entry], [%next, %loop]
{body}  %next = add i32 %i, 1
  %more = icmp ult i32 %next, %count
  br i1 %more, label %loop, label %done
done:
  ret void
}}"
    );
    Ok(())
}
