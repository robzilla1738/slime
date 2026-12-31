//! Failing-first controls and end-to-end validation for `slime-bind-registers`.

use std::fs;
use std::process::Command;

use slime_bind_registers::{generate_bundle, parse_svd, validate_device, ChipFamily, SlimeEmitOptions};

const SAMPLE_SVD: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<device schemaVersion="1.3">
  <name>K01Demo</name>
  <version>1.0</version>
  <description>Demo Cortex-M / RV32 / Xtensa SVD fixture</description>
  <addressUnitBits>8</addressUnitBits>
  <width>32</width>
  <size>32</size>
  <resetValue>0x00000000</resetValue>
  <resetMask>0xFFFFFFFF</resetMask>
  <peripherals>
    <peripheral>
      <name>UART0</name>
      <baseAddress>0x40004000</baseAddress>
      <addressBlock><offset>0x0</offset><size>0x100</size><usage>registers</usage></addressBlock>
      <interrupt><name>UART0_IRQ</name><value>5</value></interrupt>
      <registers>
        <register>
          <name>DATA</name>
          <addressOffset>0x00</addressOffset>
          <access>read-write</access>
          <fields>
            <field><name>BYTE</name><bitOffset>0</bitOffset><bitWidth>8</bitWidth></field>
          </fields>
        </register>
        <register>
          <name>STATE</name>
          <addressOffset>0x04</addressOffset>
          <access>read-only</access>
          <resetValue>0x00000001</resetValue>
          <fields>
            <field><name>TX_FULL</name><bitRange>[0:0]</bitRange></field>
            <field><name>RX_FULL</name><lsb>1</lsb><msb>1</msb></field>
          </fields>
        </register>
        <register>
          <name>TXKEY</name>
          <addressOffset>0x08</addressOffset>
          <access>write-only</access>
          <fields>
            <field><name>VAL</name><bitOffset>0</bitOffset><bitWidth>8</bitWidth></field>
          </fields>
        </register>
        <register>
          <name>INTSTATUS</name>
          <addressOffset>0x0C</addressOffset>
          <access>read-write</access>
          <fields>
            <field><name>EN</name><bitOffset>0</bitOffset><bitWidth>1</bitWidth></field>
            <field><name>TX_DONE</name><bitOffset>1</bitOffset><bitWidth>1</bitWidth><modifiedWriteValues>oneToClear</modifiedWriteValues></field>
            <field><name>RX_ERR</name><bitOffset>2</bitOffset><bitWidth>1</bitWidth><modifiedWriteValues>zeroToClear</modifiedWriteValues></field>
          </fields>
        </register>
        <register>
          <name>LOCK</name>
          <addressOffset>0x10</addressOffset>
          <access>writeOnce</access>
          <fields>
            <field><name>MAGIC</name><bitOffset>0</bitOffset><bitWidth>16</bitWidth></field>
          </fields>
        </register>
        <register>
          <dim>2</dim>
          <dimIncrement>0x04</dimIncrement>
          <dimIndex>0,1</dimIndex>
          <name>CH%s</name>
          <addressOffset>0x20</addressOffset>
          <fields>
            <field><name>MODE</name><bitOffset>0</bitOffset><bitWidth>2</bitWidth>
              <enumeratedValues>
                <enumeratedValue><name>OFF</name><value>#00</value></enumeratedValue>
                <enumeratedValue><name>ACTIVE</name><value>0b01</value></enumeratedValue>
              </enumeratedValues>
            </field>
          </fields>
        </register>
      </registers>
    </peripheral>
    <peripheral derivedFrom="UART0">
      <name>UART1</name>
      <baseAddress>0x40005000</baseAddress>
      <interrupt><name>UART1_IRQ</name><value>6</value></interrupt>
    </peripheral>
  </peripherals>
</device>
"#;

