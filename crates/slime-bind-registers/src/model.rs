//! Normalized register model and target-family validation rules.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Supported embedded chip families for register binding generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChipFamily {
    /// ARM Cortex-M family (e.g., MPS2-AN386 Cortex-M4, STM32).
    ArmCortexM,
    /// 32-bit RISC-V family (e.g., SiFive FE310).
    Riscv32,
    /// Espressif Xtensa LX6 (ESP32) — planned backend, word-aligned MMIO rules enforced.
    XtensaLx6,
    /// Espressif Xtensa LX7 (ESP32-S3) — planned backend, word-aligned MMIO rules enforced.
    XtensaLx7,
}

impl ChipFamily {
    /// Parse a CLI architecture selector name.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "arm" | "arm-cortex-m" | "cortex-m" | "cortex-m4" | "thumbv7em" | "mps2-an386" => {
                Some(Self::ArmCortexM)
            }
            "riscv" | "riscv32" | "rv32" | "fe310" | "sifive_e" => Some(Self::Riscv32),
            "xtensa" | "xtensa-lx6" | "esp32" => Some(Self::XtensaLx6),
            "xtensa-lx7" | "esp32s3" | "esp32-s3" => Some(Self::XtensaLx7),
            _ => None,
        }
    }

    /// Canonical short name for reports and headers.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ArmCortexM => "arm-cortex-m",
            Self::Riscv32 => "riscv32",
            Self::XtensaLx6 => "xtensa-lx6",
            Self::XtensaLx7 => "xtensa-lx7",
        }
    }

    /// Corresponding Slime LLVM target triple.
    pub fn target_triple(self) -> &'static str {
        match self {
            Self::ArmCortexM => "thumbv7em-none-eabihf",
            Self::Riscv32 => "riscv32-unknown-none-elf",
            Self::XtensaLx6 => "xtensa-esp32-none-elf",
            Self::XtensaLx7 => "xtensa-esp32s3-none-elf",
        }
    }

    /// `usize` width rule matching `crates/slime-llvm/src/targets/mod.rs`.
    pub fn usize_rule(self) -> &'static str {
        "slime-usize-w32-v1"
    }

    /// Backend qualification tier matching `crates/slime-llvm/src/targets/mod.rs`.
    pub fn backend_status(self) -> &'static str {
        match self {
            Self::ArmCortexM | Self::Riscv32 => "tier3",
            Self::XtensaLx6 | Self::XtensaLx7 => "planned",
        }
    }

    /// True when the bus requires strictly 32-bit aligned MMIO accesses (Xtensa IRAM/peri bus).
    pub fn requires_word_aligned_mmio(self) -> bool {
        matches!(self, Self::XtensaLx6 | Self::XtensaLx7)
    }

    /// Address width in bits.
    pub fn address_bits(self) -> u32 {
        32
    }

    /// Optional backend plan reference for planned targets.
    pub fn backend_plan_doc(self) -> Option<&'static str> {
        match self {
            Self::XtensaLx6 | Self::XtensaLx7 => {
                Some("packages/hal/xtensa/README.md (and docs/v0.1.0/evidence/orders/P08/xtensa-backend-plan.md)")
            }
            Self::ArmCortexM | Self::Riscv32 => None,
        }
    }
}

/// SVD access permission for a register or bitfield.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    /// Readable only; no write or read-modify-write helper may be generated.
    ReadOnly,
    /// Write only; no read or read-modify-write helper may be generated.
    WriteOnly,
    /// Both readable and writable.
    ReadWrite,
    /// Single write only; consumes a linear write-once token.
    WriteOnce,
    /// Readable, single write only; consumes a linear write-once token on write.
    ReadWriteOnce,
}

