//! macOS CoreAudio 48 kHz real-time DSP trial with lock-free live epoch swaps.
//!
//! Usage (macOS arm64/x86_64):
//!   cargo run --release --locked -p slime-cranelift --example dsp_coreaudio_trial -- \
//!     --frames 64 --seconds 10 --output-gain 0.0
//!
//! Drives the default CoreAudio output unit at 48 kHz using a preallocated
//! `PreparedCallback` and a Dekker-synchronized `AtomicPtr<PinnedEpoch>` so the
//! audio callback thread performs zero allocations, zero locks, and zero drops.
//! Superseded epochs are drained and reclaimed strictly on the control thread.
//! Output gain defaults to 0.0 (applied only *after* Slime renders and checks
//! every block) so automated runs do not blast speakers unexpectedly.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("dsp_coreaudio_trial requires macOS CoreAudio/AudioToolbox");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
#[path = "../src/trampoline/allocation_probe.rs"]
mod allocation_probe;
#[cfg(target_os = "macos")]
#[allow(unsafe_code, dead_code)]
#[path = "../tests/support/callback_clock.rs"]
mod callback_clock;

#[cfg(target_os = "macos")]
#[allow(unsafe_code, clippy::unwrap_used, missing_docs)]
mod macos {
    use super::{allocation_probe, callback_clock};

    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use slime_cranelift::{
        CraneliftError, HostArg, JitOptions, LiveSession, PinnedEpoch, PreparedCallback, VerifyMode,
    };
    use slime_mir::*;
    use slime_vm::{NullCapabilities, Value, Vm};

    const SAMPLE_RATE: f64 = 48_000.0;
    const VOICES: usize = 4;

    type OsStatus = i32;
    type AudioObjectId = u32;
    type AudioUnit = *mut c_void;
    type AudioComponent = *mut c_void;

    const K_AUDIO_OBJECT_SYSTEM_OBJECT: AudioObjectId = 1;
    const K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL: u32 = u32::from_be_bytes(*b"glob");
    const K_AUDIO_OBJECT_PROPERTY_SCOPE_OUTPUT: u32 = u32::from_be_bytes(*b"outp");
    const K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN: u32 = 0;
    const K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE: u32 = u32::from_be_bytes(*b"dOut");
    const K_AUDIO_DEVICE_PROPERTY_BUFFER_FRAME_SIZE: u32 = u32::from_be_bytes(*b"fsiz");
    const K_AUDIO_DEVICE_PROPERTY_NOMINAL_SAMPLE_RATE: u32 = u32::from_be_bytes(*b"nsrt");
    const K_AUDIO_DEVICE_PROCESSOR_OVERLOAD: u32 = u32::from_be_bytes(*b"over");

    const K_AUDIO_UNIT_TYPE_OUTPUT: u32 = u32::from_be_bytes(*b"auou");
    const K_AUDIO_UNIT_SUBTYPE_DEFAULT_OUTPUT: u32 = u32::from_be_bytes(*b"def ");
    const K_AUDIO_UNIT_MANUFACTURER_APPLE: u32 = u32::from_be_bytes(*b"appl");
    const K_AUDIO_UNIT_SCOPE_INPUT: u32 = 1;
    const K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT: u32 = 8;
    const K_AUDIO_UNIT_PROPERTY_MAX_FRAMES_PER_SLICE: u32 = 14;
    const K_AUDIO_UNIT_PROPERTY_SET_RENDER_CALLBACK: u32 = 23;

    const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
    const K_AUDIO_FORMAT_FLAGS_F32_NON_INTERLEAVED: u32 = (1 << 0) | (1 << 3) | (1 << 5);

    #[repr(C)]
    struct AudioObjectPropertyAddress {
        selector: u32,
        scope: u32,
        element: u32,
    }

    #[repr(C)]
    struct AudioComponentDescription {
        component_type: u32,
        component_subtype: u32,
        component_manufacturer: u32,
        component_flags: u32,
        component_flags_mask: u32,
    }

    #[repr(C)]
    struct AudioStreamBasicDescription {
        sample_rate: f64,
        format_id: u32,
        format_flags: u32,
        bytes_per_packet: u32,
        frames_per_packet: u32,
        bytes_per_frame: u32,
        channels_per_frame: u32,
        bits_per_channel: u32,
        reserved: u32,
    }

    #[repr(C)]
    struct AudioBuffer {
        number_channels: u32,
        data_byte_size: u32,
        data: *mut c_void,
    }

    #[repr(C)]
    struct AudioBufferList {
        number_buffers: u32,
        buffers: [AudioBuffer; 1],
    }

    type RenderCallback = unsafe extern "C" fn(
        in_ref_con: *mut c_void,
        io_action_flags: *mut u32,
        in_time_stamp: *const c_void,
        in_bus_number: u32,
        in_number_frames: u32,
        io_data: *mut AudioBufferList,
    ) -> OsStatus;

    type PropertyListener = unsafe extern "C" fn(
        object_id: AudioObjectId,
        number_addresses: u32,
        addresses: *const AudioObjectPropertyAddress,
        client_data: *mut c_void,
    ) -> OsStatus;