#[test]
fn parses_valid_svd_generates_deterministic_untrusted_bindings() {
    let opts = SlimeEmitOptions {
        bus_module: None,
        emit_tests: true,
    };
    let b1 = generate_bundle(SAMPLE_SVD, ChipFamily::ArmCortexM, &opts).expect("generate 1");
    let b2 = generate_bundle(SAMPLE_SVD, ChipFamily::ArmCortexM, &opts).expect("generate 2");
    assert_eq!(b1.slime_source, b2.slime_source);
    assert_eq!(b1.c_header, b2.c_header);
    assert_eq!(b1.manifest_json, b2.manifest_json);
    assert_eq!(b1.svd_sha256.len(), 64);
    assert_eq!(b1.device.peripherals.len(), 2);
    assert_eq!(b1.device.peripherals[1].registers.len(), 7);

    // Zero trusted blocks / raw pointers / FFI in generated Slime.
    assert!(!b1.slime_source.contains("@!trusted"));
    assert!(!b1.slime_source.contains("trusted = true"));
    assert!(!b1.slime_source.contains("extern \"c\""));
    assert!(!b1.slime_source.contains("Ptr<"));
    assert!(!b1.slime_source.contains("MutPtr<"));

    // Read-only register STATE must NOT emit write or modify.
    assert!(b1.slime_source.contains("pub fn read_uart0_state"));
    assert!(!b1.slime_source.contains("write_uart0_state"));
    assert!(!b1.slime_source.contains("modify_uart0_state"));

    // Write-only register TXKEY must NOT emit read or modify.
    assert!(b1.slime_source.contains("pub fn write_uart0_txkey"));
    assert!(!b1.slime_source.contains("read_uart0_txkey"));
    assert!(!b1.slime_source.contains("modify_uart0_txkey"));

    // WriteOnce register LOCK emits linear once token.
    assert!(b1.slime_source.contains("pub struct Uart0LockOnce"));
    assert!(b1.slime_source.contains("pub fn write_once_uart0_lock"));
    assert!(!b1.slime_source.contains("pub fn write_uart0_lock("));

    // W1C bit (bit 1) cleared to 0 in modify neutral mask; W0C bit (bit 2) kept 1.
    assert!(b1.slime_source.contains("pub const UART0_INTSTATUS_W1C_MASK: u32 = 2u32;"));
    assert!(b1.slime_source.contains("let neutral = (cur & 0xfffffffdu32) | 4u32"));
    assert!(b1.slime_source.contains("pub fn clear_tx_done()"));

    // Enum constants and dim expansion.
    assert!(b1.slime_source.contains("pub const UART0_CH0_MODE_ACTIVE: u32 = 1u32;"));
    assert!(b1.slime_source.contains("pub const UART1_CH1_ADDR: u32 = 0x40005024u32;"));

    // Compile generated C11 header strictly under clang freestanding.
    let tmp = std::env::temp_dir().join(format!("slime_k01_hdr_{}.c", std::process::id()));
    let obj = tmp.with_extension("o");
    fs::write(&tmp, format!("{}\nint k01_hdr_ok(void) {{ return (int)UART0_BASE; }}\n", b1.c_header)).expect("write c");
    let status = Command::new("clang")
        .args(["-std=c11", "-ffreestanding", "-Wall", "-Wextra", "-Werror", "-pedantic", "-c"])
        .arg(&tmp)
        .arg("-o")
        .arg(&obj)
        .status()
        .expect("run clang");
    let _ = fs::remove_file(&tmp);
    let _ = fs::remove_file(&obj);
    assert!(status.success(), "generated C11 header failed strict freestanding compile");
}