impl Access {
    /// Parse an SVD `<access>` string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "read-only" => Some(Self::ReadOnly),
            "write-only" => Some(Self::WriteOnly),
            "read-write" => Some(Self::ReadWrite),
            "writeOnce" => Some(Self::WriteOnce),
            "read-writeOnce" => Some(Self::ReadWriteOnce),
            _ => None,
        }
    }

    /// Canonical SVD string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WriteOnly => "write-only",
            Self::ReadWrite => "read-write",
            Self::WriteOnce => "writeOnce",
            Self::ReadWriteOnce => "read-writeOnce",
        }
    }

    /// True when reads are permitted.
    pub fn can_read(self) -> bool {
        matches!(self, Self::ReadOnly | Self::ReadWrite | Self::ReadWriteOnce)
    }

    /// True when writes are permitted.
    pub fn can_write(self) -> bool {
        matches!(
            self,
            Self::WriteOnly | Self::ReadWrite | Self::WriteOnce | Self::ReadWriteOnce
        )
    }

    /// True when writing consumes a write-once linear capability.
    pub fn is_write_once(self) -> bool {
        matches!(self, Self::WriteOnce | Self::ReadWriteOnce)
    }
}

/// SVD `<modifiedWriteValues>` semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModifiedWriteValues {
    /// Normal overwrite.
    Modify,
    /// Writing 1 clears the bit (`w1c`).
    OneToClear,
    /// Writing 0 clears the bit (`w0c`).
    ZeroToClear,
    /// Writing 1 sets the bit (`w1s`).
    OneToSet,
    /// Writing 0 sets the bit (`w0s`).
    ZeroToSet,
    /// Writing 1 toggles the bit.
    OneToToggle,
    /// Writing 0 toggles the bit.
    ZeroToToggle,
    /// Any write clears the field.
    Clear,
    /// Any write sets the field.
    Set,
}

impl ModifiedWriteValues {
    /// Parse an SVD `<modifiedWriteValues>` string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "modify" => Some(Self::Modify),
            "oneToClear" => Some(Self::OneToClear),
            "zeroToClear" => Some(Self::ZeroToClear),
            "oneToSet" => Some(Self::OneToSet),
            "zeroToSet" => Some(Self::ZeroToSet),
            "oneToToggle" => Some(Self::OneToToggle),
            "zeroToToggle" => Some(Self::ZeroToToggle),
            "clear" => Some(Self::Clear),
            "set" => Some(Self::Set),
            _ => None,
        }
    }

    /// Safe neutral value written to this bit position during RMW when not explicitly targeted.
    pub fn rmw_neutral_one(self) -> bool {
        matches!(self, Self::ZeroToClear | Self::ZeroToSet | Self::ZeroToToggle)
    }

    /// True when writing 1 does NOT preserve the current bit value on RMW.
    pub fn is_side_effect_on_rmw(self) -> bool {
        !matches!(self, Self::Modify)
    }
}

/// SVD `<readAction>` side-effect semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReadAction {
    /// Pure read without side effect.
    None,
    /// Reading clears the register/field.
    Clear,
    /// Reading sets the register/field.
    Set,
    /// Reading modifies the register/field.
    Modify,
    /// Reading triggers an external modification.
    ModifyExternal,
}

impl ReadAction {
    /// Parse an SVD `<readAction>` string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "clear" => Some(Self::Clear),
            "set" => Some(Self::Set),
            "modify" => Some(Self::Modify),
            "modifyExternal" => Some(Self::ModifyExternal),
            _ => None,
        }
    }
}

/// Normalized device description parsed from a CMSIS-SVD file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// Device name.
    pub name: String,
    /// Vendor/device version string.
    pub version: String,
    /// Human-readable description.
    pub description: String,
    /// CPU core name (if declared in `<cpu><name>`).
    pub cpu_name: Option<String>,
    /// Default address unit bits (normally 8).
    pub address_unit_bits: u32,
    /// Default register bus width in bits (normally 32).
    pub width: u32,
    /// Default register size in bits.
    pub default_size: u32,
    /// Default register access permission.
    pub default_access: Access,
    /// Default register reset value.
    pub default_reset_value: u64,
    /// Default register reset mask.
    pub default_reset_mask: u64,
    /// Ordered list of validated peripherals.
    pub peripherals: Vec<Peripheral>,
}

/// A hardware peripheral block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peripheral {
    /// Peripheral identifier (e.g., `UART0`).
    pub name: String,
    /// Optional peripheral group name.
    pub group_name: Option<String>,
    /// Description.
    pub description: String,
    /// Base MMIO address.
    pub base_address: u64,
    /// Declared address block span in bytes (if present).
    pub span_bytes: Option<u64>,
    /// Interrupt lines owned by this peripheral.
    pub interrupts: Vec<Interrupt>,
    /// Flattened registers (including expanded clusters and `dim` arrays).
    pub registers: Vec<Register>,
}

