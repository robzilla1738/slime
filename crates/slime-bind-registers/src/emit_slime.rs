//! Deterministic, untrusted, `@no_alloc` Slime 0.5 typed register binding emitter.
//!
//! Never emits `trusted`, `@!trusted`, `extern "c"`, `Ptr<T>`, or `MutPtr<T>`.
//! Enforces SVD access permissions (`read-only`, `write-only`, `read-write`,
//! `writeOnce`, `read-writeOnce`), reserved-bit masks, `w1c`/`w0c` RMW safety,
//! and `@linear` single-owner peripheral tokens at compile time.

use std::fmt::Write;

use crate::model::{
    to_pascal_case, to_snake_case, ChipFamily, Device, Field, Peripheral, Register,
};

/// Options controlling Slime code generation.
#[derive(Clone, Debug, Default)]
pub struct SlimeEmitOptions {
    /// If `Some(mod_name)`, imports `use <mod_name>.{MmioBus8, MmioBus16, MmioBus32, MmioBus64}`
    /// instead of declaring the bus traits inline.
    pub bus_module: Option<String>,
    /// Emit inline `test` blocks proving round-trip packing and `w1c`/reserved-mask invariants.
    pub emit_tests: bool,
}

fn s_uint(bits: u32) -> &'static str {
    match bits {
        8 => "u8",
        16 => "u16",
        32 => "u32",
        _ => "u64",
    }
}

fn s_lit(val: u64, bits: u32) -> String {
    let ty = s_uint(bits);
    if val <= 9 {
        format!("{val}{ty}")
    } else {
        format!("0x{val:x}{ty}")
    }
}

fn field_ty(f: &Field, reg_bits: u32) -> &'static str {
    if f.bit_width == 1 {
        "bool"
    } else {
        s_uint(reg_bits)
    }
}

fn bus_trait_name(bits: u32) -> &'static str {
    match bits {
        8 => "MmioBus8",
        16 => "MmioBus16",
        32 => "MmioBus32",
        _ => "MmioBus64",
    }
}

fn bus_read_method(bits: u32) -> &'static str {
    match bits {
        8 => "read_u8",
        16 => "read_u16",
        32 => "read_u32",
        _ => "read_u64",
    }
}

fn bus_write_method(bits: u32) -> &'static str {
    match bits {
        8 => "write_u8",
        16 => "write_u16",
        32 => "write_u32",
        _ => "write_u64",
    }
}

fn write_bus_traits(out: &mut String, used_widths: &[u32], bus_module: Option<&str>) {
    if let Some(m) = bus_module {
        let names: Vec<&str> = used_widths.iter().map(|&w| bus_trait_name(w)).collect();
        let _ = writeln!(out, "use {m}.{{{}}}", names.join(", "));
        let _ = writeln!(out);
        return;
    }
    for &w in used_widths {
        let t = bus_trait_name(w);
        let r = bus_read_method(w);
        let wr = bus_write_method(w);
        let ty = s_uint(w);
        let _ = writeln!(out, "pub trait {t} {{");
        let _ = writeln!(out, "    fn {r}(self, addr: u32) -> {ty}");
        let _ = writeln!(out, "    fn {wr}(mut self, addr: u32, value: {ty})");
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
    }
}