    #[repr(C)]
    struct AuRenderCallbackStruct {
        input_proc: Option<RenderCallback>,
        input_proc_ref_con: *mut c_void,
    }

    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectGetPropertyData(
            object_id: AudioObjectId,
            address: *const AudioObjectPropertyAddress,
            qualifier_data_size: u32,
            qualifier_data: *const c_void,
            io_data_size: *mut u32,
            out_data: *mut c_void,
        ) -> OsStatus;
        fn AudioObjectSetPropertyData(
            object_id: AudioObjectId,
            address: *const AudioObjectPropertyAddress,
            qualifier_data_size: u32,
            qualifier_data: *const c_void,
            in_data_size: u32,
            in_data: *const c_void,
        ) -> OsStatus;
        fn AudioObjectAddPropertyListener(
            object_id: AudioObjectId,
            address: *const AudioObjectPropertyAddress,
            listener: PropertyListener,
            client_data: *mut c_void,
        ) -> OsStatus;
        fn AudioObjectRemovePropertyListener(
            object_id: AudioObjectId,
            address: *const AudioObjectPropertyAddress,
            listener: PropertyListener,
            client_data: *mut c_void,
        ) -> OsStatus;
    }

    #[link(name = "AudioToolbox", kind = "framework")]
    extern "C" {
        fn AudioComponentFindNext(
            in_component: AudioComponent,
            in_desc: *const AudioComponentDescription,
        ) -> AudioComponent;
        fn AudioComponentInstanceNew(
            in_component: AudioComponent,
            out_instance: *mut AudioUnit,
        ) -> OsStatus;
        fn AudioComponentInstanceDispose(in_unit: AudioUnit) -> OsStatus;
        fn AudioUnitSetProperty(
            in_unit: AudioUnit,
            in_id: u32,
            in_scope: u32,
            in_element: u32,
            in_data: *const c_void,
            in_data_size: u32,
        ) -> OsStatus;
        fn AudioUnitInitialize(in_unit: AudioUnit) -> OsStatus;
        fn AudioUnitUninitialize(in_unit: AudioUnit) -> OsStatus;
        fn AudioOutputUnitStart(ci: AudioUnit) -> OsStatus;
        fn AudioOutputUnitStop(ci: AudioUnit) -> OsStatus;
    }

    fn check_os(status: OsStatus, what: &str) {
        assert_eq!(status, 0, "{what} failed with OSStatus {status}");
    }

    fn max_rss_bytes() -> u64 {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: valid initialized out-pointer to `rusage`.
        let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
        if rc != 0 {
            return 0;
        }
        // SAFETY: getrusage succeeded. On macOS, ru_maxrss is in bytes.
        unsafe { usage.assume_init().ru_maxrss as u64 }
    }

    fn sp() -> Span {
        Span::new(0, 1, 2)
    }

    fn build_soft_clip_fn(gain_scale: f32) -> Function {
        let mut f = Function::new("soft_clip", Type::F32, sp());
        f.is_no_alloc = true;
        let x = f.add_param("x", Type::F32, false, sp());
        let s = f.add_local("s", Type::F32, false, sp());
        let c = f.add_local("c", Type::F32, false, sp());
        let x2 = f.add_local("x2", Type::F32, false, sp());
        let x3 = f.add_local("x3", Type::F32, false, sp());
        let third = f.add_local("third", Type::F32, false, sp());
        let out = f.add_local("out", Type::F32, false, sp());
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::Assign { place: Place::local(s), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x), rhs: Operand::Const(ConstValue::F32(gain_scale)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: Operand::copy_local(s), rhs: Operand::Const(ConstValue::F32(-1.0)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(c), rvalue: Rvalue::BinaryOp { op: BinOp::FMin, lhs: Operand::copy_local(c), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(x2), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(c), rhs: Operand::copy_local(c) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(x3), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(x2), rhs: Operand::copy_local(c) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(third), rvalue: Rvalue::BinaryOp { op: BinOp::FDiv, lhs: Operand::copy_local(x3), rhs: Operand::Const(ConstValue::F32(3.0)) }, span: sp() });
        f.block_mut(b0).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(c), rhs: Operand::copy_local(third) }, span: sp() });
        f.block_mut(b0).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        f
    }

    fn build_polysynth_module(gain_scale: f32) -> (Module, FuncId, FuncId, StructId) {
        let mut m = Module::new("dsp_coreaudio");
        let voice_sid = m.add_struct(StructDef {
            id: StructId(0),
            name: "Voice".into(),
            fields: vec![
                FieldDef { name: "phase".into(), ty: Type::F32, span: sp(), default_value: None },
                FieldDef { name: "inc".into(), ty: Type::F32, span: sp(), default_value: None },
                FieldDef { name: "env".into(), ty: Type::F32, span: sp(), default_value: None },
                FieldDef { name: "stage".into(), ty: Type::U32, span: sp(), default_value: None },
                FieldDef { name: "lp1".into(), ty: Type::F32, span: sp(), default_value: None },
                FieldDef { name: "lp2".into(), ty: Type::F32, span: sp(), default_value: None },
                FieldDef { name: "amp".into(), ty: Type::F32, span: sp(), default_value: None },
            ],
            is_copy: true,
            is_world: false,
            span: sp(),
        });
        let state_sid = m.add_struct(StructDef {
            id: StructId(1),
            name: "SynthState".into(),
            fields: vec![
                FieldDef { name: "voices".into(), ty: Type::Array(Box::new(Type::Struct(voice_sid)), VOICES as u32), span: sp(), default_value: None },
                FieldDef { name: "cutoff".into(), ty: Type::F32, span: sp(), default_value: None },
            ],
            is_copy: true,
            is_world: false,
            span: sp(),
        });
        let soft_clip_id = m.add_function(build_soft_clip_fn(gain_scale));
        let mut sv = Function::new("step_voice", Type::F32, sp());
        sv.is_no_alloc = true;
        let pv = sv.add_param("v", Type::Ref { mutable: true, inner: Box::new(Type::Struct(voice_sid)) }, true, sp());
        let cutoff = sv.add_param("cutoff", Type::F32, false, sp());
        let ph = sv.add_local("ph", Type::F32, true, sp());
        let inc = sv.add_local("inc", Type::F32, false, sp());
        let wrap_c = sv.add_local("wc", Type::Bool, false, sp());
        let saw = sv.add_local("saw", Type::F32, false, sp());
        let env = sv.add_local("env", Type::F32, true, sp());
        let stg = sv.add_local("stg", Type::U32, true, sp());
        let is_atk = sv.add_local("ia", Type::Bool, false, sp());
        let is_dec = sv.add_local("id", Type::Bool, false, sp());
        let is_rel = sv.add_local("ir", Type::Bool, false, sp());
        let atk_done = sv.add_local("ad", Type::Bool, false, sp());
        let dec_done = sv.add_local("dd", Type::Bool, false, sp());
        let rel_done = sv.add_local("rd", Type::Bool, false, sp());
        let lp1 = sv.add_local("lp1", Type::F32, false, sp());
        let lp2 = sv.add_local("lp2", Type::F32, false, sp());
        let diff = sv.add_local("diff", Type::F32, false, sp());
        let scaled = sv.add_local("sc", Type::F32, false, sp());
        let amp = sv.add_local("amp", Type::F32, false, sp());
        let raw = sv.add_local("raw", Type::F32, false, sp());
        let out = sv.add_local("out", Type::F32, false, sp());
        let b0 = sv.add_block(); let b_wrap = sv.add_block(); let b_env = sv.add_block();
        let b_atk = sv.add_block(); let b_atk_clamp = sv.add_block(); let b_not_atk = sv.add_block();
        let b_dec = sv.add_block(); let b_dec_clamp = sv.add_block(); let b_not_dec = sv.add_block();
        let b_rel = sv.add_block(); let b_rel_clamp = sv.add_block(); let b_flt = sv.add_block();
        sv.block_mut(b0).push(Statement::Assign { place: Place::local(ph), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(0))), span: sp() });
        sv.block_mut(b0).push(Statement::Assign { place: Place::local(inc), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(1))), span: sp() });
        sv.block_mut(b0).push(Statement::Assign { place: Place::local(ph), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(ph), rhs: Operand::copy_local(inc) }, span: sp() });
        sv.block_mut(b0).push(Statement::Assign { place: Place::local(wrap_c), rvalue: Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::copy_local(ph), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp() });
        sv.block_mut(b0).set_term(Terminator::Branch { cond: Operand::copy_local(wrap_c), then_block: b_wrap, else_block: b_env, span: sp() });
        sv.block_mut(b_wrap).push(Statement::Assign { place: Place::local(ph), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(ph), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp() });
        sv.block_mut(b_wrap).set_term(Terminator::Goto(b_env));
        sv.block_mut(b_env).push(Statement::Assign { place: Place::local(pv).deref().field(0), rvalue: Rvalue::Use(Operand::copy_local(ph)), span: sp() });
        sv.block_mut(b_env).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(2))), span: sp() });
        sv.block_mut(b_env).push(Statement::Assign { place: Place::local(stg), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(3))), span: sp() });
        sv.block_mut(b_env).push(Statement::Assign { place: Place::local(is_atk), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(stg), rhs: Operand::Const(ConstValue::U32(0)) }, span: sp() });
        sv.block_mut(b_env).set_term(Terminator::Branch { cond: Operand::copy_local(is_atk), then_block: b_atk, else_block: b_not_atk, span: sp() });
        sv.block_mut(b_atk).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(0.002)) }, span: sp() });
        sv.block_mut(b_atk).push(Statement::Assign { place: Place::local(atk_done), rvalue: Rvalue::BinaryOp { op: BinOp::Ge, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp() });
        sv.block_mut(b_atk).set_term(Terminator::Branch { cond: Operand::copy_local(atk_done), then_block: b_atk_clamp, else_block: b_flt, span: sp() });
        sv.block_mut(b_atk_clamp).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(1.0))), span: sp() });
        sv.block_mut(b_atk_clamp).push(Statement::Assign { place: Place::local(stg), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))), span: sp() });
        sv.block_mut(b_atk_clamp).set_term(Terminator::Goto(b_flt));
        sv.block_mut(b_not_atk).push(Statement::Assign { place: Place::local(is_dec), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(stg), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp() });
        sv.block_mut(b_not_atk).set_term(Terminator::Branch { cond: Operand::copy_local(is_dec), then_block: b_dec, else_block: b_not_dec, span: sp() });
        sv.block_mut(b_dec).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(0.0005)) }, span: sp() });
        sv.block_mut(b_dec).push(Statement::Assign { place: Place::local(dec_done), rvalue: Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(0.65)) }, span: sp() });
        sv.block_mut(b_dec).set_term(Terminator::Branch { cond: Operand::copy_local(dec_done), then_block: b_dec_clamp, else_block: b_flt, span: sp() });
        sv.block_mut(b_dec_clamp).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.65))), span: sp() });
        sv.block_mut(b_dec_clamp).push(Statement::Assign { place: Place::local(stg), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))), span: sp() });
        sv.block_mut(b_dec_clamp).set_term(Terminator::Goto(b_flt));
        sv.block_mut(b_not_dec).push(Statement::Assign { place: Place::local(is_rel), rvalue: Rvalue::BinaryOp { op: BinOp::Eq, lhs: Operand::copy_local(stg), rhs: Operand::Const(ConstValue::U32(3)) }, span: sp() });
        sv.block_mut(b_not_dec).set_term(Terminator::Branch { cond: Operand::copy_local(is_rel), then_block: b_rel, else_block: b_flt, span: sp() });
        sv.block_mut(b_rel).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(0.001)) }, span: sp() });
        sv.block_mut(b_rel).push(Statement::Assign { place: Place::local(rel_done), rvalue: Rvalue::BinaryOp { op: BinOp::Le, lhs: Operand::copy_local(env), rhs: Operand::Const(ConstValue::F32(0.0)) }, span: sp() });
        sv.block_mut(b_rel).set_term(Terminator::Branch { cond: Operand::copy_local(rel_done), then_block: b_rel_clamp, else_block: b_flt, span: sp() });
        sv.block_mut(b_rel_clamp).push(Statement::Assign { place: Place::local(env), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp() });
        sv.block_mut(b_rel_clamp).set_term(Terminator::Goto(b_flt));
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(pv).deref().field(2), rvalue: Rvalue::Use(Operand::copy_local(env)), span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(pv).deref().field(3), rvalue: Rvalue::Use(Operand::copy_local(stg)), span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(saw), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(ph), rhs: Operand::Const(ConstValue::F32(2.0)) }, span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(saw), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(saw), rhs: Operand::Const(ConstValue::F32(1.0)) }, span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(amp), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(6))), span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(raw), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(saw), rhs: Operand::copy_local(env) }, span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(raw), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(raw), rhs: Operand::copy_local(amp) }, span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(lp1), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(4))), span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(lp2), rvalue: Rvalue::Use(Operand::Copy(Place::local(pv).deref().field(5))), span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(diff), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(raw), rhs: Operand::copy_local(lp1) }, span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(scaled), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(diff), rhs: Operand::copy_local(cutoff) }, span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(lp1), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(lp1), rhs: Operand::copy_local(scaled) }, span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(diff), rvalue: Rvalue::BinaryOp { op: BinOp::FSub, lhs: Operand::copy_local(lp1), rhs: Operand::copy_local(lp2) }, span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(scaled), rvalue: Rvalue::BinaryOp { op: BinOp::FMul, lhs: Operand::copy_local(diff), rhs: Operand::copy_local(cutoff) }, span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(lp2), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(lp2), rhs: Operand::copy_local(scaled) }, span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(pv).deref().field(4), rvalue: Rvalue::Use(Operand::copy_local(lp1)), span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(pv).deref().field(5), rvalue: Rvalue::Use(Operand::copy_local(lp2)), span: sp() });
        sv.block_mut(b_flt).push(Statement::Assign { place: Place::local(out), rvalue: Rvalue::Use(Operand::copy_local(lp2)), span: sp() });
        sv.block_mut(b_flt).set_term(Terminator::Return { value: Operand::copy_local(out), span: sp() });
        let step_voice_id = m.add_function(sv);

        let mut rb = Function::new("render_block", Type::F32, sp());
        rb.is_pub = true;
        rb.is_no_alloc = true;
        let mut_state = rb.add_param("state", Type::Struct(state_sid), true, sp());
        let out_buf = rb.add_param("out_buf", Type::Slice { mutable: true, elem: Box::new(Type::F32) }, true, sp());
        let frames = rb.add_local("frames", Type::U32, false, sp());
        let i = rb.add_local("i", Type::U32, true, sp());
        let fcond = rb.add_local("fc", Type::Bool, false, sp());
        let vi = rb.add_local("vi", Type::U32, true, sp());
        let vcond = rb.add_local("vc", Type::Bool, false, sp());
        let vref = rb.add_local("vref", Type::Ref { mutable: true, inner: Box::new(Type::Struct(voice_sid)) }, false, sp());
        let cutoff = rb.add_local("cutoff", Type::F32, false, sp());
        let mix = rb.add_local("mix", Type::F32, true, sp());
        let vs = rb.add_local("vs", Type::F32, false, sp());
        let clipped = rb.add_local("clipped", Type::F32, false, sp());
        let peak = rb.add_local("peak", Type::F32, true, sp());
        let abs_s = rb.add_local("abs_s", Type::F32, false, sp());
        let neg_s = rb.add_local("neg_s", Type::F32, false, sp());
        let ni = rb.add_local("ni", Type::U32, false, sp());
        let nvi = rb.add_local("nvi", Type::U32, false, sp());
        let b0 = rb.add_block(); let bh = rb.add_block(); let bf = rb.add_block();
        let bvh = rb.add_block(); let bvb = rb.add_block(); let bvn = rb.add_block();
        let bclip = rb.add_block(); let bstore = rb.add_block(); let be = rb.add_block();
        rb.block_mut(b0).push(Statement::Assign { place: Place::local(frames), rvalue: Rvalue::Len(Place::local(out_buf)), span: sp() });
        rb.block_mut(b0).push(Statement::Assign { place: Place::local(cutoff), rvalue: Rvalue::Use(Operand::Copy(Place::local(mut_state).field(1))), span: sp() });
        rb.block_mut(b0).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp() });
        rb.block_mut(b0).push(Statement::Assign { place: Place::local(peak), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp() });
        rb.block_mut(b0).set_term(Terminator::Goto(bh));
        rb.block_mut(bh).push(Statement::Assign { place: Place::local(fcond), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(i), rhs: Operand::copy_local(frames) }, span: sp() });
        rb.block_mut(bh).set_term(Terminator::Branch { cond: Operand::copy_local(fcond), then_block: bf, else_block: be, span: sp() });
        rb.block_mut(bf).push(Statement::Assign { place: Place::local(mix), rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(0.0))), span: sp() });
        rb.block_mut(bf).push(Statement::Assign { place: Place::local(vi), rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))), span: sp() });
        rb.block_mut(bf).set_term(Terminator::Goto(bvh));
        rb.block_mut(bvh).push(Statement::Assign { place: Place::local(vcond), rvalue: Rvalue::BinaryOp { op: BinOp::Lt, lhs: Operand::copy_local(vi), rhs: Operand::Const(ConstValue::U32(VOICES as u32)) }, span: sp() });
        rb.block_mut(bvh).set_term(Terminator::Branch { cond: Operand::copy_local(vcond), then_block: bvb, else_block: bclip, span: sp() });
        rb.block_mut(bvb).push(Statement::Assign { place: Place::local(vref), rvalue: Rvalue::Borrow { mutable: true, place: Place::local(mut_state).field(0).index(vi) }, span: sp() });
        rb.block_mut(bvb).set_term(Terminator::Call { callee: Operand::FuncRef(step_voice_id), args: vec![Operand::move_local(vref), Operand::copy_local(cutoff)], dst: Some(Place::local(vs)), next: bvn, span: sp() });
        rb.block_mut(bvn).push(Statement::Assign { place: Place::local(mix), rvalue: Rvalue::BinaryOp { op: BinOp::FAdd, lhs: Operand::copy_local(mix), rhs: Operand::copy_local(vs) }, span: sp() });
        rb.block_mut(bvn).push(Statement::Assign { place: Place::local(nvi), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(vi), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp() });
        rb.block_mut(bvn).push(Statement::Assign { place: Place::local(vi), rvalue: Rvalue::Use(Operand::copy_local(nvi)), span: sp() });
        rb.block_mut(bvn).set_term(Terminator::Goto(bvh));
        rb.block_mut(bclip).set_term(Terminator::Call { callee: Operand::FuncRef(soft_clip_id), args: vec![Operand::copy_local(mix)], dst: Some(Place::local(clipped)), next: bstore, span: sp() });
        rb.block_mut(bstore).push(Statement::Assign { place: Place::local(out_buf).index(i), rvalue: Rvalue::Use(Operand::copy_local(clipped)), span: sp() });
        rb.block_mut(bstore).push(Statement::Assign { place: Place::local(neg_s), rvalue: Rvalue::UnaryOp { op: UnOp::FNeg, operand: Operand::copy_local(clipped) }, span: sp() });
        rb.block_mut(bstore).push(Statement::Assign { place: Place::local(abs_s), rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: Operand::copy_local(clipped), rhs: Operand::copy_local(neg_s) }, span: sp() });
        rb.block_mut(bstore).push(Statement::Assign { place: Place::local(peak), rvalue: Rvalue::BinaryOp { op: BinOp::FMax, lhs: Operand::copy_local(peak), rhs: Operand::copy_local(abs_s) }, span: sp() });
        rb.block_mut(bstore).push(Statement::Assign { place: Place::local(ni), rvalue: Rvalue::BinaryOp { op: BinOp::CheckedAdd, lhs: Operand::copy_local(i), rhs: Operand::Const(ConstValue::U32(1)) }, span: sp() });
        rb.block_mut(bstore).push(Statement::Assign { place: Place::local(i), rvalue: Rvalue::Use(Operand::copy_local(ni)), span: sp() });
        rb.block_mut(bstore).set_term(Terminator::Goto(bh));
        rb.block_mut(be).set_term(Terminator::Return { value: Operand::copy_local(peak), span: sp() });
        let render_id = m.add_function(rb);
        (m, soft_clip_id, render_id, state_sid)
    }

    fn initial_synth_state(state_sid: StructId) -> Value {
        let freqs = [220.0f32, 277.18, 329.63, 440.0];
        let voices = freqs
            .iter()
            .map(|&hz| Value::Struct {
                id: StructId(0),
                fields: vec![
                    Value::F32(0.0),
                    Value::F32(hz / SAMPLE_RATE as f32),
                    Value::F32(0.25),
                    Value::U32(0),
                    Value::F32(0.0),
                    Value::F32(0.0),
                    Value::F32(0.25),
                ],
            })
            .collect();
        Value::Struct {
            id: state_sid,
            fields: vec![Value::Array(voices), Value::F32(0.18)],
        }
    }

    /// Exclusively owned by the CoreAudio render callback once started.
    struct RtState {
        prepared: PreparedCallback,
        args: [HostArg; 2],
        output_gain: f32,
        expected_frames: u32,
        current_epoch: AtomicPtr<PinnedEpoch>,
        /// Odd while the RT thread is inside the callback; incremented before
        /// and after each invocation with SeqCst pairing against `current_epoch`.
        rt_seq: AtomicU64,
        /// Highest epoch generation that has completed `call_in_epoch` on the RT thread
        /// (guaranteeing `PreparedCallback::host.module` has transitioned to at least this gen).
        rt_epoch_gen: AtomicU64,
        callbacks: AtomicU64,
        frames_total: AtomicU64,
        unexpected_frames: AtomicU64,
        deadline_misses: AtomicU64,
        rt_allocs: AtomicU64,
        invalid_outputs: AtomicU64,
        callback_errors: AtomicU64,
        max_wall_ns: AtomicU64,
        max_cpu_ns: AtomicU64,
        overloads: AtomicU64,
        samples_ns: Vec<u64>,
        sample_count: usize,
        overflow_samples: AtomicU64,
    }

    unsafe extern "C" fn overload_listener(
        _object_id: AudioObjectId,
        _number_addresses: u32,
        _addresses: *const AudioObjectPropertyAddress,
        client_data: *mut c_void,
    ) -> OsStatus {
        // SAFETY: `client_data` points to `RtState` kept alive past listener removal.
        let state = unsafe { &*(client_data as *const RtState) };
        state.overloads.fetch_add(1, Ordering::Relaxed);
        0
    }

    unsafe extern "C" fn render_proc(
        in_ref_con: *mut c_void,
        _io_action_flags: *mut u32,
        _in_time_stamp: *const c_void,
        _in_bus_number: u32,
        in_number_frames: u32,
        io_data: *mut AudioBufferList,
    ) -> OsStatus {
        // SAFETY: CoreAudio serializes render callbacks for a single unit and
        // `RtState` outlives `AudioOutputUnitStop` + `AudioUnitUninitialize`.
        let rt = unsafe { &mut *(in_ref_con as *mut RtState) };
        let seq = rt.rt_seq.load(Ordering::Relaxed);
        rt.rt_seq.store(seq.wrapping_add(1), Ordering::SeqCst);
        // SAFETY: `current_epoch` points to a heap-allocated `Box<PinnedEpoch>` whose
        // address stays stable when moved between `active_epoch`, `prev`, and `retiring`.
        // The control thread waits for both `wait_rt_quiescent` and `rt_epoch_gen >= next_gen`
        // before dropping `prev`, so this borrow remains valid for the entire callback.
        let epoch_ptr = rt.current_epoch.load(Ordering::SeqCst);
        let epoch = unsafe { &*epoch_ptr };

        let allocs_before = allocation_probe::calls();
        let cpu_before = callback_clock::thread_cpu();
        let t0 = Instant::now();

        let frames = in_number_frames as usize;
        if in_number_frames != rt.expected_frames {
            rt.unexpected_frames.fetch_add(1, Ordering::Relaxed);
        }
        let mut caps = NullCapabilities;
        let result = if frames == rt.expected_frames as usize {
            let res = rt.prepared.call_in_epoch(epoch, &mut rt.args, &mut caps);
            if res.is_ok() {
                rt.rt_epoch_gen.fetch_max(epoch.generation(), Ordering::Release);
            }
            res
        } else {
            Err(CraneliftError::Compile("unexpected frame count".into()))
        };

        let wall_ns = t0.elapsed().as_nanos() as u64;
        let cpu_ns = cpu_before
            .and_then(|before| callback_clock::thread_cpu()?.checked_sub(before))
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let allocs = allocation_probe::calls().wrapping_sub(allocs_before);

        rt.rt_seq.store(seq.wrapping_add(2), Ordering::Release);

        let budget_ns = (in_number_frames as u64).saturating_mul(1_000_000_000) / SAMPLE_RATE as u64;
        rt.callbacks.fetch_add(1, Ordering::Release);
        rt.frames_total.fetch_add(in_number_frames as u64, Ordering::Relaxed);
        rt.rt_allocs.fetch_add(allocs as u64, Ordering::Relaxed);
        if wall_ns > budget_ns {
            rt.deadline_misses.fetch_add(1, Ordering::Relaxed);
        }
        rt.max_wall_ns.fetch_max(wall_ns, Ordering::Relaxed);
        rt.max_cpu_ns.fetch_max(cpu_ns, Ordering::Relaxed);
        if rt.sample_count < rt.samples_ns.len() {
            rt.samples_ns[rt.sample_count] = wall_ns;
            rt.sample_count += 1;
        } else {
            rt.overflow_samples.fetch_add(1, Ordering::Relaxed);
        }

        match result {
            Ok(Value::F32(peak)) if peak.is_finite() && peak > 0.0 && peak <= 1.0 => {
                if !io_data.is_null() {
                    // SAFETY: `io_data` is non-null and provided by CoreAudio with
                    // `number_buffers` float32 non-interleaved channels of `frames` floats.
                    unsafe {
                        let list = &mut *io_data;
                        let gain = rt.output_gain;
                        if let HostArg::Slice { elems, .. } = &rt.args[1] {
                            let ptr = list.buffers.as_mut_ptr();
                            for ch in 0..list.number_buffers as usize {
                                let buf = &mut *ptr.add(ch);
                                if !buf.data.is_null() && buf.data_byte_size >= frames as u32 * 4 {
                                    let dst = std::slice::from_raw_parts_mut(buf.data as *mut f32, frames);
                                    if gain == 0.0 {
                                        dst.fill(0.0);
                                    } else {
                                        for (out, v) in dst.iter_mut().zip(elems.iter()) {
                                            let s = match v {
                                                Value::F32(x) => *x,
                                                _ => 0.0,
                                            };
                                            *out = s * gain;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(_) => {
                rt.invalid_outputs.fetch_add(1, Ordering::Relaxed);
            }
            Err(_) => {
                rt.callback_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
        0
    }

    fn wait_rt_quiescent(rt: &RtState) {
        let seen = rt.rt_seq.load(Ordering::SeqCst);
        if seen & 1 == 1 {
            while rt.rt_seq.load(Ordering::Acquire) == seen {
                std::hint::spin_loop();
            }
        }
    }

    fn verify_pcm_against_vm(
        module: &Module,
        prepared: &mut PreparedCallback,
        epoch: &PinnedEpoch,
        init_state: &Value,
        frames: usize,
        label: &str,
    ) -> f32 {
        let mut vm = Vm::new(module);
        let mut args = [
            HostArg::Value(init_state.clone()),
            HostArg::Slice {
                elem_ty: Type::F32,
                elems: vec![Value::F32(0.0); frames],
            },
        ];
        let mut caps = NullCapabilities;
        let peak_v = prepared.call_in_epoch(epoch, &mut args, &mut caps).unwrap();
        let Value::F32(peak) = peak_v else { panic!("expected f32 peak") };
        let HostArg::Slice { elems, .. } = &args[1] else { unreachable!() };
        let gain_scale = match module.functions[0].blocks[0].stmts[0] {
            Statement::Assign { rvalue: Rvalue::BinaryOp { rhs: Operand::Const(ConstValue::F32(g)), .. }, .. } => g,
            _ => panic!("unexpected soft_clip MIR"),
        };
        // Cross-check Slime VM soft_clip against independent f32 formula and every JIT sample.
        let mut voices = [[0.0f32; 7]; VOICES];
        let freqs = [220.0f32, 277.18, 329.63, 440.0];
        for (idx, &hz) in freqs.iter().enumerate() {
            voices[idx] = [0.0, hz / SAMPLE_RATE as f32, 0.25, 0.0, 0.0, 0.0, 0.25];
        }
        let mut ref_peak = 0.0f32;
        let mut max_err = 0.0f32;
        for (i, sample_v) in elems.iter().enumerate() {
            let mut mix = 0.0f32;
            for v in &mut voices {
                v[0] += v[1];
                if v[0] >= 1.0 { v[0] -= 1.0; }
                let mut stg = v[3] as u32;
                if stg == 0 {
                    v[2] += 0.002;
                    if v[2] >= 1.0 { v[2] = 1.0; stg = 1; }
                } else if stg == 1 {
                    v[2] -= 0.0005;
                    if v[2] <= 0.65 { v[2] = 0.65; stg = 2; }
                } else if stg == 3 {
                    v[2] -= 0.001;
                    if v[2] <= 0.0 { v[2] = 0.0; }
                }
                v[3] = stg as f32;
                let raw = (v[0] * 2.0 - 1.0) * v[2] * v[6];
                v[4] += (raw - v[4]) * 0.18;
                v[5] += (v[4] - v[5]) * 0.18;
                mix += v[5];
            }
            let Value::F32(vm_clipped) = vm.call_by_name("soft_clip", vec![Value::F32(mix)]).unwrap() else {
                panic!("expected f32 soft_clip");
            };
            let c = (mix * gain_scale).clamp(-1.0, 1.0);
            let clipped = c - (c * c * c) / 3.0;
            max_err = max_err.max((vm_clipped - clipped).abs());
            ref_peak = ref_peak.max(clipped.abs());
            let Value::F32(got) = *sample_v else { panic!("expected f32 sample") };
            let err = (got - vm_clipped).abs();
            max_err = max_err.max(err);
            assert!(err <= 1e-6, "{label} sample {i}: got={got} vm={vm_clipped} err={err}");
        }
        let peak_err = (peak - ref_peak).abs();
        assert!(peak_err <= 1e-6, "{label} peak: got={peak} ref={ref_peak} err={peak_err}");
        max_err.max(peak_err)
    }

    fn pct_ns(sorted: &[u64], q: f64) -> u64 {
        if sorted.is_empty() { return 0; }
        let pos = ((sorted.len() - 1) as f64 * q).round() as usize;
        sorted[pos.min(sorted.len() - 1)]
    }

    fn p999_ns(sorted: &[u64]) -> u64 {
        if sorted.len() < 2 { return sorted.first().copied().unwrap_or(0); }
        let pos = (sorted.len() - 1) * 999;
        let lo = pos / 1000;
        let frac = (pos % 1000) as f64 / 1000.0;
        (sorted[lo] as f64 + (sorted[lo + 1] - sorted[lo]) as f64 * frac).round() as u64
    }

    /// RAII cleanup ensuring CoreAudio unit, listener, and buffer size are
    /// always torn down and restored even if an assertion panics mid-trial.
    struct DeviceGuard {
        device_id: AudioObjectId,
        buf_addr: AudioObjectPropertyAddress,
        orig_frames: u32,
        overload_addr: AudioObjectPropertyAddress,
        overload_installed: bool,
        ref_con: *mut c_void,
        unit: AudioUnit,
        initialized: bool,
        started: bool,
    }

    impl Drop for DeviceGuard {
        fn drop(&mut self) {
            // SAFETY: each flag strictly tracks successful acquisition of the
            // matching CoreAudio resource, and `DeviceGuard` is dropped before
            // `RtState` and `active_epoch` so callbacks cease before deallocation.
            unsafe {
                if self.started {
                    let _ = AudioOutputUnitStop(self.unit);
                }
                if self.initialized {
                    let _ = AudioUnitUninitialize(self.unit);
                }
                if !self.unit.is_null() {
                    let _ = AudioComponentInstanceDispose(self.unit);
                }
                if self.overload_installed {
                    let _ = AudioObjectRemovePropertyListener(
                        self.device_id,
                        &self.overload_addr,
                        overload_listener,
                        self.ref_con,
                    );
                }
                let _ = AudioObjectSetPropertyData(
                    self.device_id,
                    &self.buf_addr,
                    0,
                    ptr::null(),
                    std::mem::size_of::<u32>() as u32,
                    &self.orig_frames as *const _ as *const c_void,
                );
            }
        }
    }

    pub fn run() {
        let mut frames = 64u32;
        let mut seconds = 10u64;
        let mut output_gain = 0.0f32;
        let args: Vec<String> = std::env::args().collect();
        let mut idx = 1;
        while idx < args.len() {
            match args[idx].as_str() {
                "--frames" => { frames = args[idx + 1].parse().expect("frames"); idx += 2; }
                "--seconds" => { seconds = args[idx + 1].parse().expect("seconds"); idx += 2; }
                "--output-gain" => { output_gain = args[idx + 1].parse().expect("output-gain"); idx += 2; }
                other => panic!("unknown arg: {other}"),
            }
        }
        assert!(matches!(frames, 64 | 128 | 256), "frames must be 64, 128, or 256");

        let (m, soft_clip_id, render_id, state_sid) = build_polysynth_module(1.0);
        let init_state = initial_synth_state(state_sid);
        let mut session = LiveSession::new(
            m.clone(),
            JitOptions {
                verify_mode: VerifyMode::Full,
                ..Default::default()
            },
        )
        .expect("LiveSession");
        let mut active_epoch = Box::new(session.pin_epoch());
        let mut retiring: Option<(u64, Box<PinnedEpoch>)> = None;
        let mut prepared = session.prepare_callback(render_id).expect("PreparedCallback");
        let init_pcm_err = verify_pcm_against_vm(
            session.module(),
            &mut prepared,
            &active_epoch,
            &init_state,
            frames as usize,
            "initial",
        );

        let capacity = (seconds * SAMPLE_RATE as u64 / frames as u64 + 4096) as usize;
        let mut rt = Box::new(RtState {
            prepared,
            args: [
                HostArg::Value(init_state.clone()),
                HostArg::Slice {
                    elem_ty: Type::F32,
                    elems: vec![Value::F32(0.0); frames as usize],
                },
            ],
            output_gain,
            expected_frames: frames,
            current_epoch: AtomicPtr::new(active_epoch.as_mut()),
            rt_seq: AtomicU64::new(0),
            rt_epoch_gen: AtomicU64::new(active_epoch.generation()),
            callbacks: AtomicU64::new(0),
            frames_total: AtomicU64::new(0),
            unexpected_frames: AtomicU64::new(0),
            deadline_misses: AtomicU64::new(0),
            rt_allocs: AtomicU64::new(0),
            invalid_outputs: AtomicU64::new(0),
            callback_errors: AtomicU64::new(0),
            max_wall_ns: AtomicU64::new(0),
            max_cpu_ns: AtomicU64::new(0),
            overloads: AtomicU64::new(0),
            samples_ns: vec![0; capacity],
            sample_count: 0,
            overflow_samples: AtomicU64::new(0),
        });

        // Query default output device and save its original buffer frame size.
        let mut device_id: AudioObjectId = 0;
        let mut sz = std::mem::size_of::<AudioObjectId>() as u32;
        let dev_addr = AudioObjectPropertyAddress {
            selector: K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE,
            scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
            element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        check_os(
            unsafe { AudioObjectGetPropertyData(K_AUDIO_OBJECT_SYSTEM_OBJECT, &dev_addr, 0, ptr::null(), &mut sz, &mut device_id as *mut _ as *mut c_void) },
            "get default output device",
        );

        let sr_addr = AudioObjectPropertyAddress {
            selector: K_AUDIO_DEVICE_PROPERTY_NOMINAL_SAMPLE_RATE,
            scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
            element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        let mut actual_sr: f64 = 0.0;
        let mut sr_sz = std::mem::size_of::<f64>() as u32;
        check_os(
            unsafe { AudioObjectGetPropertyData(device_id, &sr_addr, 0, ptr::null(), &mut sr_sz, &mut actual_sr as *mut _ as *mut c_void) },
            "get sample rate",
        );
        assert!((actual_sr - SAMPLE_RATE).abs() < 1.0, "device sample rate is {actual_sr}, expected {SAMPLE_RATE}");

        let buf_addr = AudioObjectPropertyAddress {
            selector: K_AUDIO_DEVICE_PROPERTY_BUFFER_FRAME_SIZE,
            scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_OUTPUT,
            element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        let mut orig_frames: u32 = 0;
        let mut bf_sz = std::mem::size_of::<u32>() as u32;
        check_os(
            unsafe { AudioObjectGetPropertyData(device_id, &buf_addr, 0, ptr::null(), &mut bf_sz, &mut orig_frames as *mut _ as *mut c_void) },
            "get original buffer size",
        );
        let overload_addr = AudioObjectPropertyAddress {
            selector: K_AUDIO_DEVICE_PROCESSOR_OVERLOAD,
            scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_OUTPUT,
            element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        let mut guard = DeviceGuard {
            device_id,
            buf_addr: AudioObjectPropertyAddress {
                selector: K_AUDIO_DEVICE_PROPERTY_BUFFER_FRAME_SIZE,
                scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_OUTPUT,
                element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
            },
            orig_frames,
            overload_addr,
            overload_installed: false,
            ref_con: rt.as_mut() as *mut _ as *mut c_void,
            unit: ptr::null_mut(),
            initialized: false,
            started: false,
        };
        check_os(
            unsafe { AudioObjectSetPropertyData(device_id, &guard.buf_addr, 0, ptr::null(), std::mem::size_of::<u32>() as u32, &frames as *const _ as *const c_void) },
            "set buffer size",
        );
        let mut negotiated_frames: u32 = 0;
        check_os(
            unsafe { AudioObjectGetPropertyData(device_id, &guard.buf_addr, 0, ptr::null(), &mut bf_sz, &mut negotiated_frames as *mut _ as *mut c_void) },
            "get negotiated buffer size",
        );
        assert_eq!(negotiated_frames, frames, "CoreAudio negotiated {negotiated_frames} frames, requested {frames}");

        check_os(
            unsafe { AudioObjectAddPropertyListener(device_id, &guard.overload_addr, overload_listener, guard.ref_con) },
            "add overload listener",
        );
        guard.overload_installed = true;

        let desc = AudioComponentDescription {
            component_type: K_AUDIO_UNIT_TYPE_OUTPUT,
            component_subtype: K_AUDIO_UNIT_SUBTYPE_DEFAULT_OUTPUT,
            component_manufacturer: K_AUDIO_UNIT_MANUFACTURER_APPLE,
            component_flags: 0,
            component_flags_mask: 0,
        };
        let comp = unsafe { AudioComponentFindNext(ptr::null_mut(), &desc) };
        assert!(!comp.is_null(), "DefaultOutput AudioComponent not found");
        check_os(unsafe { AudioComponentInstanceNew(comp, &mut guard.unit) }, "AudioComponentInstanceNew");

        let asbd = AudioStreamBasicDescription {
            sample_rate: SAMPLE_RATE,
            format_id: K_AUDIO_FORMAT_LINEAR_PCM,
            format_flags: K_AUDIO_FORMAT_FLAGS_F32_NON_INTERLEAVED,
            bytes_per_packet: 4,
            frames_per_packet: 1,
            bytes_per_frame: 4,
            channels_per_frame: 2,
            bits_per_channel: 32,
            reserved: 0,
        };
        check_os(
            unsafe { AudioUnitSetProperty(guard.unit, K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT, K_AUDIO_UNIT_SCOPE_INPUT, 0, &asbd as *const _ as *const c_void, std::mem::size_of::<AudioStreamBasicDescription>() as u32) },
            "set stream format",
        );
        check_os(
            unsafe { AudioUnitSetProperty(guard.unit, K_AUDIO_UNIT_PROPERTY_MAX_FRAMES_PER_SLICE, K_AUDIO_UNIT_SCOPE_INPUT, 0, &frames as *const _ as *const c_void, std::mem::size_of::<u32>() as u32) },
            "set max frames",
        );
        let cb_struct = AuRenderCallbackStruct {
            input_proc: Some(render_proc),
            input_proc_ref_con: guard.ref_con,
        };
        check_os(
            unsafe { AudioUnitSetProperty(guard.unit, K_AUDIO_UNIT_PROPERTY_SET_RENDER_CALLBACK, K_AUDIO_UNIT_SCOPE_INPUT, 0, &cb_struct as *const _ as *const c_void, std::mem::size_of::<AuRenderCallbackStruct>() as u32) },
            "set render callback",
        );
        check_os(unsafe { AudioUnitInitialize(guard.unit) }, "AudioUnitInitialize");
        guard.initialized = true;
        let rss_start = max_rss_bytes();
        check_os(unsafe { AudioOutputUnitStart(guard.unit) }, "AudioOutputUnitStart");
        guard.started = true;

        let start = Instant::now();
        let mut accepted_swaps = 0u64;
        let mut rejected_swaps = 0u64;
        let mut drained_epochs = 0u64;
        let mut rss_mid = rss_start;
        let swap_interval = Duration::from_millis((seconds * 1000 / 10).clamp(100, 1000));
        let mut next_swap = start + swap_interval;
        let mut recorded_mid = false;

        while start.elapsed() < Duration::from_secs(seconds) {
            if let Some((target_gen, _)) = retiring.as_ref() {
                if rt.rt_epoch_gen.load(Ordering::Acquire) >= *target_gen {
                    drop(retiring.take());
                    drained_epochs += 1;
                }
            }
            if !recorded_mid && start.elapsed() >= Duration::from_secs(seconds / 2) {
                rss_mid = max_rss_bytes();
                recorded_mid = true;
            }
            if Instant::now() >= next_swap && retiring.is_none() {
                let gain = 0.5 + ((accepted_swaps % 10) as f32) * 0.05;
                let mut cand = build_soft_clip_fn(gain);
                cand.id = soft_clip_id;
                session.hot_swap_function(cand).expect("live swap");
                let mut next_epoch = Box::new(session.pin_epoch());
                let target_gen = next_epoch.generation();
                let prev = active_epoch;
                // SAFETY: `Box<PinnedEpoch>` keeps a stable heap address when moved into
                // `active_epoch` or `retiring`; `prev` is not dropped until both
                // `wait_rt_quiescent` and `rt_epoch_gen >= target_gen` succeed.
                rt.current_epoch.store(next_epoch.as_mut(), Ordering::SeqCst);
                wait_rt_quiescent(&rt);
                retiring = Some((target_gen, prev));
                active_epoch = next_epoch;
                accepted_swaps += 1;

                let mut bad_abi = Function::new("soft_clip", Type::F64, sp());
                bad_abi.id = soft_clip_id;
                bad_abi.add_param("x", Type::F32, false, sp());
                let bb = bad_abi.add_block();
                bad_abi.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::F64(0.0)), span: sp() });
                assert!(matches!(session.hot_swap_function(bad_abi), Err(CraneliftError::SignatureMismatch { .. })));
                rejected_swaps += 1;
                next_swap = Instant::now() + swap_interval;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // Stop unit, remove listener, and restore original buffer size before draining.
        drop(guard);
        if retiring.take().is_some() {
            drained_epochs += 1;
        }

        let rss_end = max_rss_bytes();
        let final_pcm_err = verify_pcm_against_vm(
            session.module(),
            &mut rt.prepared,
            &active_epoch,
            &init_state,
            frames as usize,
            "final",
        );
        let n = rt.sample_count;
        let mut sorted = rt.samples_ns[..n].to_vec();
        sorted.sort_unstable();
        let callbacks = rt.callbacks.load(Ordering::Relaxed);
        let misses = rt.deadline_misses.load(Ordering::Relaxed);
        let overloads = rt.overloads.load(Ordering::Relaxed);
        let rt_allocs = rt.rt_allocs.load(Ordering::Relaxed);
        let slime_allocs = rt.prepared.alloc_count();
        let invalid = rt.invalid_outputs.load(Ordering::Relaxed);
        let errors = rt.callback_errors.load(Ordering::Relaxed);
        let unexpected = rt.unexpected_frames.load(Ordering::Relaxed);
        println!(
            "CoreAudio {}Hz {}f {}s (output_gain={output_gain}): callbacks={callbacks} frames={} budget_ns={} p50_ns={} p95_ns={} p99_ns={} p999_ns={} max_ns={} max_cpu_ns={} misses={misses} overloads={overloads} rt_allocs={rt_allocs} slime_allocs={slime_allocs} invalid={invalid} errors={errors} unexpected_frames={unexpected} overflow_samples={} accepted_swaps={accepted_swaps} rejected_swaps={rejected_swaps} drained_epochs={drained_epochs} init_pcm_err={init_pcm_err:.3e} final_pcm_err={final_pcm_err:.3e} rss_bytes=[{rss_start},{rss_mid},{rss_end}]",
            actual_sr as u32,
            negotiated_frames,
            seconds,
            rt.frames_total.load(Ordering::Relaxed),
            (frames as u64) * 1_000_000_000 / SAMPLE_RATE as u64,
            pct_ns(&sorted, 0.50),
            pct_ns(&sorted, 0.95),
            pct_ns(&sorted, 0.99),
            p999_ns(&sorted),
            rt.max_wall_ns.load(Ordering::Relaxed),
            rt.max_cpu_ns.load(Ordering::Relaxed),
            rt.overflow_samples.load(Ordering::Relaxed),
        );
        assert!(callbacks > 0, "no CoreAudio callbacks ran");
        assert_eq!(misses, 0, "CoreAudio deadline misses: {misses}");
        assert_eq!(overloads, 0, "CoreAudio overload events: {overloads}");
        assert_eq!(rt_allocs, 0, "RT thread Rust allocations: {rt_allocs}");
        assert_eq!(slime_allocs, 0, "RT thread Slime allocations: {slime_allocs}");
        assert_eq!(invalid, 0, "invalid audio outputs: {invalid}");
        assert_eq!(errors, 0, "callback errors: {errors}");
        assert_eq!(unexpected, 0, "unexpected frame sizes: {unexpected}");
    }
}

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}