/// Interrupt vector assignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interrupt {
    /// Interrupt name.
    pub name: String,
    /// Description.
    pub description: String,
    /// IRQ number.
    pub value: u32,
}

/// A single validated hardware register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Register {
    /// Register identifier (unique within its peripheral).
    pub name: String,
    /// Description.
    pub description: String,
    /// Byte offset from peripheral `base_address`.
    pub address_offset: u64,
    /// Register width in bits (`8`, `16`, `32`, or `64`).
    pub size_bits: u32,
    /// Effective access permission.
    pub access: Access,
    /// Reset value.
    pub reset_value: u64,
    /// Reset mask.
    pub reset_mask: u64,
    /// Optional alternate register group (permits intentional offset aliasing).
    pub alternate_group: Option<String>,
    /// Optional alternate register base name.
    pub alternate_register: Option<String>,
    /// Modified write semantics at register level.
    pub modified_write_values: ModifiedWriteValues,
    /// Read side-effect semantics at register level.
    pub read_action: ReadAction,
    /// Validated bitfields sorted by ascending `bit_offset`.
    pub fields: Vec<Field>,
}

impl Register {
    /// Full mask covering `size_bits` (e.g., `0xffff_ffff` for 32-bit).
    pub fn full_mask(&self) -> u64 {
        mask_for_width(self.size_bits)
    }

    /// Mask of bits covered by declared fields.
    pub fn defined_mask(&self) -> u64 {
        self.fields
            .iter()
            .fold(0u64, |acc, f| acc | f.mask())
    }

    /// Mask of reserved bits (not covered by any declared field).
    pub fn reserved_mask(&self) -> u64 {
        self.full_mask() & !self.defined_mask()
    }

    /// Mask of bits safe to read.
    pub fn readable_mask(&self) -> u64 {
        if self.fields.is_empty() {
            if self.access.can_read() { self.full_mask() } else { 0 }
        } else {
            self.fields
                .iter()
                .filter(|f| f.access.can_read())
                .fold(0u64, |acc, f| acc | f.mask())
        }
    }

    /// Mask of bits safe to write.
    pub fn writable_mask(&self) -> u64 {
        if self.fields.is_empty() {
            if self.access.can_write() { self.full_mask() } else { 0 }
        } else {
            self.fields
                .iter()
                .filter(|f| f.access.can_write())
                .fold(0u64, |acc, f| acc | f.mask())
        }
    }

    /// Mask of bits that are write-1-to-clear (`w1c`) so RMW helpers keep them zero.
    pub fn w1c_mask(&self) -> u64 {
        if self.fields.is_empty() {
            if self.modified_write_values == ModifiedWriteValues::OneToClear {
                self.full_mask()
            } else {
                0
            }
        } else {
            self.fields
                .iter()
                .filter(|f| f.modified_write_values == ModifiedWriteValues::OneToClear)
                .fold(0u64, |acc, f| acc | f.mask())
        }
    }

    /// Mask of bits that are write-0-to-clear (`w0c`) / zero-action so RMW helpers keep them one.
    pub fn rmw_preserve_one_mask(&self) -> u64 {
        if self.fields.is_empty() {
            if self.modified_write_values.rmw_neutral_one() {
                self.full_mask()
            } else {
                0
            }
        } else {
            self.fields
                .iter()
                .filter(|f| f.modified_write_values.rmw_neutral_one())
                .fold(0u64, |acc, f| acc | f.mask())
        }
    }

    /// Mask of all bits with modified-write side effects cleared to zero on RMW.
    pub fn rmw_clear_mask(&self) -> u64 {
        if self.fields.is_empty() {
            if self.modified_write_values.is_side_effect_on_rmw()
                && !self.modified_write_values.rmw_neutral_one()
            {
                self.full_mask()
            } else {
                0
            }
        } else {
            self.fields
                .iter()
                .filter(|f| {
                    f.modified_write_values.is_side_effect_on_rmw()
                        && !f.modified_write_values.rmw_neutral_one()
                })
                .fold(0u64, |acc, f| acc | f.mask())
        }
    }
}

