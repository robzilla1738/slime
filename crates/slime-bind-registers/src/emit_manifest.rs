//! Deterministic JSON manifest emitter describing validated peripherals and target metadata.

use std::fmt::Write;

use crate::model::{ChipFamily, Device};

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < '\u{20}' => {
                let _ = write!(&mut out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Emit a deterministic JSON manifest for the validated device and chip family.
pub fn emit_manifest_json(device: &Device, family: ChipFamily, svd_sha256: &str) -> String {
    let mut out = String::with_capacity(4096);
    let plan = match family.backend_plan_doc() {
        Some(p) => format!("\"{}\"", esc(p)),
        None => "null".to_owned(),
    };
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "  \"schema_version\": 1,");
    let _ = writeln!(out, "  \"device\": \"{}\",", esc(&device.name));
    let _ = writeln!(out, "  \"version\": \"{}\",", esc(&device.version));
    let _ = writeln!(out, "  \"chip_family\": \"{}\",", family.as_str());
    let _ = writeln!(out, "  \"target_triple\": \"{}\",", family.target_triple());
    let _ = writeln!(out, "  \"usize_rule\": \"{}\",", family.usize_rule());
    let _ = writeln!(out, "  \"backend_status\": \"{}\",", family.backend_status());
    let _ = writeln!(out, "  \"word_aligned_mmio_only\": {},", family.requires_word_aligned_mmio());
    let _ = writeln!(out, "  \"backend_plan_doc\": {plan},");
    let _ = writeln!(out, "  \"svd_sha256\": \"{svd_sha256}\",");
    let _ = writeln!(out, "  \"peripherals\": [");
    for (pi, p) in device.peripherals.iter().enumerate() {
        let _ = writeln!(out, "    {{");
        let _ = writeln!(out, "      \"name\": \"{}\",", esc(&p.name));
        let _ = writeln!(out, "      \"base_address\": \"0x{:08x}\",", p.base_address);
        let _ = writeln!(out, "      \"interrupts\": [");
        for (ii, irq) in p.interrupts.iter().enumerate() {
            let comma = if ii + 1 < p.interrupts.len() { "," } else { "" };
            let _ = writeln!(
                out,
                "        {{ \"name\": \"{}\", \"value\": {} }}{comma}",
                esc(&irq.name),
                irq.value
            );
        }
        let _ = writeln!(out, "      ],");
        let _ = writeln!(out, "      \"registers\": [");
        for (ri, r) in p.registers.iter().enumerate() {
            let comma = if ri + 1 < p.registers.len() { "," } else { "" };
            let _ = writeln!(
                out,
                "        {{ \"name\": \"{}\", \"offset\": \"0x{:x}\", \"addr\": \"0x{:08x}\", \"bits\": {}, \"access\": \"{}\", \"reset\": \"0x{:x}\", \"reserved_mask\": \"0x{:x}\", \"w1c_mask\": \"0x{:x}\", \"fields\": {} }}{comma}",
                esc(&r.name),
                r.address_offset,
                p.base_address + r.address_offset,
                r.size_bits,
                r.access.as_str(),
                r.reset_value,
                r.reserved_mask(),
                r.w1c_mask(),
                r.fields.len(),
            );
        }
        let _ = writeln!(out, "      ]");
        let comma = if pi + 1 < device.peripherals.len() { "," } else { "" };
        let _ = writeln!(out, "    }}{comma}");
    }
    let _ = writeln!(out, "  ]");
    let _ = writeln!(out, "}}");
    out
}
