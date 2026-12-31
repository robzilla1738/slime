//! CMSIS-SVD XML loader with `derivedFrom` inheritance, clusters, and `dim` expansion.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::{
    Access, BindError, Device, EnumValue, Field, Interrupt, ModifiedWriteValues, Peripheral,
    ReadAction, Register,
};
use crate::xml::{parse_xml, Element};

const MAX_DERIVE_DEPTH: usize = 16;
const MAX_DIM_COUNT: u32 = 4096;

#[derive(Clone, Copy, Debug)]
struct Defaults {
    size: u32,
    access: Access,
    reset_value: u64,
    reset_mask: u64,
    modified_write_values: ModifiedWriteValues,
    read_action: ReadAction,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            size: 32,
            access: Access::ReadWrite,
            reset_value: 0,
            reset_mask: 0xffff_ffff,
            modified_write_values: ModifiedWriteValues::Modify,
            read_action: ReadAction::None,
        }
    }
}

/// Parse a CMSIS-SVD integer literal (decimal, `0x`/`0X` hex, `0b`/`0B` binary, or `#` binary).
pub fn parse_svd_u64(raw: &str, context: &str) -> Result<u64, BindError> {
    let s = raw.trim().replace('_', "");
    if s.is_empty() {
        return Err(BindError::new("SVD001", context, "empty integer literal"));
    }
    let parsed = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else if let Some(bin) = s
        .strip_prefix("0b")
        .or_else(|| s.strip_prefix("0B"))
        .or_else(|| s.strip_prefix('#'))
    {
        u64::from_str_radix(bin, 2)
    } else {
        s.parse::<u64>()
    };
    parsed.map_err(|_| {
        BindError::new("SVD001", context, format!("invalid SVD integer `{raw}`"))
    })
}

fn parse_u32(raw: &str, context: &str) -> Result<u32, BindError> {
    let v = parse_svd_u64(raw, context)?;
    u32::try_from(v).map_err(|_| {
        BindError::new(
            "SVD001",
            context,
            format!("integer `{raw}` exceeds 32-bit range"),
        )
    })
}

fn parse_defaults(elem: &Element, base: Defaults, context: &str) -> Result<Defaults, BindError> {
    let size = match elem.child_text("size") {
        Some(t) => parse_u32(t, &format!("{context}.size"))?,
        None => base.size,
    };
    let access = match elem.child_text("access") {
        Some(t) => Access::parse(t).ok_or_else(|| {
            BindError::new("SVD001", format!("{context}.access"), format!("invalid access `{t}`"))
        })?,
        None => base.access,
    };
    let reset_value = match elem.child_text("resetValue") {
        Some(t) => parse_svd_u64(t, &format!("{context}.resetValue"))?,
        None => base.reset_value,
    };
    let reset_mask = match elem.child_text("resetMask") {
        Some(t) => parse_svd_u64(t, &format!("{context}.resetMask"))?,
        None => base.reset_mask,
    };
    let modified_write_values = match elem.child_text("modifiedWriteValues") {
        Some(t) => ModifiedWriteValues::parse(t).ok_or_else(|| {
            BindError::new(
                "SVD001",
                format!("{context}.modifiedWriteValues"),
                format!("invalid modifiedWriteValues `{t}`"),
            )
        })?,
        None => base.modified_write_values,
    };
    let read_action = match elem.child_text("readAction") {
        Some(t) => ReadAction::parse(t).ok_or_else(|| {
            BindError::new(
                "SVD001",
                format!("{context}.readAction"),
                format!("invalid readAction `{t}`"),
            )
        })?,
        None => base.read_action,
    };
    Ok(Defaults {
        size,
        access,
        reset_value,
        reset_mask,
        modified_write_values,
        read_action,
    })
}