/// A validated register bitfield.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// Field name (unique within its register).
    pub name: String,
    /// Description.
    pub description: String,
    /// LSB offset (`0..size_bits`).
    pub bit_offset: u32,
    /// Width in bits (`1..=size_bits`).
    pub bit_width: u32,
    /// Effective field access permission.
    pub access: Access,
    /// Modified write semantics.
    pub modified_write_values: ModifiedWriteValues,
    /// Read action semantics.
    pub read_action: ReadAction,
    /// Optional enumerated values.
    pub enum_values: Vec<EnumValue>,
}

impl Field {
    /// Shifted bitmask covering this field inside its register.
    pub fn mask(&self) -> u64 {
        mask_for_width(self.bit_width) << self.bit_offset
    }

    /// Unshifted maximum value fitting in this field.
    pub fn max_value(&self) -> u64 {
        mask_for_width(self.bit_width)
    }
}

/// Named constant value for a bitfield.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumValue {
    /// Constant identifier.
    pub name: String,
    /// Description.
    pub description: String,
    /// Numeric value fitting inside `bit_width`.
    pub value: u64,
}

/// Structured validation or parse error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindError {
    /// Stable diagnostic code (`SVD001`..`SVD019`).
    pub code: &'static str,
    /// Context path (e.g., `UART0.SR.TXE`).
    pub context: String,
    /// Actionable message.
    pub message: String,
}

impl BindError {
    /// Construct a new error.
    pub fn new(code: &'static str, context: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code,
            context: context.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}: {}", self.code, self.context, self.message)
    }
}

impl std::error::Error for BindError {}

/// Compute `(1 << width) - 1` safely for `width <= 64`.
pub fn mask_for_width(width: u32) -> u64 {
    match width {
        0 => 0,
        64 => u64::MAX,
        w if w < 64 => (1u64 << w) - 1,
        _ => u64::MAX,
    }
}

/// Check that `ident` is a valid ASCII identifier (`[A-Za-z_][A-Za-z0-9_]*`).
pub fn is_valid_ident(ident: &str) -> bool {
    let mut chars = ident.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Convert `CamelCase`/`UPPER_SNAKE` names to `snake_case`, avoiding Slime/C keywords.
pub fn to_snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let chars: Vec<char> = name.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if ch == '-' || ch == ' ' {
            if !out.ends_with('_') && !out.is_empty() {
                out.push('_');
            }
            continue;
        }
        if ch.is_ascii_uppercase() {
            let prev_lower_or_digit =
                i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
            let next_lower = chars.get(i + 1).is_some_and(|c| c.is_ascii_lowercase());
            let prev_upper = i > 0 && chars[i - 1].is_ascii_uppercase();
            if !out.is_empty() && !out.ends_with('_') && (prev_lower_or_digit || (prev_upper && next_lower)) {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch.to_ascii_lowercase());
        }
    }
    escape_keyword(out)
}

