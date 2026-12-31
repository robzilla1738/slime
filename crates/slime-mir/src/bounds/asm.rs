//! Machine-code basic-block WCET estimator for ARM Cortex-M4 (Thumb-2) and
//! SiFive FE310 / E31 (RV32IMAC), reusing the shared dominator/loop engine.

use std::collections::{BTreeMap, BTreeSet};

use crate::span::{MirDiagnostic, Span};

use super::loops::{find_natural_loops, LoopForest};
use super::model::{ChipModel, TargetIsa};

/// Parsed machine instruction from `llvm-objdump -d`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineInsn {
    pub addr: u64,
    pub mnemonic: String,
    pub operands: String,
}

/// Static worst-case bound computed directly from compiled machine code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineWcetReport {
    pub chip_name: &'static str,
    pub function: String,
    pub instructions: u64,
    pub cycles: u64,
    pub time_ns: u64,
    pub loop_headers: Vec<u64>,
}

/// Measured instruction and modeled-cycle totals for an executed instruction trace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceCost {
    pub instructions: u64,
    pub cycles: u64,
    pub time_ns: u64,
}

#[derive(Clone, Copy, Debug)]
enum BranchKind {
    None,
    Uncond(u64),
    Cond(u64),
    Return,
    Indirect,
}

type AsmDiag = Box<MirDiagnostic>;
type CostPair = (u64, u64);
type ChildAsmMap = BTreeMap<usize, (CostPair, CostPair)>;
type DagSuccMap = BTreeMap<usize, Vec<(usize, CostPair)>>;

/// Parse one symbol section (`<name>:`) from `llvm-objdump -d` output.
pub fn parse_objdump_function(objdump: &str, symbol: &str) -> Result<Vec<MachineInsn>, AsmDiag> {
    let header_needle = format!("<{symbol}>:");
    let mut in_fn = false;
    let mut insns = Vec::new();
    for line in objdump.lines() {
        let trimmed = line.trim();
        if !in_fn {
            if trimmed.ends_with(&header_needle) {
                in_fn = true;
            }
            continue;
        }
        if trimmed.is_empty() {
            break;
        }
        if trimmed.ends_with(':') && trimmed.contains('<') {
            break;
        }
        let Some((addr_str, rest)) = trimmed.split_once(':') else {
            continue;
        };
        let Ok(addr) = u64::from_str_radix(addr_str.trim(), 16) else {
            continue;
        };
        // llvm-objdump format: `  addr:\t<hex bytes>\t<mnemonic>\t<operands>`
        let cols: Vec<&str> = rest.split('\t').map(str::trim).filter(|s| !s.is_empty()).collect();
        let (mnemonic, operands) = match cols.as_slice() {
            [_, mnem] => (*mnem, ""),
            [_, mnem, ops, ..] => (*mnem, *ops),
            _ => continue,
        };
        if mnemonic == ".word" || mnemonic == ".short" || mnemonic == ".byte" {
            continue;
        }
        insns.push(MachineInsn {
            addr,
            mnemonic: mnemonic.to_ascii_lowercase(),
            operands: operands.to_owned(),
        });
    }
    if insns.is_empty() {
        return Err(Box::new(MirDiagnostic::error(
            "E_BOUND_MISSING_FUNCTION",
            format!("symbol `{symbol}` not found in objdump output"),
            Span::synthetic(),
        )));
    }
    Ok(insns)
}

fn parse_target_addr(operands: &str) -> Option<u64> {
    for tok in operands.split(|c: char| c.is_whitespace() || c == ',' || c == '#') {
        let t = tok.trim();
        if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            if let Ok(v) = u64::from_str_radix(hex, 16) {
                return Some(v);
            }
        }
    }
    None
}

fn strip_width_suffix(mnem: &str) -> &str {
    mnem.strip_suffix(".w").or_else(|| mnem.strip_suffix(".n")).unwrap_or(mnem)
}