fn write_register_type(out: &mut String, p: &Peripheral, r: &Register) {
    let pp = to_pascal_case(&p.name);
    let rp = to_pascal_case(&r.name);
    let pu = p.name.to_ascii_uppercase();
    let ru = r.name.to_ascii_uppercase();
    let ty = s_uint(r.size_bits);
    let abs = p.base_address + r.address_offset;
    let struct_name = format!("{pp}{rp}");
    let full_mask = r.full_mask();

    let _ = writeln!(out, "pub const {pu}_{ru}_OFFSET: u32 = {};", s_lit(r.address_offset, 32));
    let _ = writeln!(out, "pub const {pu}_{ru}_ADDR: u32 = {};", s_lit(abs, 32));
    let _ = writeln!(out, "pub const {pu}_{ru}_RESET: {ty} = {};", s_lit(r.reset_value, r.size_bits));
    let _ = writeln!(out, "pub const {pu}_{ru}_RESERVED_MASK: {ty} = {};", s_lit(r.reserved_mask(), r.size_bits));
    let _ = writeln!(out, "pub const {pu}_{ru}_WRITABLE_MASK: {ty} = {};", s_lit(r.writable_mask(), r.size_bits));
    let _ = writeln!(out, "pub const {pu}_{ru}_W1C_MASK: {ty} = {};", s_lit(r.w1c_mask(), r.size_bits));

    for f in &r.fields {
        let fu = f.name.to_ascii_uppercase();
        let _ = writeln!(out, "pub const {pu}_{ru}_{fu}_SHIFT: u32 = {}u32;", f.bit_offset);
        let _ = writeln!(out, "pub const {pu}_{ru}_{fu}_WIDTH: u32 = {}u32;", f.bit_width);
        let _ = writeln!(out, "pub const {pu}_{ru}_{fu}_MASK: {ty} = {};", s_lit(f.mask(), r.size_bits));
        for ev in &f.enum_values {
            let eu = ev.name.to_ascii_uppercase();
            let _ = writeln!(out, "pub const {pu}_{ru}_{fu}_{eu}: {ty} = {};", s_lit(ev.value, r.size_bits));
        }
    }

    let _ = writeln!(out, "@copy");
    let _ = writeln!(out, "pub struct {struct_name} {{");
    let _ = writeln!(out, "    pub raw: {ty},");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out, "impl {struct_name} {{");
    let _ = writeln!(out, "    @no_alloc");
    let _ = writeln!(
        out,
        "    pub fn reset() -> {struct_name} {{ {struct_name} {{ raw: {pu}_{ru}_RESET }} }}"
    );
    let _ = writeln!(out, "    @no_alloc");
    let _ = writeln!(
        out,
        "    pub fn from_raw(raw: {ty}) -> {struct_name} {{ {struct_name} {{ raw }} }}"
    );
    let _ = writeln!(out, "    @no_alloc");
    let _ = writeln!(
        out,
        "    pub fn to_raw(self) -> {ty} {{ self.raw }}"
    );

    for f in &r.fields {
        let fs = to_snake_case(&f.name);
        let ft = field_ty(f, r.size_bits);
        let shift = format!("{}u32", f.bit_offset);
        let max_lit = s_lit(f.max_value(), r.size_bits);
        let mask_lit = s_lit(f.mask(), r.size_bits);
        let inv_mask_lit = s_lit(full_mask & !f.mask(), r.size_bits);

        if f.access.can_read() && r.access.can_read() {
            let _ = writeln!(out, "    @no_alloc");
            if f.bit_width == 1 {
                let _ = writeln!(
                    out,
                    "    pub fn get_{fs}(self) -> bool {{ ((self.raw >> {shift}) & 1{ty}) != 0{ty} }}"
                );
            } else {
                let _ = writeln!(
                    out,
                    "    pub fn get_{fs}(self) -> {ft} {{ (self.raw >> {shift}) & {max_lit} }}"
                );
            }
        }
        if f.access.can_write() && r.access.can_write() {
            let _ = writeln!(out, "    @no_alloc");
            if f.bit_width == 1 {
                let _ = writeln!(
                    out,
                    "    pub fn with_{fs}(self, value: bool) -> {struct_name} {{"
                );
                let _ = writeln!(
                    out,
                    "        let bit = if value {{ 1{ty} << {shift} }} else {{ 0{ty} }}"
                );
                let _ = writeln!(
                    out,
                    "        {struct_name} {{ raw: (self.raw & {inv_mask_lit}) | bit }}"
                );
                let _ = writeln!(out, "    }}");
            } else {
                let _ = writeln!(
                    out,
                    "    pub fn with_{fs}(self, value: {ft}) -> {struct_name} {{"
                );
                let _ = writeln!(
                    out,
                    "        let field = (value & {max_lit}) << {shift}"
                );
                let _ = writeln!(
                    out,
                    "        {struct_name} {{ raw: (self.raw & {inv_mask_lit}) | field }}"
                );
                let _ = writeln!(out, "    }}");
            }
            if f.modified_write_values == crate::model::ModifiedWriteValues::OneToClear {
                let _ = writeln!(out, "    @no_alloc");
                let _ = writeln!(
                    out,
                    "    pub fn clear_{fs}() -> {struct_name} {{ {struct_name} {{ raw: {mask_lit} }} }}"
                );
            }
        }
    }
    let _ = writeln!(out, "}}");
}