/// Convert `snake_case`/`UPPER_SNAKE` names to `PascalCase`.
pub fn to_pascal_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut cap_next = true;
    for ch in name.chars() {
        if matches!(ch, '_' | '-' | ' ') {
            cap_next = true;
        } else if cap_next {
            out.push(ch.to_ascii_uppercase());
            cap_next = false;
        } else {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

fn escape_keyword(s: String) -> String {
    const RESERVED: &[&str] = &[
        "fn", "let", "mut", "if", "else", "for", "in", "while", "loop", "match", "return",
        "break", "continue", "struct", "enum", "trait", "impl", "pub", "mod", "use", "const",
        "type", "where", "self", "Self", "true", "false", "take", "view", "from", "extern",
        "defer", "errdefer", "assert", "test", "int", "register", "volatile", "switch", "case",
        "default", "static", "void",
    ];
    if RESERVED.contains(&s.as_str()) {
        format!("{s}_val")
    } else {
        s
    }
}

/// Sanitize metadata text so it can never break out of single-line Slime or block C comments.
pub fn sanitize_comment(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .replace("*/", "* /")
        .replace("/*", "/ *")
}

/// Validate a normalized [`Device`] against structural, safety, and chip-family rules.
pub fn validate_device(device: &Device, family: ChipFamily) -> Result<(), BindError> {
    if !is_valid_ident(&device.name) {
        return Err(BindError::new(
            "SVD002",
            "device",
            format!("invalid device identifier `{}`", device.name),
        ));
    }
    if device.version.chars().any(char::is_control)
        || device.version.contains("*/")
        || device.version.contains("/*")
    {
        return Err(BindError::new(
            "SVD002",
            "device.version",
            "device version must not contain control characters, newlines, or comment delimiters",
        ));
    }
    if device.address_unit_bits != 8 {
        return Err(BindError::new(
            "SVD003",
            &device.name,
            format!(
                "unsupported addressUnitBits={} (only byte-addressed 8-bit units are supported)",
                device.address_unit_bits
            ),
        ));
    }

    let addr_limit: u64 = if family.address_bits() == 32 {
        u32::MAX as u64
    } else {
        u64::MAX
    };

    let mut periph_names = BTreeSet::new();
    let mut irq_by_num: BTreeMap<u32, String> = BTreeMap::new();
    let mut irq_names = BTreeSet::new();

    for periph in &device.peripherals {
        if !is_valid_ident(&periph.name) {
            return Err(BindError::new(
                "SVD002",
                &periph.name,
                format!("invalid peripheral identifier `{}`", periph.name),
            ));
        }
        if !periph_names.insert(periph.name.clone()) {
            return Err(BindError::new(
                "SVD004",
                &periph.name,
                format!("duplicate peripheral `{}`", periph.name),
            ));
        }
        for irq in &periph.interrupts {
            let ctx = format!("{}.interrupt.{}", periph.name, irq.name);
            if !is_valid_ident(&irq.name) {
                return Err(BindError::new("SVD002", ctx, "invalid interrupt name"));
            }
            if !irq_names.insert(irq.name.clone()) {
                return Err(BindError::new(
                    "SVD005",
                    ctx,
                    format!("duplicate interrupt name `{}`", irq.name),
                ));
            }
            if let Some(prev) = irq_by_num.insert(irq.value, irq.name.clone()) {
                return Err(BindError::new(
                    "SVD005",
                    ctx,
                    format!(
                        "interrupt number {} already assigned to `{prev}`",
                        irq.value
                    ),
                ));
            }
        }

        let mut reg_names = BTreeSet::new();
        // Track (start_offset, end_offset_exclusive, reg_name) for non-alternate registers.
        let mut occupied: Vec<(u64, u64, String)> = Vec::new();
        for reg in &periph.registers {
            let rctx = format!("{}.{}", periph.name, reg.name);
            if !is_valid_ident(&reg.name) {
                return Err(BindError::new(
                    "SVD002",
                    rctx,
                    format!("invalid register identifier `{}`", reg.name),
                ));
            }
            if !reg_names.insert(reg.name.clone()) {
                return Err(BindError::new(
                    "SVD006",
                    rctx,
                    format!("duplicate register `{}` in `{}`", reg.name, periph.name),
                ));
            }
            if !matches!(reg.size_bits, 8 | 16 | 32 | 64) {
                return Err(BindError::new(
                    "SVD007",
                    rctx,
                    format!("unsupported register width {} bits (expected 8, 16, 32, or 64)", reg.size_bits),
                ));
            }
            let size_bytes = u64::from(reg.size_bits / 8);
            let abs_addr = periph
                .base_address
                .checked_add(reg.address_offset)
                .ok_or_else(|| {
                    BindError::new("SVD008", &rctx, "baseAddress + addressOffset overflow")
                })?;
            let end_addr = abs_addr
                .checked_add(size_bytes - 1)
                .ok_or_else(|| BindError::new("SVD008", &rctx, "register end address overflow"))?;
            if end_addr > addr_limit {
                return Err(BindError::new(
                    "SVD008",
                    &rctx,
                    format!(
                        "register address 0x{abs_addr:x}..=0x{end_addr:x} exceeds {}-bit address space for {}",
                        family.address_bits(),
                        family.as_str()
                    ),
                ));
            }
            if abs_addr % size_bytes != 0 {
                return Err(BindError::new(
                    "SVD009",
                    &rctx,
                    format!(
                        "misaligned {}-bit register at 0x{abs_addr:x} (must be {}-byte aligned)",
                        reg.size_bits, size_bytes
                    ),
                ));
            }
            if family.requires_word_aligned_mmio() && (reg.size_bits != 32 || abs_addr % 4 != 0) {
                return Err(BindError::new(
                    "SVD010",
                    &rctx,
                    format!(
                        "{} requires 32-bit word-aligned MMIO registers (got {}-bit at 0x{abs_addr:x})",
                        family.as_str(),
                        reg.size_bits
                    ),
                ));
            }
            if let Some(span) = periph.span_bytes {
                let end_off = reg.address_offset.saturating_add(size_bytes);
                if end_off > span {
                    return Err(BindError::new(
                        "SVD011",
                        &rctx,
                        format!(
                            "register offset 0x{:x} (+{size_bytes} B) exceeds peripheral addressBlock size 0x{span:x}",
                            reg.address_offset
                        ),
                    ));
                }
            }
            if reg.alternate_group.is_none() && reg.alternate_register.is_none() {
                let start = reg.address_offset;
                let end = start + size_bytes;
                for (os, oe, oname) in &occupied {
                    if start < *oe && *os < end {
                        return Err(BindError::new(
                            "SVD012",
                            &rctx,
                            format!(
                                "register overlaps `{oname}` (0x{os:x}..0x{oe:x} vs 0x{start:x}..0x{end:x}); mark intentional aliases with <alternateGroup> or <alternateRegister>"
                            ),
                        ));
                    }
                }
                occupied.push((start, end, reg.name.clone()));
            }

            let mut field_names = BTreeSet::new();
            let mut used_bits = 0u64;
            for field in &reg.fields {
                let fctx = format!("{rctx}.{}", field.name);
                if !is_valid_ident(&field.name) {
                    return Err(BindError::new(
                        "SVD002",
                        fctx,
                        format!("invalid field identifier `{}`", field.name),
                    ));
                }
                if !field_names.insert(field.name.clone()) {
                    return Err(BindError::new(
                        "SVD013",
                        fctx,
                        format!("duplicate field `{}` in register `{}`", field.name, reg.name),
                    ));
                }
                if field.bit_width == 0 {
                    return Err(BindError::new("SVD014", fctx, "field bitWidth cannot be 0"));
                }
                let Some(end_bit) = field.bit_offset.checked_add(field.bit_width) else {
                    return Err(BindError::new("SVD014", fctx, "field bit range overflow"));
                };
                if end_bit > reg.size_bits {
                    return Err(BindError::new(
                        "SVD014",
                        fctx,
                        format!(
                            "field bits [{}..{}] exceed {}-bit register width",
                            field.bit_offset,
                            end_bit - 1,
                            reg.size_bits
                        ),
                    ));
                }
                let fmask = field.mask();
                if (used_bits & fmask) != 0 {
                    return Err(BindError::new(
                        "SVD015",
                        fctx,
                        format!(
                            "field bit mask 0x{fmask:x} overlaps another field in `{}`",
                            reg.name
                        ),
                    ));
                }
                used_bits |= fmask;
                if field.access.can_read() && !reg.access.can_read() {
                    return Err(BindError::new(
                        "SVD016",
                        fctx,
                        "readable field declared inside a write-only register",
                    ));
                }
                if field.access.can_write() && !reg.access.can_write() {
                    return Err(BindError::new(
                        "SVD016",
                        fctx,
                        "writable field declared inside a read-only register",
                    ));
                }
                let mut enum_names = BTreeSet::new();
                for ev in &field.enum_values {
                    let ectx = format!("{fctx}.{}", ev.name);
                    if !is_valid_ident(&ev.name) {
                        return Err(BindError::new(
                            "SVD002",
                            ectx,
                            format!("invalid enumeratedValue identifier `{}`", ev.name),
                        ));
                    }
                    if !enum_names.insert(ev.name.clone()) {
                        return Err(BindError::new(
                            "SVD017",
                            ectx,
                            format!("duplicate enumeratedValue `{}`", ev.name),
                        ));
                    }
                    if ev.value > field.max_value() {
                        return Err(BindError::new(
                            "SVD018",
                            ectx,
                            format!(
                                "enumeratedValue {} exceeds max {} for {}-bit field",
                                ev.value,
                                field.max_value(),
                                field.bit_width
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}