fn strip_thumb_cond(mnem: &str) -> (&str, bool) {
    const CONDS: &[&str] = &[
        "eq", "ne", "cs", "hs", "cc", "lo", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt",
        "le", "al",
    ];
    let base = strip_width_suffix(mnem);
    if base.len() > 2 {
        // Guard against stripping suffixes from real base opcodes like `bge`/`bls`/`cmn`/`tst`/`ldr`.
        if matches!(
            base,
            "bge" | "bls" | "blt" | "bgt" | "ble" | "beq" | "bne" | "bhi" | "blo" | "bhs" | "bcc"
                | "bcs" | "bmi" | "bpl" | "bvs" | "bvc" | "bal" | "cbz" | "cbnz" | "svc" | "mls"
                | "cls" | "cmp" | "cmn" | "tst" | "teq" | "mla" | "mul" | "muls" | "umull" | "smull"
                | "umlal" | "smlal" | "bic" | "bics" | "orn" | "orns" | "rsb" | "rsbs" | "lsl"
                | "lsls" | "lsr" | "lsrs" | "asr" | "asrs" | "ror" | "rors" | "sub" | "subs" | "add"
                | "adds" | "adc" | "adcs" | "sbc" | "sbcs" | "and" | "ands" | "orr" | "orrs" | "eor"
                | "eors" | "mov" | "movs" | "movw" | "movt" | "mvn" | "mvns" | "ldr" | "ldrb"
                | "ldrh" | "ldrsb" | "ldrsh" | "ldrd" | "str" | "strb" | "strh" | "strd" | "push"
                | "pop" | "clz" | "rbit" | "rev" | "rev16" | "uxtb" | "uxth" | "sxtb" | "sxth"
                | "ubfx" | "sbfx" | "bfc" | "bfi" | "udiv" | "sdiv" | "nop" | "sel" | "cpsid"
                | "cpsie" | "dsb" | "isb" | "dmb" | "wfi" | "bkpt" | "bx" | "bl" | "blx" | "tbb"
                | "tbh" | "adr" | "sadd16" | "usad8" | "pkhbt" | "pkhtb" | "ssat" | "usat" | "it"
                | "ite" | "itt" | "ittt" | "itte" | "itet" | "itee" | "itttt" | "ittte" | "ittet"
                | "ittee" | "itett" | "itete" | "iteet" | "iteee"
        ) {
            return (base, false);
        }
        for cond in CONDS {
            if let Some(stem) = base.strip_suffix(cond) {
                if matches!(
                    stem,
                    "add" | "adds" | "sub" | "subs" | "rsb" | "rsbs" | "and" | "ands" | "orr"
                        | "orrs" | "eor" | "eors" | "bic" | "bics" | "orn" | "mov" | "movs" | "movw"
                        | "movt" | "mvn" | "mvns" | "cmp" | "cmn" | "tst" | "teq" | "lsl" | "lsls"
                        | "lsr" | "lsrs" | "asr" | "asrs" | "mul" | "muls" | "mla" | "mls" | "ldr"
                        | "ldrb" | "ldrh" | "ldrsb" | "ldrsh" | "str" | "strb" | "strh" | "uxtb"
                        | "uxth" | "sxtb" | "sxth" | "ubfx" | "sbfx" | "clz" | "rbit" | "udiv"
                        | "sdiv" | "bx" | "nop" | "it" | "adc" | "sbc" | "bfc" | "bfi" | "ror"
                ) {
                    return (stem, true);
                }
            }
        }
    }
    (base, false)
}

fn thumb_reg_num(tok: &str) -> Option<u8> {
    match tok.trim().to_ascii_lowercase().as_str() {
        "r0" => Some(0),
        "r1" => Some(1),
        "r2" => Some(2),
        "r3" => Some(3),
        "r4" => Some(4),
        "r5" => Some(5),
        "r6" => Some(6),
        "r7" => Some(7),
        "r8" => Some(8),
        "r9" | "sb" => Some(9),
        "r10" | "sl" => Some(10),
        "r11" | "fp" => Some(11),
        "r12" | "ip" => Some(12),
        "r13" | "sp" => Some(13),
        "r14" | "lr" => Some(14),
        "r15" | "pc" => Some(15),
        _ => None,
    }
}

fn reg_list_regs(operands: &str) -> Option<Vec<u8>> {
    let start = operands.find('{')?;
    let end = operands[start + 1..].find('}')? + start + 1;
    let inside = &operands[start + 1..end];
    let mut regs = Vec::new();
    for item in inside.split(',') {
        let tok = item.trim();
        if tok.is_empty() {
            return None;
        }
        if let Some((lo_s, hi_s)) = tok.split_once('-') {
            let lo = thumb_reg_num(lo_s)?;
            let hi = thumb_reg_num(hi_s)?;
            if lo > hi {
                return None;
            }
            regs.extend(lo..=hi);
        } else {
            regs.push(thumb_reg_num(tok)?);
        }
    }
    if regs.is_empty() {
        None
    } else {
        Some(regs)
    }
}