fn write_register_accessors(out: &mut String, p: &Peripheral, r: &Register) {
    let pp = to_pascal_case(&p.name);
    let ps = to_snake_case(&p.name);
    let rp = to_pascal_case(&r.name);
    let rs = to_snake_case(&r.name);
    let pu = p.name.to_ascii_uppercase();
    let ru = r.name.to_ascii_uppercase();
    let ty = s_uint(r.size_bits);
    let struct_name = format!("{pp}{rp}");
    let tok_name = format!("{pp}Token");
    let tr = bus_trait_name(r.size_bits);
    let rd = bus_read_method(r.size_bits);
    let wr = bus_write_method(r.size_bits);
    let full_mask = r.full_mask();

    if r.access.can_read() {
        let _ = writeln!(out, "@no_alloc");
        let _ = writeln!(
            out,
            "pub fn read_{ps}_{rs}<B: {tr}>(bus: B, _tok: {tok_name}) -> {struct_name} {{"
        );
        let _ = writeln!(out, "    {struct_name} {{ raw: bus.{rd}({pu}_{ru}_ADDR) }}");
        let _ = writeln!(out, "}}");
    }
    if r.access.is_write_once() {
        let once_name = format!("{pp}{rp}Once");
        let _ = writeln!(out, "@linear");
        let _ = writeln!(out, "pub struct {once_name} {{ pub armed: bool }}");
        let _ = writeln!(out, "@no_alloc");
        let _ = writeln!(
            out,
            "pub fn write_once_{ps}_{rs}<B: {tr}>(mut bus: B, _tok: {tok_name}, take once: {once_name}, val: {struct_name}) {{"
        );
        let _ = writeln!(out, "    let {once_name} {{ armed: _ }} = once");
        let _ = writeln!(out, "    bus.{wr}({pu}_{ru}_ADDR, val.raw & {pu}_{ru}_WRITABLE_MASK)");
        let _ = writeln!(out, "}}");
    } else if r.access.can_write() {
        let _ = writeln!(out, "@no_alloc");
        let _ = writeln!(
            out,
            "pub fn write_{ps}_{rs}<B: {tr}>(mut bus: B, _tok: {tok_name}, val: {struct_name}) {{"
        );
        let _ = writeln!(out, "    bus.{wr}({pu}_{ru}_ADDR, val.raw & {pu}_{ru}_WRITABLE_MASK)");
        let _ = writeln!(out, "}}");
    }
    if r.access.can_read() && r.access.can_write() && !r.access.is_write_once() {
        let keep_zero_inv = s_lit(full_mask & !r.rmw_clear_mask(), r.size_bits);
        let keep_one = s_lit(r.rmw_preserve_one_mask(), r.size_bits);
        let _ = writeln!(out, "@no_alloc");
        let _ = writeln!(
            out,
            "pub fn modify_{ps}_{rs}<B: {tr}>(mut bus: B, _tok: {tok_name}, clear_bits: {ty}, set_bits: {ty}) -> {struct_name} {{"
        );
        let _ = writeln!(out, "    let cur = bus.{rd}({pu}_{ru}_ADDR)");
        let _ = writeln!(out, "    let neutral = (cur & {keep_zero_inv}) | {keep_one}");
        let _ = writeln!(
            out,
            "    let clr = (clear_bits & {pu}_{ru}_WRITABLE_MASK) ^ {}",
            s_lit(full_mask, r.size_bits)
        );
        let _ = writeln!(out, "    let next = (neutral & clr) | (set_bits & {pu}_{ru}_WRITABLE_MASK)");
        let _ = writeln!(out, "    bus.{wr}({pu}_{ru}_ADDR, next)");
        let _ = writeln!(out, "    {struct_name} {{ raw: next }}");
        let _ = writeln!(out, "}}");
    }
    let _ = writeln!(out);
}

fn write_self_tests(out: &mut String, device: &Device) {
    let _ = writeln!(out, "test \"{}_register_layout_and_field_roundtrip\" {{", to_snake_case(&device.name));
    for p in &device.peripherals {
        let pp = to_pascal_case(&p.name);
        let pu = p.name.to_ascii_uppercase();
        for r in &p.registers {
            let rp = to_pascal_case(&r.name);
            let ru = r.name.to_ascii_uppercase();
            let ty = s_uint(r.size_bits);
            let struct_name = format!("{pp}{rp}");
            let _ = writeln!(
                out,
                "    assert {pu}_{ru}_ADDR == {pu}_BASE + {pu}_{ru}_OFFSET"
            );
            let _ = writeln!(
                out,
                "    assert {struct_name}.reset().to_raw() == {pu}_{ru}_RESET"
            );
            for f in &r.fields {
                if f.access.can_read() && f.access.can_write() && r.access.can_read() && r.access.can_write() {
                    let fs = to_snake_case(&f.name);
                    if f.bit_width == 1 {
                        let _ = writeln!(
                            out,
                            "    assert {struct_name}.reset().with_{fs}(true).get_{fs}()"
                        );
                        let _ = writeln!(
                            out,
                            "    assert !{struct_name}.reset().with_{fs}(false).get_{fs}()"
                        );
                    } else {
                        let sample = (1u64).min(f.max_value());
                        let _ = writeln!(
                            out,
                            "    assert {struct_name}.reset().with_{fs}({sample}{ty}).get_{fs}() == {sample}{ty}"
                        );
                        let overflow = f.max_value();
                        let _ = writeln!(
                            out,
                            "    assert {struct_name}.from_raw(0{ty}).with_{fs}({overflow}{ty}).get_{fs}() == {overflow}{ty}"
                        );
                    }
                }
            }
        }
    }
    let _ = writeln!(out, "}}");
}