#[test]
fn rejects_malformed_unsafe_and_invalid_svd_inputs() {
    let wrap = |inner: &str| {
        format!(
            r#"<device><name>Bad</name><addressUnitBits>8</addressUnitBits><width>32</width><peripherals>{inner}</peripherals></device>"#
        )
    };

    // 1. XXE / DOCTYPE forbidden.
    let xxe = "<!DOCTYPE device [<!ENTITY x 'boom'>]><device><name>X</name><peripherals/></device>";
    assert!(parse_svd(xxe).is_err());

    // 2. derivedFrom cycle rejected.
    let cycle = wrap(
        r#"<peripheral derivedFrom="B"><name>A</name><baseAddress>0x1000</baseAddress></peripheral>
           <peripheral derivedFrom="A"><name>B</name><baseAddress>0x2000</baseAddress></peripheral>"#,
    );
    assert_eq!(parse_svd(&cycle).expect_err("cycle").code, "SVD019");

    // 3. Overlapping registers without alternateGroup rejected.
    let overlap_reg = wrap(
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>R1</name><addressOffset>0x0</addressOffset></register>
             <register><name>R2</name><addressOffset>0x2</addressOffset></register>
           </registers></peripheral>"#,
    );
    let dev = parse_svd(&overlap_reg).expect("parse");
    assert_eq!(validate_device(&dev, ChipFamily::ArmCortexM).expect_err("align").code, "SVD009");

    let exact_overlap = wrap(
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>R1</name><addressOffset>0x0</addressOffset></register>
             <register><name>R2</name><addressOffset>0x0</addressOffset></register>
           </registers></peripheral>"#,
    );
    let dev = parse_svd(&exact_overlap).expect("parse");
    assert_eq!(validate_device(&dev, ChipFamily::Riscv32).expect_err("overlap").code, "SVD012");

    // 4. Overlapping fields rejected.
    let overlap_field = wrap(
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>R1</name><addressOffset>0x0</addressOffset><fields>
               <field><name>F1</name><bitOffset>0</bitOffset><bitWidth>4</bitWidth></field>
               <field><name>F2</name><bitOffset>3</bitOffset><bitWidth>2</bitWidth></field>
             </fields></register>
           </registers></peripheral>"#,
    );
    let dev = parse_svd(&overlap_field).expect("parse");
    assert_eq!(validate_device(&dev, ChipFamily::ArmCortexM).expect_err("field overlap").code, "SVD015");

    // 5. Field exceeding register width rejected.
    let wide_field = wrap(
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>R1</name><addressOffset>0x0</addressOffset><size>16</size><fields>
               <field><name>F1</name><bitOffset>12</bitOffset><bitWidth>8</bitWidth></field>
             </fields></register>
           </registers></peripheral>"#,
    );
    let dev = parse_svd(&wide_field).expect("parse");
    assert_eq!(validate_device(&dev, ChipFamily::ArmCortexM).expect_err("wide field").code, "SVD014");

    // 6. Xtensa rejects non-32-bit peripheral MMIO registers.
    let byte_reg = wrap(
        r#"<peripheral><name>P</name><baseAddress>0x3FF40000</baseAddress><registers>
             <register><name>R8</name><addressOffset>0x0</addressOffset><size>8</size></register>
           </registers></peripheral>"#,
    );
    let dev = parse_svd(&byte_reg).expect("parse");
    assert!(validate_device(&dev, ChipFamily::ArmCortexM).is_ok());
    assert_eq!(validate_device(&dev, ChipFamily::XtensaLx6).expect_err("lx6 align").code, "SVD010");
    assert_eq!(validate_device(&dev, ChipFamily::XtensaLx7).expect_err("lx7 align").code, "SVD010");

    // 7. Read-only field inside write-only register rejected.
    let bad_access = wrap(
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>W</name><addressOffset>0x0</addressOffset><access>write-only</access><fields>
               <field><name>RO</name><bitOffset>0</bitOffset><bitWidth>1</bitWidth><access>read-only</access></field>
             </fields></register>
           </registers></peripheral>"#,
    );
    let dev = parse_svd(&bad_access).expect("parse");
    assert_eq!(validate_device(&dev, ChipFamily::Riscv32).expect_err("access").code, "SVD016");

    // 8. Enum value out of range rejected.
    let bad_enum = wrap(
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>R</name><addressOffset>0x0</addressOffset><fields>
               <field><name>F</name><bitOffset>0</bitOffset><bitWidth>2</bitWidth>
                 <enumeratedValues><enumeratedValue><name>TOO_BIG</name><value>4</value></enumeratedValue></enumeratedValues>
               </field>
             </fields></register>
           </registers></peripheral>"#,
    );
    let dev = parse_svd(&bad_enum).expect("parse");
    assert_eq!(validate_device(&dev, ChipFamily::ArmCortexM).expect_err("enum range").code, "SVD018");
}