fn reg_list_contains_pc(operands: &str) -> bool {
    reg_list_regs(operands).is_some_and(|regs| regs.contains(&15))
}

fn count_reg_list(insn: &MachineInsn) -> Result<u64, AsmDiag> {
    let regs = reg_list_regs(&insn.operands).ok_or_else(|| {
        Box::new(MirDiagnostic::error(
            "E_BOUND_UNKNOWN_INSN",
            format!(
                "unparseable register list `{}` for `{}` at 0x{:x}",
                insn.operands, insn.mnemonic, insn.addr
            ),
            Span::synthetic(),
        ))
    })?;
    Ok(regs.len() as u64)
}

fn first_operand_is_pc(operands: &str) -> bool {
    let first = operands
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('!');
    first.eq_ignore_ascii_case("pc") || first.eq_ignore_ascii_case("r15")
}

fn thumb_branch_kind(insn: &MachineInsn) -> BranchKind {
    let raw = strip_width_suffix(&insn.mnemonic);
    let (stem, is_cond) = strip_thumb_cond(raw);
    if raw == "b" {
        return parse_target_addr(&insn.operands).map_or(BranchKind::Indirect, BranchKind::Uncond);
    }
    if matches!(
        raw,
        "beq" | "bne" | "bcs" | "bhs" | "bcc" | "blo" | "bmi" | "bpl" | "bvs" | "bvc" | "bhi"
            | "bls" | "bge" | "blt" | "bgt" | "ble" | "cbz" | "cbnz"
    ) {
        return parse_target_addr(&insn.operands).map_or(BranchKind::Indirect, BranchKind::Cond);
    }
    if raw == "bx" {
        if insn.operands.trim().eq_ignore_ascii_case("lr") {
            return BranchKind::Return;
        }
        return BranchKind::Indirect;
    }
    if is_cond && stem == "bx" {
        return if insn.operands.trim().eq_ignore_ascii_case("lr") {
            BranchKind::None
        } else {
            BranchKind::Indirect
        };
    }
    if raw == "pop" {
        return match reg_list_regs(&insn.operands) {
            Some(regs) if regs.contains(&15) => BranchKind::Return,
            Some(_) => BranchKind::None,
            None => BranchKind::Indirect,
        };
    }
    if stem.starts_with("ldm") {
        return match reg_list_regs(&insn.operands) {
            Some(regs) if regs.contains(&15) => BranchKind::Indirect,
            Some(_) => BranchKind::None,
            None => BranchKind::Indirect,
        };
    }
    if raw == "bl" || raw == "blx" || raw == "tbb" || raw == "tbh" || stem.starts_with("rfe") {
        return BranchKind::Indirect;
    }
    // Fail closed on any instruction writing `pc` directly (`mov pc, r0`, `ldr pc, ...`, `add pc, ...`, etc.).
    if first_operand_is_pc(&insn.operands) {
        return BranchKind::Indirect;
    }
    BranchKind::None
}

fn rv32_branch_kind(insn: &MachineInsn) -> BranchKind {
    let m = insn.mnemonic.as_str();
    if m == "ret" || (matches!(m, "jr" | "c.jr") && insn.operands.trim() == "ra") {
        return BranchKind::Return;
    }
    if m == "jalr" {
        let ops = insn.operands.replace(' ', "");
        if ops == "ra" || ops == "zero,ra,0" || ops == "zero,0(ra)" {
            return BranchKind::Return;
        }
        return BranchKind::Indirect;
    }
    if matches!(m, "j" | "c.j") {
        return parse_target_addr(&insn.operands).map_or(BranchKind::Indirect, BranchKind::Uncond);
    }
    if matches!(
        m,
        "beq" | "bne" | "blt" | "bge" | "bltu" | "bgeu" | "beqz" | "bnez" | "blez" | "bgez" | "bltz"
            | "bgtz" | "bgt" | "ble" | "bgtu" | "bleu" | "c.beqz" | "c.bnez"
    ) {
        return parse_target_addr(&insn.operands).map_or(BranchKind::Indirect, BranchKind::Cond);
    }
    if matches!(m, "jal" | "c.jal" | "call" | "jr" | "c.jr" | "c.jalr") {
        return BranchKind::Indirect;
    }
    BranchKind::None
}

fn branch_kind(isa: TargetIsa, insn: &MachineInsn) -> BranchKind {
    match isa {
        TargetIsa::ThumbV7em => thumb_branch_kind(insn),
        TargetIsa::Rv32imac => rv32_branch_kind(insn),
    }
}

