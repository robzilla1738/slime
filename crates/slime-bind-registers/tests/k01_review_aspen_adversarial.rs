//! Blind adversarial review tests for `slime-bind-registers` (K01).

use slime_bind_registers::{
    generate_bundle, parse_svd, parse_xml, validate_device, ChipFamily, SlimeEmitOptions,
};

fn base_svd(cpu: &str, periphs: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<device schemaVersion="1.3">
  <name>TestChip</name>
  <version>1.0</version>
  <cpu><name>{cpu}</name></cpu>
  <addressUnitBits>8</addressUnitBits>
  <width>32</width>
  <size>32</size>
  <access>read-write</access>
  <resetValue>0x0</resetValue>
  <resetMask>0xffffffff</resetMask>
  <peripherals>
    {periphs}
  </peripherals>
</device>"#
    )
}

#[test]
fn rejects_xxe_doctype_and_custom_entity() {
    let doctype = r#"<?xml version="1.0"?>
<!DOCTYPE device [<!ENTITY xxe SYSTEM "file:///etc/passwd">]>
<device><name>X</name><peripherals/></device>"#;
    assert!(parse_xml(doctype).is_err(), "DOCTYPE/ENTITY must be rejected");
    assert!(parse_svd(doctype).is_err(), "SVD must reject DOCTYPE/ENTITY");

    let custom_ent = base_svd(
        "CM4",
        r#"<peripheral><name>P</name><baseAddress>0x40000000</baseAddress><description>&xxe;</description><registers/></peripheral>"#,
    );
    assert!(parse_svd(&custom_ent).is_err(), "custom entity must be rejected");

    let nested_dtd = base_svd(
        "CM4",
        r#"<!DOCTYPE foo><peripheral><name>P</name><baseAddress>0x40000000</baseAddress><registers/></peripheral>"#,
    );
    assert!(parse_svd(&nested_dtd).is_err(), "inline DTD must be rejected");

    let dup_attr = base_svd(
        "CM4",
        r#"<peripheral a="1" a="2"><name>P</name><baseAddress>0x40000000</baseAddress><registers/></peripheral>"#,
    );
    assert!(parse_svd(&dup_attr).is_err(), "duplicate attribute must be rejected");
}