fn expand_dim_names(elem: &Element, pattern: &str, context: &str) -> Result<(u32, u64, Vec<String>), BindError> {
    let Some(dim_raw) = elem.child_text("dim") else {
        return Ok((1, 0, vec![pattern.to_owned()]));
    };
    let dim = parse_u32(dim_raw, &format!("{context}.dim"))?;
    if dim == 0 || dim > MAX_DIM_COUNT {
        return Err(BindError::new(
            "SVD001",
            format!("{context}.dim"),
            format!("dim={dim} must be in 1..={MAX_DIM_COUNT}"),
        ));
    }
    let inc_raw = elem.child_text("dimIncrement").ok_or_else(|| {
        BindError::new("SVD001", context, "dim requires dimIncrement")
    })?;
    let inc = parse_svd_u64(inc_raw, &format!("{context}.dimIncrement"))?;
    if !pattern.contains("%s") {
        return Err(BindError::new(
            "SVD001",
            context,
            format!("dim name `{pattern}` must contain `%s` placeholder"),
        ));
    }
    let indices: Vec<String> = if let Some(idx_spec) = elem.child_text("dimIndex") {
        if let Some((start_s, end_s)) = idx_spec.split_once('-') {
            let start = start_s.trim().parse::<u32>().map_err(|_| {
                BindError::new("SVD001", context, format!("invalid dimIndex range `{idx_spec}`"))
            })?;
            let end = end_s.trim().parse::<u32>().map_err(|_| {
                BindError::new("SVD001", context, format!("invalid dimIndex range `{idx_spec}`"))
            })?;
            let span = end
                .checked_sub(start)
                .and_then(|d| d.checked_add(1))
                .ok_or_else(|| {
                    BindError::new("SVD001", context, format!("dimIndex range `{idx_spec}` overflows u32"))
                })?;
            if span != dim {
                return Err(BindError::new(
                    "SVD001",
                    context,
                    format!("dimIndex `{idx_spec}` does not match dim={dim}"),
                ));
            }
            (start..=end).map(|i| i.to_string()).collect()
        } else {
            let parts: Vec<String> = idx_spec
                .split(',')
                .map(|p| p.trim().to_owned())
                .filter(|p| !p.is_empty())
                .collect();
            if parts.len() != dim as usize {
                return Err(BindError::new(
                    "SVD001",
                    context,
                    format!("dimIndex `{idx_spec}` has {} entries, expected {dim}", parts.len()),
                ));
            }
            parts
        }
    } else {
        (0..dim).map(|i| i.to_string()).collect()
    };
    let names = indices
        .into_iter()
        .map(|idx| pattern.replace("%s", &idx))
        .collect();
    Ok((dim, inc, names))
}

fn parse_bit_range(elem: &Element, context: &str) -> Result<(u32, u32), BindError> {
    if let (Some(off_s), Some(w_s)) = (elem.child_text("bitOffset"), elem.child_text("bitWidth")) {
        return Ok((
            parse_u32(off_s, &format!("{context}.bitOffset"))?,
            parse_u32(w_s, &format!("{context}.bitWidth"))?,
        ));
    }
    if let (Some(lsb_s), Some(msb_s)) = (elem.child_text("lsb"), elem.child_text("msb")) {
        let lsb = parse_u32(lsb_s, &format!("{context}.lsb"))?;
        let msb = parse_u32(msb_s, &format!("{context}.msb"))?;
        let width = msb
            .checked_sub(lsb)
            .and_then(|d| d.checked_add(1))
            .ok_or_else(|| {
                BindError::new("SVD014", context, format!("msb ({msb}) / lsb ({lsb}) bit width invalid or overflows u32"))
            })?;
        return Ok((lsb, width));
    }
    if let Some(range) = elem.child_text("bitRange") {
        let inner = range
            .trim()
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .ok_or_else(|| {
                BindError::new("SVD014", context, format!("invalid bitRange `{range}` (expected [msb:lsb])"))
            })?;
        let (msb_s, lsb_s) = inner.split_once(':').ok_or_else(|| {
            BindError::new("SVD014", context, format!("invalid bitRange `{range}` (expected [msb:lsb])"))
        })?;
        let msb = parse_u32(msb_s, &format!("{context}.bitRange"))?;
        let lsb = parse_u32(lsb_s, &format!("{context}.bitRange"))?;
        let width = msb
            .checked_sub(lsb)
            .and_then(|d| d.checked_add(1))
            .ok_or_else(|| {
                BindError::new("SVD014", context, format!("bitRange `{range}` width invalid or overflows u32"))
            })?;
        return Ok((lsb, width));
    }
    Err(BindError::new(
        "SVD014",
        context,
        "field missing bitOffset/bitWidth, lsb/msb, or bitRange",
    ))
}