/// Conservative single-instruction cycle cost for Cortex-M4 or SiFive E31 (`taken` applies to branches).
pub fn insn_cycles(isa: TargetIsa, insn: &MachineInsn, branch_taken: bool) -> Result<u64, AsmDiag> {
    match isa {
        TargetIsa::ThumbV7em => thumb_insn_cycles(insn, branch_taken),
        TargetIsa::Rv32imac => rv32_insn_cycles(insn, branch_taken),
    }
}

fn thumb_insn_cycles(insn: &MachineInsn, branch_taken: bool) -> Result<u64, AsmDiag> {
    let raw = strip_width_suffix(&insn.mnemonic);
    let (base, _) = strip_thumb_cond(raw);
    let cycles = match base {
        "nop" | "it" | "ite" | "itt" | "ittt" | "itte" | "itet" | "itee" | "itttt" | "ittte"
        | "ittet" | "ittee" | "itett" | "itete" | "iteet" | "iteee" => 1,
        "add" | "adds" | "sub" | "subs" | "adc" | "adcs" | "sbc" | "sbcs" | "rsb" | "rsbs"
        | "and" | "ands" | "orr" | "orrs" | "eor" | "eors" | "bic" | "bics" | "orn" | "orns"
        | "mov" | "movs" | "movw" | "movt" | "mvn" | "mvns" | "cmp" | "cmn" | "tst" | "teq"
        | "lsl" | "lsls" | "lsr" | "lsrs" | "asr" | "asrs" | "ror" | "rors" | "uxtb" | "uxth"
        | "sxtb" | "sxth" | "ubfx" | "sbfx" | "bfc" | "bfi" | "clz" | "rbit" | "rev" | "rev16"
        | "mul" | "muls" | "mla" | "mls" | "umull" | "smull" | "umlal" | "smlal" | "sel"
        | "adr" | "ssat" | "usat" | "pkhbt" | "pkhtb" | "sadd16" | "usad8"
        | "uxtab" | "uxtah" | "smlabb" => 1,
        // Cortex-M4 TRM worst-case SDIV/UDIV latency (2..12 cycles depending on operand leading zeros).
        "udiv" | "sdiv" => 12,
        "ldr" | "ldrb" | "ldrh" | "ldrsb" | "ldrsh" | "str" | "strb" | "strh" => 2,
        "ldrd" | "strd" => 3,
        "push" => 1 + count_reg_list(insn)?,
        "pop" => {
            let n = count_reg_list(insn)?;
            if reg_list_contains_pc(&insn.operands) {
                1 + n + 2
            } else {
                1 + n
            }
        }
        "b" | "bx" => 3,
        "beq" | "bne" | "bcs" | "bhs" | "bcc" | "blo" | "bmi" | "bpl" | "bvs" | "bvc" | "bhi"
        | "bls" | "bge" | "blt" | "bgt" | "ble" | "cbz" | "cbnz" => {
            if branch_taken {
                3
            } else {
                1
            }
        }
        "bl" | "blx" => 3,
        "vmov" | "vadd.f32" | "vsub.f32" | "vmul.f32" | "vabs.f32" | "vneg.f32" | "vcmp.f32"
        | "vcvt.f32.u32" | "vcvt.f32.s32" | "vcvt.u32.f32" | "vcvt.s32.f32" => 1,
        "vdiv.f32" | "vsqrt.f32" => 14,
        "vldr" | "vstr" => 2,
        "vmrs" => 1,
        other => {
            return Err(Box::new(MirDiagnostic::error(
                "E_BOUND_UNKNOWN_INSN",
                format!("unmodeled Cortex-M4 instruction `{other}` at 0x{:x}", insn.addr),
                Span::synthetic(),
            )));
        }
    };
    Ok(cycles)
}