#[test]
fn rejects_cyclic_and_missing_derived_from() {
    let self_cycle = base_svd(
        "CM4",
        r#"<peripheral derivedFrom="A"><name>A</name><baseAddress>0x40000000</baseAddress></peripheral>"#,
    );
    let err = generate_bundle(&self_cycle, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
        .expect_err("self-cycle must fail");
    assert_eq!(err.code, "SVD019");

    let two_cycle = base_svd(
        "CM4",
        r#"<peripheral derivedFrom="B"><name>A</name><baseAddress>0x40000000</baseAddress></peripheral>
           <peripheral derivedFrom="A"><name>B</name><baseAddress>0x40001000</baseAddress></peripheral>"#,
    );
    let err = generate_bundle(&two_cycle, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
        .expect_err("A->B->A cycle must fail");
    assert_eq!(err.code, "SVD019");

    let missing_reg = base_svd(
        "CM4",
        r#"<peripheral><name>P</name><baseAddress>0x40000000</baseAddress>
             <registers>
               <register derivedFrom="NO_SUCH"><name>R</name><addressOffset>0x0</addressOffset></register>
             </registers>
           </peripheral>"#,
    );
    let err = generate_bundle(&missing_reg, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
        .expect_err("missing register derivedFrom must fail");
    assert_eq!(err.code, "SVD019");
}

#[test]
fn rejects_overlapping_and_out_of_range_bitfields_and_duplicate_reg_addrs() {
    let overlap = base_svd(
        "CM4",
        r#"<peripheral><name>P</name><baseAddress>0x40000000</baseAddress>
             <registers>
               <register>
                 <name>CTRL</name><addressOffset>0x0</addressOffset><size>32</size>
                 <fields>
                   <field><name>A</name><bitOffset>0</bitOffset><bitWidth>4</bitWidth></field>
                   <field><name>B</name><bitOffset>3</bitOffset><bitWidth>2</bitWidth></field>
                 </fields>
               </register>
             </registers>
           </peripheral>"#,
    );
    assert_eq!(
        generate_bundle(&overlap, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
            .expect_err("overlapping fields must fail")
            .code,
        "SVD015"
    );

    let oob_field = base_svd(
        "CM4",
        r#"<peripheral><name>P</name><baseAddress>0x40000000</baseAddress>
             <registers>
               <register>
                 <name>CTRL</name><addressOffset>0x0</addressOffset><size>32</size>
                 <fields>
                   <field><name>HIGH</name><bitOffset>28</bitOffset><bitWidth>5</bitWidth></field>
                 </fields>
               </register>
             </registers>
           </peripheral>"#,
    );
    assert_eq!(
        generate_bundle(&oob_field, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
            .expect_err("bitOffset+bitWidth > 32 must fail")
            .code,
        "SVD014"
    );

    let dup_addr = base_svd(
        "CM4",
        r#"<peripheral><name>P</name><baseAddress>0x40000000</baseAddress>
             <registers>
               <register><name>R0</name><addressOffset>0x4</addressOffset><size>32</size></register>
               <register><name>R1</name><addressOffset>0x4</addressOffset><size>32</size></register>
             </registers>
           </peripheral>"#,
    );
    assert_eq!(
        generate_bundle(&dup_addr, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
            .expect_err("duplicate register address must fail")
            .code,
        "SVD012"
    );

    let addr_wrap = base_svd(
        "CM4",
        r#"<peripheral><name>P</name><baseAddress>0xfffffffc</baseAddress>
             <registers>
               <register><name>R0</name><addressOffset>0x4</addressOffset><size>32</size></register>
             </registers>
           </peripheral>"#,
    );
    assert_eq!(
        generate_bundle(&addr_wrap, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
            .expect_err("32-bit address overflow must fail")
            .code,
        "SVD008"
    );
}

#[test]
fn enforces_xtensa_word_aligned_mmio_and_allows_arm_riscv_byte_reg() {
    let subword = base_svd(
        "ESP32",
        r#"<peripheral><name>UART0</name><baseAddress>0x3ff40000</baseAddress>
             <registers>
               <register><name>FIFO</name><addressOffset>0x0</addressOffset><size>8</size></register>
             </registers>
           </peripheral>"#,
    );
    let dev = parse_svd(&subword).expect("valid XML");
    assert!(validate_device(&dev, ChipFamily::ArmCortexM).is_ok());
    assert!(validate_device(&dev, ChipFamily::Riscv32).is_ok());
    assert_eq!(
        validate_device(&dev, ChipFamily::XtensaLx6)
            .expect_err("xtensa-lx6 must reject 8-bit reg")
            .code,
        "SVD010"
    );
    assert_eq!(
        validate_device(&dev, ChipFamily::XtensaLx7)
            .expect_err("xtensa-lx7 must reject 8-bit reg")
            .code,
        "SVD010"
    );

    let unaligned_32 = base_svd(
        "ESP32",
        r#"<peripheral><name>UART0</name><baseAddress>0x3ff40002</baseAddress>
             <registers>
               <register><name>FIFO</name><addressOffset>0x0</addressOffset><size>32</size></register>
             </registers>
           </peripheral>"#,
    );
    assert_eq!(
        generate_bundle(&unaligned_32, ChipFamily::XtensaLx6, &SlimeEmitOptions::default())
            .expect_err("unaligned 32-bit reg must fail")
            .code,
        "SVD009"
    );
}

#[test]
fn deterministic_output_and_no_unsafe_markers() {
    let svd = base_svd(
        "CM4",
        r#"<peripheral><name>TIMER0</name><baseAddress>0x40000000</baseAddress>
             <registers>
               <register>
                 <name>ISR</name><addressOffset>0x0</addressOffset><size>32</size>
                 <fields>
                   <field><name>OVF</name><bitOffset>0</bitOffset><bitWidth>1</bitWidth><modifiedWriteValues>oneToClear</modifiedWriteValues></field>
                   <field><name>EN</name><bitOffset>1</bitOffset><bitWidth>1</bitWidth></field>
                 </fields>
               </register>
             </registers>
           </peripheral>"#,
    );
    let opts = SlimeEmitOptions {
        bus_module: None,
        emit_tests: true,
    };
    let a = generate_bundle(&svd, ChipFamily::ArmCortexM, &opts).expect("first bundle");
    let b = generate_bundle(&svd, ChipFamily::ArmCortexM, &opts).expect("second bundle");
    assert_eq!(a, b, "repeated generation must be byte-identical");
    assert!(!a.slime_source.contains("trusted = true"));
    assert!(!a.slime_source.contains("@!trusted"));
    assert!(!a.slime_source.contains("extern \"c\""));
    assert!(!a.slime_source.contains("MutPtr<"));
    assert!(!a.slime_source.contains("Ptr<"));
}

#[test]
fn hex_enumerated_values_must_not_be_silently_dropped_or_bypass_svd018() {
    let valid_hex_enum = base_svd(
        "CM4",
        r#"<peripheral><name>CTRLP</name><baseAddress>0x40000000</baseAddress>
             <registers>
               <register>
                 <name>CFG</name><addressOffset>0x0</addressOffset><size>32</size>
                 <fields>
                   <field>
                     <name>MODE</name><bitOffset>0</bitOffset><bitWidth>2</bitWidth>
                     <enumeratedValues>
                       <enumeratedValue><name>FAST</name><value>0x2</value></enumeratedValue>
                     </enumeratedValues>
                   </field>
                 </fields>
               </register>
             </registers>
           </peripheral>"#,
    );
    let dev = parse_svd(&valid_hex_enum).expect("valid hex enum SVD");
    let evs = &dev.peripherals[0].registers[0].fields[0].enum_values;
    assert_eq!(evs.len(), 1, "hex enumeratedValue `0x2` must be parsed, not dropped");
    assert_eq!(evs[0].value, 2);

    let oob_hex_enum = base_svd(
        "CM4",
        r#"<peripheral><name>CTRLP</name><baseAddress>0x40000000</baseAddress>
             <registers>
               <register>
                 <name>CFG</name><addressOffset>0x0</addressOffset><size>32</size>
                 <fields>
                   <field>
                     <name>MODE</name><bitOffset>0</bitOffset><bitWidth>2</bitWidth>
                     <enumeratedValues>
                       <enumeratedValue><name>BAD</name><value>0xff</value></enumeratedValue>
                     </enumeratedValues>
                   </field>
                 </fields>
               </register>
             </registers>
           </peripheral>"#,
    );
    let err = generate_bundle(&oob_hex_enum, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
        .expect_err("hex enumeratedValue 0xff in 2-bit field must fail SVD018");
    assert_eq!(err.code, "SVD018");
}

#[test]
fn fieldless_w1c_register_rmw_must_not_preserve_one_bits() {
    let svd = base_svd(
        "CM4",
        r#"<peripheral><name>INTC</name><baseAddress>0x40000000</baseAddress>
             <registers>
               <register>
                 <name>IRQ_FLAG</name>
                 <addressOffset>0x0</addressOffset>
                 <size>32</size>
                 <access>read-write</access>
                 <modifiedWriteValues>oneToClear</modifiedWriteValues>
               </register>
             </registers>
           </peripheral>"#,
    );
    let bundle = generate_bundle(&svd, ChipFamily::ArmCortexM, &SlimeEmitOptions::default())
        .expect("valid fieldless w1c register");
    let reg = &bundle.device.peripherals[0].registers[0];
    assert_eq!(reg.w1c_mask(), 0xffff_ffff);
    assert_eq!(
        reg.rmw_clear_mask(),
        0xffff_ffff,
        "fieldless oneToClear register must clear all w1c bits to 0 during RMW"
    );
    assert!(
        bundle.slime_source.contains("let neutral = (cur & 0u32) | 0u32"),
        "Slime modify_* must neutralize fieldless W1C bits to 0, got:\n{}",
        bundle.slime_source
    );
    assert!(
        bundle.c_header.contains("~(uint32_t)0xffffffffU"),
        "C11 modify_* must neutralize fieldless W1C bits to 0, got:\n{}",
        bundle.c_header
    );
}

#[test]
fn extreme_bit_range_and_dim_index_must_not_panic() {
    let huge_bit_range = base_svd(
        "CM4",
        r#"<peripheral><name>P</name><baseAddress>0x40000000</baseAddress>
             <registers>
               <register>
                 <name>R</name><addressOffset>0x0</addressOffset><size>32</size>
                 <fields>
                   <field><name>F</name><bitRange>[4294967295:0]</bitRange></field>
                 </fields>
               </register>
             </registers>
           </peripheral>"#,
    );
    let res = generate_bundle(&huge_bit_range, ChipFamily::ArmCortexM, &SlimeEmitOptions::default());
    assert!(res.is_err(), "extreme bitRange must return Err, not panic");

    let huge_dim = base_svd(
        "CM4",
        r#"<peripheral><name>P</name><baseAddress>0x40000000</baseAddress>
             <registers>
               <register>
                 <name>R%s</name><addressOffset>0x0</addressOffset><size>32</size>
                 <dim>1</dim><dimIncrement>4</dimIncrement><dimIndex>0-4294967295</dimIndex>
               </register>
             </registers>
           </peripheral>"#,
    );
    let res2 = generate_bundle(&huge_dim, ChipFamily::ArmCortexM, &SlimeEmitOptions::default());
    assert!(res2.is_err(), "extreme dimIndex must return Err, not panic");
}

#[test]
fn device_version_must_not_inject_code_into_emitted_slime_or_c() {
    let injected = r#"<?xml version="1.0" encoding="utf-8"?>
<device schemaVersion="1.3">
  <name>Inj</name>
  <version>1.0
trusted = true
*/ int evil = 1; /*</version>
  <addressUnitBits>8</addressUnitBits>
  <width>32</width>
  <peripherals>
    <peripheral><name>P</name><baseAddress>0x40000000</baseAddress>
      <registers>
        <register><name>R</name><addressOffset>0x0</addressOffset><size>32</size></register>
      </registers>
    </peripheral>
  </peripherals>
</device>"#;
    if let Ok(bundle) = generate_bundle(injected, ChipFamily::ArmCortexM, &SlimeEmitOptions::default()) {
        assert!(
            !bundle.slime_source.contains("\ntrusted = true"),
            "device.version injected raw Slime code:\n{}",
            bundle.slime_source
        );
        assert!(
            !bundle.c_header.contains("*/ int evil = 1; /*"),
            "device.version broke out of C comment:\n{}",
            bundle.c_header
        );
    }
}