fn parse_field(elem: &Element, reg_defaults: Defaults, reg_ctx: &str) -> Result<Field, BindError> {
    let name = elem
        .child_text("name")
        .ok_or_else(|| BindError::new("SVD001", reg_ctx, "field missing <name>"))?
        .to_owned();
    let ctx = format!("{reg_ctx}.{name}");
    let description = elem.child_text("description").unwrap_or("").to_owned();
    let (bit_offset, bit_width) = parse_bit_range(elem, &ctx)?;
    let d = parse_defaults(elem, reg_defaults, &ctx)?;
    let mut enum_values = Vec::new();
    for evs in elem.children_named("enumeratedValues") {
        for ev in evs.children_named("enumeratedValue") {
            let Some(ev_name) = ev.child_text("name") else {
                continue;
            };
            let Some(val_raw) = ev.child_text("value") else {
                continue;
            };
            let is_binary_pattern = val_raw
                .strip_prefix('#')
                .or_else(|| val_raw.strip_prefix("0b"))
                .or_else(|| val_raw.strip_prefix("0B"))
                .is_some_and(|bits| {
                    (bits.contains('x') || bits.contains('X'))
                        && bits.chars().all(|c| matches!(c, '0' | '1' | 'x' | 'X' | '_'))
                });
            if is_binary_pattern {
                // Binary don't-care bit patterns are documentation entries, not single constants.
                continue;
            }
            let value = parse_svd_u64(val_raw, &format!("{ctx}.{ev_name}.value"))?;
            enum_values.push(EnumValue {
                name: ev_name.to_owned(),
                description: ev.child_text("description").unwrap_or("").to_owned(),
                value,
            });
        }
    }
    Ok(Field {
        name,
        description,
        bit_offset,
        bit_width,
        access: d.access,
        modified_write_values: d.modified_write_values,
        read_action: d.read_action,
        enum_values,
    })
}