fn rv32_insn_cycles(insn: &MachineInsn, branch_taken: bool) -> Result<u64, AsmDiag> {
    let m = insn.mnemonic.as_str();
    let cycles = match m {
        "nop" | "c.nop" | "addi" | "add" | "sub" | "slli" | "srli" | "srai" | "sll" | "srl"
        | "sra" | "and" | "andi" | "or" | "ori" | "xor" | "xori" | "slt" | "slti" | "sltu"
        | "sltiu" | "lui" | "auipc" | "mv" | "li" | "not" | "neg" | "seqz" | "snez" | "sltz"
        | "sgtz" | "zext.b" | "sext.b" | "sext.h" | "zext.h" | "c.addi" | "c.addi16sp"
        | "c.addi4spn" | "c.add" | "c.sub" | "c.and" | "c.andi" | "c.or" | "c.xor" | "c.mv"
        | "c.li" | "c.lui" | "c.slli" | "c.srli" | "c.srai" => 1,
        // SiFive E31 manual worst-case RV32M latencies.
        "mul" | "mulh" | "mulhu" | "mulhsu" => 5,
        "div" | "divu" | "rem" | "remu" => 33,
        "lw" | "lh" | "lhu" | "lb" | "lbu" | "c.lw" | "c.lwsp" => 3,
        "sw" | "sh" | "sb" | "c.sw" | "c.swsp" => 2,
        "j" | "c.j" | "jr" | "c.jr" | "jal" | "c.jal" | "jalr" | "c.jalr" | "ret" | "call" => 3,
        "beq" | "bne" | "blt" | "bge" | "bltu" | "bgeu" | "beqz" | "bnez" | "blez" | "bgez"
        | "bltz" | "bgtz" | "bgt" | "ble" | "bgtu" | "bleu" | "c.beqz" | "c.bnez" => {
            if branch_taken {
                3
            } else {
                1
            }
        }
        other => {
            return Err(Box::new(MirDiagnostic::error(
                "E_BOUND_UNKNOWN_INSN",
                format!("unmodeled RV32IMAC instruction `{other}` at 0x{:x}", insn.addr),
                Span::synthetic(),
            )));
        }
    };
    Ok(cycles)
}

#[derive(Clone, Debug)]
struct AsmBlock {
    start_addr: u64,
    insns: Vec<MachineInsn>,
    succs: Vec<usize>,
    branch_kind: BranchKind,
}

fn build_asm_cfg(isa: TargetIsa, insns: &[MachineInsn]) -> Result<(Vec<AsmBlock>, BTreeMap<u64, usize>), AsmDiag> {
    let addr_set: BTreeSet<u64> = insns.iter().map(|i| i.addr).collect();
    let mut leaders = BTreeSet::new();
    leaders.insert(insns[0].addr);
    for (i, insn) in insns.iter().enumerate() {
        let bk = branch_kind(isa, insn);
        match bk {
            BranchKind::Uncond(t) | BranchKind::Cond(t) => {
                if addr_set.contains(&t) {
                    leaders.insert(t);
                }
                if matches!(bk, BranchKind::Cond(_)) {
                    if let Some(next) = insns.get(i + 1) {
                        leaders.insert(next.addr);
                    }
                } else if let Some(next) = insns.get(i + 1) {
                    leaders.insert(next.addr);
                }
            }
            BranchKind::Return | BranchKind::Indirect => {
                if let Some(next) = insns.get(i + 1) {
                    leaders.insert(next.addr);
                }
            }
            BranchKind::None => {}
        }
    }

    let mut blocks = Vec::new();
    let mut addr_to_block = BTreeMap::new();
    let mut cur: Vec<MachineInsn> = Vec::new();
    for insn in insns {
        if !cur.is_empty() && leaders.contains(&insn.addr) {
            let start = cur[0].addr;
            let bk = branch_kind(isa, cur.last().expect("non-empty"));
            let idx = blocks.len();
            addr_to_block.insert(start, idx);
            blocks.push(AsmBlock { start_addr: start, insns: cur, succs: Vec::new(), branch_kind: bk });
            cur = Vec::new();
        }
        cur.push(insn.clone());
    }
    if !cur.is_empty() {
        let start = cur[0].addr;
        let bk = branch_kind(isa, cur.last().expect("non-empty"));
        let idx = blocks.len();
        addr_to_block.insert(start, idx);
        blocks.push(AsmBlock { start_addr: start, insns: cur, succs: Vec::new(), branch_kind: bk });
    }

    // Wire edges only for blocks reachable from entry (0), ignoring dead alignment
    // padding bytes (e.g. Thumb 0xd4d4 or RV32 `unimp`) emitted after `bx lr`/`ret`.
    let mut visited = BTreeSet::new();
    let mut stack = vec![0usize];
    while let Some(i) = stack.pop() {
        if !visited.insert(i) {
            continue;
        }
        match blocks[i].branch_kind {
            BranchKind::Uncond(t) => {
                let Some(&bi) = addr_to_block.get(&t) else {
                    return Err(Box::new(MirDiagnostic::error(
                        "E_BOUND_UNKNOWN_CALL",
                        format!(
                            "external tail branch to 0x{t:x} at 0x{:x}",
                            blocks[i].insns.last().expect("non-empty").addr
                        ),
                        Span::synthetic(),
                    )));
                };
                blocks[i].succs.push(bi);
                stack.push(bi);
            }
            BranchKind::Cond(t) => {
                let Some(&bi) = addr_to_block.get(&t) else {
                    return Err(Box::new(MirDiagnostic::error(
                        "E_BOUND_UNKNOWN_CALL",
                        format!(
                            "external conditional branch to 0x{t:x} at 0x{:x}",
                            blocks[i].insns.last().expect("non-empty").addr
                        ),
                        Span::synthetic(),
                    )));
                };
                blocks[i].succs.push(bi);
                stack.push(bi);
                if i + 1 < blocks.len() {
                    blocks[i].succs.push(i + 1);
                    stack.push(i + 1);
                }
            }
            BranchKind::None => {
                if i + 1 < blocks.len() {
                    blocks[i].succs.push(i + 1);
                    stack.push(i + 1);
                }
            }
            BranchKind::Return => {}
            BranchKind::Indirect => {
                return Err(Box::new(MirDiagnostic::error(
                    "E_BOUND_INDIRECT_CALL",
                    format!(
                        "unresolved call or indirect branch `{}` at 0x{:x}",
                        blocks[i].insns.last().expect("non-empty").mnemonic,
                        blocks[i].insns.last().expect("non-empty").addr
                    ),
                    Span::synthetic(),
                )));
            }
        }
    }
    Ok((blocks, addr_to_block))
}