#[test]
fn generated_slime_runs_and_passes_slime_test_and_enforces_linear_and_ro() {
    let opts = SlimeEmitOptions {
        bus_module: None,
        emit_tests: true,
    };
    let bundle = generate_bundle(SAMPLE_SVD, ChipFamily::Riscv32, &opts).expect("bundle");
    let slime_bin = std::env::var("SLIME_BIN").ok().or_else(|| {
        std::env::var("CARGO_TARGET_DIR")
            .ok()
            .map(|d| format!("{d}/debug/slime"))
    }).unwrap_or_else(|| {
        format!("{}/../../target/debug/slime", env!("CARGO_MANIFEST_DIR"))
    });
    assert!(
        std::path::Path::new(&slime_bin).exists(),
        "SLIME_BIN not found at `{slime_bin}` (build slime-cli first or set SLIME_BIN)"
    );
    let dir = std::env::temp_dir().join(format!("slime_k01_gen_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let ok_file = dir.join("regs.slime");
    fs::write(&ok_file, &bundle.slime_source).expect("write regs");

    let out = Command::new(&slime_bin)
        .args(["test"])
        .arg(&ok_file)
        .output()
        .expect("run slime test");
    assert!(
        out.status.success(),
        "slime test failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // Negative control: dropping @linear peripheral token must fail compile.
    let drop_src = format!(
        "{}\npub fn bad_drop() -> u32 {{\n    let _p = Uart0Token {{ base: UART0_BASE }}\n    0u32\n}}\n",
        bundle.slime_source
    );
    let drop_file = dir.join("bad_drop.slime");
    fs::write(&drop_file, drop_src).expect("write bad_drop");
    let bad_out = Command::new(&slime_bin)
        .args(["check"])
        .arg(&drop_file)
        .output()
        .expect("run slime check bad_drop");
    assert!(!bad_out.status.success(), "dropping @linear token must fail check");
    let err_txt = format!(
        "{}{}",
        String::from_utf8_lossy(&bad_out.stdout),
        String::from_utf8_lossy(&bad_out.stderr)
    );
    assert!(err_txt.contains("E_LINEAR_UNCONSUMED"), "unexpected diag: {err_txt}");

    // Negative control: double-write to writeOnce register must fail compile.
    let once_src = format!(
        "{}\n@copy\nstruct MockBus {{ v: u32 }}\nimpl MmioBus32 for MockBus {{\n  fn read_u32(self, _a: u32) -> u32 {{ self.v }}\n  fn write_u32(mut self, _a: u32, v: u32) {{ self.v = v }}\n}}\npub fn bad_twice() {{\n  let mut b = MockBus {{ v: 0u32 }}\n  let t = Uart0Token {{ base: UART0_BASE }}\n  let once = Uart0LockOnce {{ armed: true }}\n  write_once_uart0_lock(mut b, t, take once, Uart0Lock.from_raw(1u32))\n  write_once_uart0_lock(mut b, t, take once, Uart0Lock.from_raw(2u32))\n  let _ = t.release()\n}}\n",
        bundle.slime_source
    );
    let once_file = dir.join("bad_once.slime");
    fs::write(&once_file, once_src).expect("write bad_once");
    let once_out = Command::new(&slime_bin)
        .args(["check"])
        .arg(&once_file)
        .output()
        .expect("run slime check bad_once");
    assert!(!once_out.status.success(), "double writeOnce must fail check");

    // Verify generated code rejects write on read-only register & preserves W1C/W0C on modify.
    let w_ro_src = format!(
        "{}\n@copy\nstruct MockBus {{ v: u32 }}\nimpl MmioBus32 for MockBus {{\n  fn read_u32(self, _a: u32) -> u32 {{ self.v }}\n  fn write_u32(mut self, _a: u32, v: u32) {{ self.v = v }}\n}}\npub fn bad_ro() {{\n  let mut b = MockBus {{ v: 0u32 }}\n  let t = Uart0Token {{ base: UART0_BASE }}\n  write_uart0_state(mut b, t, Uart0State.from_raw(1u32))\n  let _ = t.release()\n}}\n",
        bundle.slime_source
    );
    let ro_file = dir.join("bad_ro.slime");
    fs::write(&ro_file, w_ro_src).expect("write bad_ro");
    let ro_out = Command::new(&slime_bin)
        .args(["check"])
        .arg(&ro_file)
        .output()
        .expect("run slime check bad_ro");
    assert!(!ro_out.status.success(), "writing to read-only register must fail check");

    let w1c_src = format!(
        "{}\n@copy\nstruct MockBus {{ pub v: u32 }}\nimpl MmioBus32 for MockBus {{\n  fn read_u32(self, _a: u32) -> u32 {{ self.v }}\n  fn write_u32(mut self, _a: u32, v: u32) {{ self.v = v }}\n}}\ntest \"w1c_w0c_modify_safety\" {{\n  let mut b = MockBus {{ v: 0b010u32 }}\n  let t = Uart0Token {{ base: UART0_BASE }}\n  let next = modify_uart0_intstatus(mut b, t, 0u32, 1u32)\n  assert next.to_raw() == 0b101u32\n  let _ = t.release()\n}}\n",
        bundle.slime_source
    );
    let w1c_file = dir.join("w1c_ok.slime");
    fs::write(&w1c_file, w1c_src).expect("write w1c_ok");
    let w1c_out = Command::new(&slime_bin)
        .args(["test"])
        .arg(&w1c_file)
        .output()
        .expect("run slime test w1c_ok");
    assert!(
        w1c_out.status.success(),
        "w1c_ok failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&w1c_out.stdout),
        String::from_utf8_lossy(&w1c_out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn round2_aspen_review_regressions_hex_enum_w1c_overflow_and_comment_injection() {
    let wrap = |ver: &str, inner: &str| {
        format!(
            r#"<device><name>Reg</name><version>{ver}</version><addressUnitBits>8</addressUnitBits><width>32</width><peripherals>{inner}</peripherals></device>"#
        )
    };

    // 1. Hex enumeratedValue preserved & out-of-range hex caught by SVD018; binary don't-care skipped.
    let hex_ok = wrap(
        "1.0",
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>R</name><addressOffset>0x0</addressOffset><fields>
               <field><name>F</name><bitOffset>0</bitOffset><bitWidth>2</bitWidth>
                 <enumeratedValues>
                   <enumeratedValue><name>TWO</name><value>0x2</value></enumeratedValue>
                   <enumeratedValue><name>ANY</name><value>#1x</value></enumeratedValue>
                   <enumeratedValue><name>BIN_ANY</name><value>0b0x</value></enumeratedValue>
                 </enumeratedValues>
               </field>
             </fields></register>
           </registers></peripheral>"#,
    );
    let b = generate_bundle(&hex_ok, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
        .expect("valid hex enum bundle");
    assert_eq!(b.device.peripherals[0].registers[0].fields[0].enum_values.len(), 1);
    assert_eq!(b.device.peripherals[0].registers[0].fields[0].enum_values[0].value, 2);
    assert!(b.slime_source.contains("P_R_F_TWO: u32 = 2u32;"));

    let hex_bad = wrap(
        "1.0",
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>R</name><addressOffset>0x0</addressOffset><fields>
               <field><name>F</name><bitOffset>0</bitOffset><bitWidth>2</bitWidth>
                 <enumeratedValues>
                   <enumeratedValue><name>BIG</name><value>0xff</value></enumeratedValue>
                 </enumeratedValues>
               </field>
             </fields></register>
           </registers></peripheral>"#,
    );
    let dev = parse_svd(&hex_bad).expect("parse hex_bad");
    assert_eq!(validate_device(&dev, ChipFamily::ArmCortexM).expect_err("SVD018").code, "SVD018");

    // 2. Fieldless oneToClear register produces full rmw_clear_mask() in both Slime and C11.
    let w1c_fieldless = wrap(
        "1.0",
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>IF</name><addressOffset>0x0</addressOffset>
               <access>read-write</access><modifiedWriteValues>oneToClear</modifiedWriteValues>
             </register>
           </registers></peripheral>"#,
    );
    let wb = generate_bundle(&w1c_fieldless, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
        .expect("w1c fieldless");
    assert_eq!(wb.device.peripherals[0].registers[0].rmw_clear_mask(), 0xFFFF_FFFF);
    assert!(wb.slime_source.contains("let neutral = (cur & 0u32) | 0u32"));
    assert!(wb.c_header.contains("~((uint32_t)0xffffffffU)") || wb.c_header.contains("~(uint32_t)0xffffffffU"));

    // 3. Extreme u32 bounds return BindError instead of panicking on overflow.
    let dim_ovf = wrap(
        "1.0",
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><dim>1</dim><dimIncrement>4</dimIncrement><dimIndex>0-4294967295</dimIndex>
               <name>R%s</name><addressOffset>0x0</addressOffset></register>
           </registers></peripheral>"#,
    );
    assert_eq!(parse_svd(&dim_ovf).expect_err("dim overflow").code, "SVD001");

    let lsb_msb_ovf = wrap(
        "1.0",
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>R</name><addressOffset>0x0</addressOffset><fields>
               <field><name>F</name><lsb>0</lsb><msb>4294967295</msb></field>
             </fields></register>
           </registers></peripheral>"#,
    );
    assert_eq!(parse_svd(&lsb_msb_ovf).expect_err("lsb/msb overflow").code, "SVD014");

    let bitrange_ovf = wrap(
        "1.0",
        r#"<peripheral><name>P</name><baseAddress>0x1000</baseAddress><registers>
             <register><name>R</name><addressOffset>0x0</addressOffset><fields>
               <field><name>F</name><bitRange>[4294967295:0]</bitRange></field>
             </fields></register>
           </registers></peripheral>"#,
    );
    assert_eq!(parse_svd(&bitrange_ovf).expect_err("bitRange overflow").code, "SVD014");

    // 4. Comment breakout / injection via device.version rejected by validate_device AND sanitized on direct emit.
    let slime_inj = wrap("1.0\ntrusted = true", "<peripheral><name>P</name><baseAddress>0x1000</baseAddress></peripheral>");
    let dev_si = parse_svd(&slime_inj).expect("parse si");
    assert_eq!(validate_device(&dev_si, ChipFamily::ArmCortexM).expect_err("newline version").code, "SVD002");
    let direct_s = slime_bind_registers::emit_slime(&dev_si, ChipFamily::ArmCortexM, "00", &SlimeEmitOptions::default());
    assert!(!direct_s.contains("\ntrusted = true"));

    let c_inj = wrap("1.0 */ int evil = 1; /*", "<peripheral><name>P</name><baseAddress>0x1000</baseAddress></peripheral>");
    let dev_ci = parse_svd(&c_inj).expect("parse ci");
    assert_eq!(validate_device(&dev_ci, ChipFamily::ArmCortexM).expect_err("c comment version").code, "SVD002");
    let direct_c = slime_bind_registers::emit_c_header(&dev_ci, ChipFamily::ArmCortexM, "00");
    assert!(!direct_c.contains("1.0 */ int evil"));
}