fn parse_registers_container(
    container: &Element,
    defaults: Defaults,
    base_offset: u64,
    prefix: &str,
    periph_ctx: &str,
    raw_regs: &BTreeMap<String, Register>,
    out: &mut Vec<Register>,
) -> Result<(), BindError> {
    let mut local_templates = raw_regs.clone();
    for child in &container.children {
        match child.name.as_str() {
            "register" => {
                let raw_name = child
                    .child_text("name")
                    .ok_or_else(|| BindError::new("SVD001", periph_ctx, "register missing <name>"))?;
                let ctx = format!("{periph_ctx}.{prefix}{raw_name}");
                let offset_raw = child.child_text("addressOffset").ok_or_else(|| {
                    BindError::new("SVD001", &ctx, "register missing <addressOffset>")
                })?;
                let rel_offset = parse_svd_u64(offset_raw, &format!("{ctx}.addressOffset"))?;
                let inherited = match child.attr("derivedFrom") {
                    Some(target) => local_templates
                        .get(target)
                        .or_else(|| raw_regs.get(target))
                        .ok_or_else(|| {
                            BindError::new(
                                "SVD019",
                                &ctx,
                                format!("register derivedFrom `{target}` not found"),
                            )
                        })?
                        .clone(),
                    None => Register {
                        name: String::new(),
                        description: String::new(),
                        address_offset: 0,
                        size_bits: defaults.size,
                        access: defaults.access,
                        reset_value: defaults.reset_value,
                        reset_mask: defaults.reset_mask,
                        alternate_group: None,
                        alternate_register: None,
                        modified_write_values: defaults.modified_write_values,
                        read_action: defaults.read_action,
                        fields: Vec::new(),
                    },
                };
                let base_d = Defaults {
                    size: inherited.size_bits,
                    access: inherited.access,
                    reset_value: inherited.reset_value,
                    reset_mask: inherited.reset_mask,
                    modified_write_values: inherited.modified_write_values,
                    read_action: inherited.read_action,
                };
                let d = parse_defaults(child, base_d, &ctx)?;
                let mut fields = if child.child("fields").is_some() {
                    let mut fs = Vec::new();
                    if let Some(fcont) = child.child("fields") {
                        for fe in fcont.children_named("field") {
                            fs.push(parse_field(fe, d, &ctx)?);
                        }
                    }
                    fs
                } else {
                    inherited.fields.clone()
                };
                fields.sort_by_key(|f| f.bit_offset);
                let description = child
                    .child_text("description")
                    .map(str::to_owned)
                    .unwrap_or(inherited.description);
                let alternate_group = child
                    .child_text("alternateGroup")
                    .map(str::to_owned)
                    .or(inherited.alternate_group);
                let alternate_register = child
                    .child_text("alternateRegister")
                    .map(str::to_owned)
                    .or(inherited.alternate_register);

                let (dim, inc, names) = expand_dim_names(child, raw_name, &ctx)?;
                for i in 0..dim {
                    let full_name = format!("{prefix}{}", names[i as usize]);
                    let off = inc
                        .checked_mul(u64::from(i))
                        .and_then(|delta| base_offset.checked_add(rel_offset)?.checked_add(delta))
                        .ok_or_else(|| {
                            BindError::new("SVD008", &ctx, "register offset overflow")
                        })?;
                    let reg = Register {
                        name: full_name.clone(),
                        description: description.clone(),
                        address_offset: off,
                        size_bits: d.size,
                        access: d.access,
                        reset_value: d.reset_value,
                        reset_mask: d.reset_mask,
                        alternate_group: alternate_group.clone(),
                        alternate_register: alternate_register.clone(),
                        modified_write_values: d.modified_write_values,
                        read_action: d.read_action,
                        fields: fields.clone(),
                    };
                    local_templates.insert(full_name.clone(), reg.clone());
                    local_templates.insert(names[i as usize].clone(), reg.clone());
                    out.push(reg);
                }
            }
            "cluster" => {
                let raw_name = child
                    .child_text("name")
                    .ok_or_else(|| BindError::new("SVD001", periph_ctx, "cluster missing <name>"))?;
                let ctx = format!("{periph_ctx}.{prefix}{raw_name}");
                let offset_raw = child.child_text("addressOffset").ok_or_else(|| {
                    BindError::new("SVD001", &ctx, "cluster missing <addressOffset>")
                })?;
                let rel_offset = parse_svd_u64(offset_raw, &format!("{ctx}.addressOffset"))?;
                let d = parse_defaults(child, defaults, &ctx)?;
                let (dim, inc, names) = expand_dim_names(child, raw_name, &ctx)?;
                for i in 0..dim {
                    let cluster_prefix = format!("{prefix}{}_", names[i as usize]);
                    let off = inc
                        .checked_mul(u64::from(i))
                        .and_then(|delta| base_offset.checked_add(rel_offset)?.checked_add(delta))
                        .ok_or_else(|| {
                            BindError::new("SVD008", &ctx, "cluster offset overflow")
                        })?;
                    parse_registers_container(
                        child,
                        d,
                        off,
                        &cluster_prefix,
                        periph_ctx,
                        &local_templates,
                        out,
                    )?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn resolve_periph_derived<'a>(
    name: &str,
    by_name: &BTreeMap<String, &'a Element>,
) -> Result<Vec<&'a Element>, BindError> {
    let mut chain = Vec::new();
    let mut seen = BTreeSet::new();
    let mut cur = name.to_owned();
    for _ in 0..=MAX_DERIVE_DEPTH {
        if !seen.insert(cur.clone()) {
            return Err(BindError::new(
                "SVD019",
                name,
                format!("cyclic peripheral derivedFrom chain involving `{cur}`"),
            ));
        }
        let elem = by_name.get(&cur).ok_or_else(|| {
            BindError::new(
                "SVD019",
                name,
                format!("peripheral derivedFrom target `{cur}` does not exist"),
            )
        })?;
        chain.push(*elem);
        if let Some(parent) = elem.attr("derivedFrom") {
            cur = parent.to_owned();
        } else {
            chain.reverse();
            return Ok(chain);
        }
    }
    Err(BindError::new(
        "SVD019",
        name,
        format!("peripheral derivedFrom chain exceeds max depth ({MAX_DERIVE_DEPTH})"),
    ))
}

/// Parse a CMSIS-SVD XML string into a normalized [`Device`] (run [`crate::validate_device`] next).
pub fn parse_svd(xml_text: &str) -> Result<Device, BindError> {
    let root = parse_xml(xml_text).map_err(|e| BindError::new("SVD001", "xml", e.to_string()))?;
    if root.name != "device" {
        return Err(BindError::new(
            "SVD001",
            &root.name,
            format!("expected root `<device>` element, found `<{}>`", root.name),
        ));
    }
    let name = root
        .child_text("name")
        .ok_or_else(|| BindError::new("SVD001", "device", "missing <name>"))?
        .to_owned();
    let version = root.child_text("version").unwrap_or("0.0").to_owned();
    let description = root.child_text("description").unwrap_or("").to_owned();
    let cpu_name = root
        .child("cpu")
        .and_then(|c| c.child_text("name"))
        .map(str::to_owned);
    let address_unit_bits = match root.child_text("addressUnitBits") {
        Some(t) => parse_u32(t, "device.addressUnitBits")?,
        None => 8,
    };
    let width = match root.child_text("width") {
        Some(t) => parse_u32(t, "device.width")?,
        None => 32,
    };
    let dev_defaults = parse_defaults(&root, Defaults::default(), "device")?;

    let periphs_elem = root
        .child("peripherals")
        .ok_or_else(|| BindError::new("SVD001", "device", "missing <peripherals>"))?;
    let mut raw_elems: Vec<&Element> = Vec::new();
    let mut by_name: BTreeMap<String, &Element> = BTreeMap::new();
    for pe in periphs_elem.children_named("peripheral") {
        let pname = pe
            .child_text("name")
            .ok_or_else(|| BindError::new("SVD001", "peripheral", "missing <name>"))?;
        if by_name.contains_key(pname) {
            return Err(BindError::new(
                "SVD004",
                pname,
                format!("duplicate peripheral `{pname}`"),
            ));
        }
        by_name.insert(pname.to_owned(), pe);
        raw_elems.push(pe);
    }

    let mut peripherals = Vec::with_capacity(raw_elems.len());
    for pe in raw_elems {
        let pname = pe.child_text("name").unwrap_or("");
        let chain = resolve_periph_derived(pname, &by_name)?;
        let base_address_raw = pe.child_text("baseAddress").ok_or_else(|| {
            BindError::new("SVD001", pname, "peripheral missing <baseAddress>")
        })?;
        let base_address = parse_svd_u64(base_address_raw, &format!("{pname}.baseAddress"))?;
        let mut group_name = None;
        let mut pdesc = String::new();
        let mut span_bytes = None;
        let mut interrupts = Vec::new();
        let mut d = dev_defaults;
        let mut reg_container: Option<&Element> = None;

        for ancestor in &chain {
            d = parse_defaults(ancestor, d, pname)?;
            if let Some(g) = ancestor.child_text("groupName") {
                group_name = Some(g.to_owned());
            }
            if let Some(desc) = ancestor.child_text("description") {
                pdesc = desc.to_owned();
            }
            if let Some(ab) = ancestor.child("addressBlock") {
                if let Some(sz) = ab.child_text("size") {
                    span_bytes = Some(parse_svd_u64(sz, &format!("{pname}.addressBlock.size"))?);
                }
            }
            if ancestor.child("registers").is_some() {
                reg_container = ancestor.child("registers");
            }
        }
        for irq_elem in pe.children_named("interrupt") {
            let iname = irq_elem.child_text("name").ok_or_else(|| {
                BindError::new("SVD001", pname, "interrupt missing <name>")
            })?;
            let val_s = irq_elem.child_text("value").ok_or_else(|| {
                BindError::new("SVD001", format!("{pname}.{iname}"), "interrupt missing <value>")
            })?;
            interrupts.push(Interrupt {
                name: iname.to_owned(),
                description: irq_elem.child_text("description").unwrap_or("").to_owned(),
                value: parse_u32(val_s, &format!("{pname}.{iname}.value"))?,
            });
        }
        let mut registers = Vec::new();
        if let Some(rc) = reg_container {
            parse_registers_container(rc, d, 0, "", pname, &BTreeMap::new(), &mut registers)?;
        }
        peripherals.push(Peripheral {
            name: pname.to_owned(),
            group_name,
            description: pdesc,
            base_address,
            span_bytes,
            interrupts,
            registers,
        });
    }

    Ok(Device {
        name,
        version,
        description,
        cpu_name,
        address_unit_bits,
        width,
        default_size: dev_defaults.size,
        default_access: dev_defaults.access,
        default_reset_value: dev_defaults.reset_value,
        default_reset_mask: dev_defaults.reset_mask,
        peripherals,
    })
}