fn solve_asm_dag(
    blocks: &[AsmBlock],
    isa: TargetIsa,
    forest: &LoopForest,
    loop_idx: Option<usize>,
    entry: usize,
    loop_bounds: &BTreeMap<u64, u64>,
    child_summaries: &ChildAsmMap,
) -> Result<(CostPair, Option<CostPair>), AsmDiag> {
    let region: BTreeSet<usize> = match loop_idx {
        Some(li) => forest.loops[li].blocks.clone(),
        None => forest.reachable.iter().enumerate().filter_map(|(i, &r)| r.then_some(i)).collect(),
    };
    let children: BTreeMap<usize, usize> = match loop_idx {
        Some(li) => forest.loops[li].children.iter().map(|&ci| (forest.loops[ci].header, ci)).collect(),
        None => forest
            .loops
            .iter()
            .enumerate()
            .filter(|(_, lp)| lp.parent.is_none())
            .map(|(ci, lp)| (lp.header, ci))
            .collect(),
    };
    let mut nodes = BTreeSet::new();
    for &b in &region {
        let inside_child = children
            .values()
            .any(|&ci| b != forest.loops[ci].header && forest.loops[ci].blocks.contains(&b));
        if !inside_child {
            nodes.insert(b);
        }
    }

    let edge_cost = |u: usize, target: Option<usize>| -> Result<CostPair, AsmDiag> {
        let blk = &blocks[u];
        let insn_count = blk.insns.len() as u64;
        let mut cyc = 0u64;
        for (idx, insn) in blk.insns.iter().enumerate() {
            let is_last = idx + 1 == blk.insns.len();
            let taken = is_last
                && match blk.branch_kind {
                    BranchKind::Cond(addr) => {
                        target.is_some_and(|t| t != u + 1 || addr == blocks[t].start_addr)
                    }
                    BranchKind::Uncond(_) | BranchKind::Return => true,
                    _ => false,
                };
            cyc = cyc
                .checked_add(insn_cycles(isa, insn, taken)?)
                .ok_or_else(|| {
                    Box::new(MirDiagnostic::error("E_BOUND_OVERFLOW", "machine cycle overflow", Span::synthetic()))
                })?;
        }
        Ok((insn_count, cyc))
    };

    let add = |a: CostPair, b: CostPair| -> Result<CostPair, AsmDiag> {
        let ovf = || Box::new(MirDiagnostic::error("E_BOUND_OVERFLOW", "WCET addition overflow", Span::synthetic()));
        Ok((a.0.checked_add(b.0).ok_or_else(ovf)?, a.1.checked_add(b.1).ok_or_else(ovf)?))
    };
    let mul = |a: CostPair, k: u64| -> Result<CostPair, AsmDiag> {
        let ovf = || Box::new(MirDiagnostic::error("E_BOUND_OVERFLOW", "WCET loop overflow", Span::synthetic()));
        Ok((a.0.checked_mul(k).ok_or_else(ovf)?, a.1.checked_mul(k).ok_or_else(ovf)?))
    };
    let max_pair = |a: CostPair, b: CostPair| (a.0.max(b.0), a.1.max(b.1));

    let mut dag_succs: DagSuccMap = BTreeMap::new();
    let mut iter_out: BTreeMap<usize, (u64, u64)> = BTreeMap::new();
    let mut exit_out: BTreeMap<usize, (u64, u64)> = BTreeMap::new();
    let mut in_deg: BTreeMap<usize, usize> = nodes.iter().map(|&u| (u, 0usize)).collect();

    let push_max = |map: &mut BTreeMap<usize, (u64, u64)>, key: usize, v: (u64, u64)| {
        map.entry(key).and_modify(|cur| *cur = max_pair(*cur, v)).or_insert(v);
    };

    for &u in &nodes {
        let mut outs = Vec::new();
        if let Some(&ci) = children.get(&u) {
            let child_lp = &forest.loops[ci];
            let hdr_addr = blocks[child_lp.header].start_addr;
            let bound = loop_bounds[&hdr_addr];
            let (c_iter, c_exit) = child_summaries[&ci];
            let super_cost = add(c_exit, mul(c_iter, bound)?)?;
            let mut targets = BTreeSet::new();
            let mut leaves = false;
            for &cb in &child_lp.blocks {
                if blocks[cb].succs.is_empty() {
                    leaves = true;
                }
                for &s in &blocks[cb].succs {
                    if !child_lp.blocks.contains(&s) {
                        targets.insert(s);
                    }
                }
            }
            if leaves {
                push_max(&mut exit_out, u, super_cost);
            }
            for t in targets {
                if Some(t) == loop_idx.map(|li| forest.loops[li].header) {
                    push_max(&mut iter_out, u, super_cost);
                } else if nodes.contains(&t) {
                    outs.push((t, super_cost));
                } else {
                    push_max(&mut exit_out, u, super_cost);
                }
            }
        } else if blocks[u].succs.is_empty() {
            push_max(&mut exit_out, u, edge_cost(u, None)?);
        } else {
            for &s in &blocks[u].succs {
                let w = edge_cost(u, Some(s))?;
                if loop_idx.is_some_and(|li| forest.loops[li].header == s && forest.back_edge_set.contains(&(u, s))) {
                    push_max(&mut iter_out, u, w);
                } else if nodes.contains(&s) {
                    outs.push((s, w));
                } else {
                    push_max(&mut exit_out, u, w);
                }
            }
        }
        for &(v, _) in &outs {
            *in_deg.entry(v).or_insert(0) += 1;
        }
        dag_succs.insert(u, outs);
    }

    let mut queue: Vec<usize> = in_deg.iter().filter_map(|(&u, &d)| (d == 0).then_some(u)).collect();
    let mut best: BTreeMap<usize, (u64, u64)> = BTreeMap::new();
    best.insert(entry, (0, 0));
    let mut topo = Vec::with_capacity(nodes.len());
    while let Some(u) = queue.pop() {
        topo.push(u);
        if let Some(outs) = dag_succs.get(&u) {
            let base = best.get(&u).copied();
            for &(v, w) in outs {
                if let Some(b) = base {
                    push_max(&mut best, v, add(b, w)?);
                }
                if let Some(d) = in_deg.get_mut(&v) {
                    *d -= 1;
                    if *d == 0 {
                        queue.push(v);
                    }
                }
            }
        }
    }

    let mut iter_cost = (0u64, 0u64);
    let mut exit_cost: Option<(u64, u64)> = None;
    for &u in &topo {
        let Some(&base) = best.get(&u) else { continue };
        if let Some(&w) = iter_out.get(&u) {
            iter_cost = max_pair(iter_cost, add(base, w)?);
        }
        if let Some(&w) = exit_out.get(&u) {
            let cand = add(base, w)?;
            exit_cost = Some(exit_cost.map_or(cand, |c| max_pair(c, cand)));
        }
    }
    Ok((iter_cost, exit_cost))
}