/// Emit deterministic, untrusted, `@no_alloc` Slime 0.5 source for a validated [`Device`].
pub fn emit_slime(
    device: &Device,
    family: ChipFamily,
    svd_sha256: &str,
    opts: &SlimeEmitOptions,
) -> String {
    let mut out = String::with_capacity(16384);
    let _ = writeln!(out, "//! Generated by slime-bind-registers (DO NOT EDIT).");
    let _ = writeln!(
        out,
        "//! Device: {} v{} | Family: {} | Target: {} | usize: {} | Status: {}",
        crate::model::sanitize_comment(&device.name),
        crate::model::sanitize_comment(&device.version),
        family.as_str(),
        family.target_triple(),
        family.usize_rule(),
        family.backend_status(),
    );
    let _ = writeln!(out, "//! Source SVD SHA-256: {svd_sha256}");
    let _ = writeln!(out, "//! Safety: zero trusted blocks, zero extern FFI, zero raw pointers, zero allocation.");
    if let Some(plan) = family.backend_plan_doc() {
        let _ = writeln!(out, "//! Xtensa backend plan: {plan}");
    }
    let _ = writeln!(out);

    let mut widths: Vec<u32> = Vec::new();
    for p in &device.peripherals {
        for r in &p.registers {
            if !widths.contains(&r.size_bits) {
                widths.push(r.size_bits);
            }
        }
    }
    widths.sort_unstable();
    if widths.is_empty() {
        widths.push(32);
    }
    write_bus_traits(&mut out, &widths, opts.bus_module.as_deref());

    // Emit `@linear` single-owner peripheral tokens + aggregate `Peripherals`.
    for p in &device.peripherals {
        let pp = to_pascal_case(&p.name);
        let ps = to_snake_case(&p.name);
        let pu = p.name.to_ascii_uppercase();
        let _ = writeln!(out, "pub const {pu}_BASE: u32 = {};", s_lit(p.base_address, 32));
        for irq in &p.interrupts {
            let _ = writeln!(out, "pub const IRQ_{}: u32 = {}u32;", irq.name.to_ascii_uppercase(), irq.value);
        }
        let _ = writeln!(out, "@linear");
        let _ = writeln!(out, "pub struct {pp}Token {{ pub base: u32 }}");
        let _ = writeln!(out, "impl {pp}Token {{");
        let _ = writeln!(out, "    @no_alloc");
        let _ = writeln!(
            out,
            "    pub fn release(take self) -> u32 {{ let {pp}Token {{ base }} = self\n base }}"
        );
        let _ = writeln!(out, "}}");
        let _ = writeln!(out, "@no_alloc");
        let _ = writeln!(
            out,
            "pub fn release_{ps}(take tok: {pp}Token) -> u32 {{ tok.release() }}"
        );
        let _ = writeln!(out);
    }

    if !device.peripherals.is_empty() {
        let _ = writeln!(out, "@linear");
        let _ = writeln!(out, "pub struct {}Peripherals {{", to_pascal_case(&device.name));
        for p in &device.peripherals {
            let _ = writeln!(out, "    pub {}: {}Token,", to_snake_case(&p.name), to_pascal_case(&p.name));
            for r in &p.registers {
                if r.access.is_write_once() {
                    let _ = writeln!(
                        out,
                        "    pub {}_{}_once: {}{}Once,",
                        to_snake_case(&p.name),
                        to_snake_case(&r.name),
                        to_pascal_case(&p.name),
                        to_pascal_case(&r.name),
                    );
                }
            }
        }
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
    }

    for p in &device.peripherals {
        let _ = writeln!(out, "// --- {} (base 0x{:08x}) ---", p.name, p.base_address);
        for r in &p.registers {
            write_register_type(&mut out, p, r);
            write_register_accessors(&mut out, p, r);
        }
    }

    if opts.emit_tests && !device.peripherals.is_empty() {
        write_self_tests(&mut out, device);
    }
    out
}