/// Analyze worst-case machine instructions, cycles, and wall time for `symbol` in `objdump`.
/// `loop_bounds` maps each natural loop header address (hex from objdump) to its maximum
/// number of back-edges taken per loop entry.
pub fn analyze_machine_wcet(
    objdump: &str,
    symbol: &str,
    chip: &ChipModel,
    loop_bounds: &BTreeMap<u64, u64>,
) -> Result<MachineWcetReport, AsmDiag> {
    let insns = parse_objdump_function(objdump, symbol)?;
    let (blocks, _addr_to_block) = build_asm_cfg(chip.isa, &insns)?;
    let succs: Vec<Vec<usize>> = blocks.iter().map(|b| b.succs.clone()).collect();
    let forest = find_natural_loops(0, &succs).map_err(|cycle| {
        Box::new(MirDiagnostic::error(
            "E_BOUND_IRREDUCIBLE_LOOP",
            format!("irreducible machine loop in `{symbol}`: {:?}", cycle.nodes),
            Span::synthetic(),
        ))
    })?;

    let mut loop_headers = Vec::new();
    for lp in &forest.loops {
        let hdr_addr = blocks[lp.header].start_addr;
        if !loop_bounds.contains_key(&hdr_addr) {
            return Err(Box::new(MirDiagnostic::error(
                "E_BOUND_UNBOUNDED_LOOP",
                format!("machine loop header 0x{hdr_addr:x} in `{symbol}` has no stated bound"),
                Span::synthetic(),
            )));
        }
        loop_headers.push(hdr_addr);
    }

    let mut child_summaries = BTreeMap::new();
    for &li in &forest.innermost_order {
        let lp = &forest.loops[li];
        let (iter_c, exit_opt) =
            solve_asm_dag(&blocks, chip.isa, &forest, Some(li), lp.header, loop_bounds, &child_summaries)?;
        let Some(exit_c) = exit_opt else {
            return Err(Box::new(MirDiagnostic::error(
                "E_BOUND_UNBOUNDED_LOOP",
                format!("machine loop header 0x{:x} in `{symbol}` has no exit", blocks[lp.header].start_addr),
                Span::synthetic(),
            )));
        };
        child_summaries.insert(li, (iter_c, exit_c));
    }
    let (_, root_exit) =
        solve_asm_dag(&blocks, chip.isa, &forest, None, 0, loop_bounds, &child_summaries)?;
    let (instructions, cycles) = root_exit.unwrap_or((0, 0));
    let time_ns = chip.cycles_to_ns(cycles).ok_or_else(|| {
        Box::new(MirDiagnostic::error("E_BOUND_OVERFLOW", "nanosecond conversion overflow", Span::synthetic()))
    })?;
    Ok(MachineWcetReport {
        chip_name: chip.name,
        function: symbol.to_owned(),
        instructions,
        cycles,
        time_ns,
        loop_headers,
    })
}

/// Score an executed sequence of machine instruction addresses using the exact same
/// [`ChipModel`] instruction timings (using dynamic branch taken/not-taken transitions).
pub fn score_machine_trace(
    objdump: &str,
    symbol: &str,
    chip: &ChipModel,
    exec_addrs: &[u64],
) -> Result<TraceCost, AsmDiag> {
    let insns = parse_objdump_function(objdump, symbol)?;
    let by_addr: BTreeMap<u64, (usize, &MachineInsn)> = insns
        .iter()
        .enumerate()
        .map(|(i, insn)| (insn.addr, (i, insn)))
        .collect();
    let mut total_insns = 0u64;
    let mut total_cycles = 0u64;
    for (pos, &addr) in exec_addrs.iter().enumerate() {
        let Some(&(idx, insn)) = by_addr.get(&addr) else {
            continue;
        };
        let next_fallthrough = insns.get(idx + 1).map(|i| i.addr);
        let taken = match branch_kind(chip.isa, insn) {
            BranchKind::Cond(_) => exec_addrs
                .get(pos + 1)
                .is_some_and(|&next_addr| Some(next_addr) != next_fallthrough),
            BranchKind::Uncond(_) | BranchKind::Return => true,
            _ => false,
        };
        total_insns += 1;
        total_cycles = total_cycles
            .checked_add(insn_cycles(chip.isa, insn, taken)?)
            .ok_or_else(|| Box::new(MirDiagnostic::error("E_BOUND_OVERFLOW", "trace cycle overflow", Span::synthetic())))?;
    }
    let time_ns = chip.cycles_to_ns(total_cycles).ok_or_else(|| {
        Box::new(MirDiagnostic::error("E_BOUND_OVERFLOW", "nanosecond conversion overflow", Span::synthetic()))
    })?;
    Ok(TraceCost {
        instructions: total_insns,
        cycles: total_cycles,
        time_ns,
    })
}
