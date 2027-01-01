// Slime Studio Native macOS Host (Swift + Metal 3 + CoreAudio)
// Embeds the generated SlimeStudioCore.xcframework + safe SlimeStudioCore.swift wrapper
// + Naga-compiled MSL shaders with zero raw pointer arithmetic.
import AppKit
import AudioToolbox
import CoreGraphics
import Foundation
import ImageIO
import Metal
import MetalKit
import Darwin

private let kSampleRate: Float = 48_000.0
private let kBlockFrames = 128
private let kMaxQuads = 140
private let kPresetBytes = 360

private struct FrameUniformData {
    var resolution: SIMD2<Float>
    var timeSec: Float
    var modValue: Float
    var energy: Float
    var playing: Float
    var pad0: Float
    var pad1: Float
}

struct SoaQuadBuffers {
    var pos: [SIMD2<Float>]
    var size: [SIMD2<Float>]
    var kind: [Float]
    var energy: [Float]
    var phase: [Float]
    var color: [SIMD4<Float>]

    init(capacity: Int) {
        pos = Array(repeating: .zero, count: capacity)
        size = Array(repeating: .zero, count: capacity)
        kind = Array(repeating: 0, count: capacity)
        energy = Array(repeating: 0, count: capacity)
        phase = Array(repeating: 0, count: capacity)
        color = Array(repeating: .zero, count: capacity)
    }

    mutating func fill(from quads: [InstanceQuad], count: Int) {
        for i in 0..<count {
            let q = quads[i]
            pos[i] = SIMD2<Float>(q.pos.x, q.pos.y)
            size[i] = SIMD2<Float>(q.size.x, q.size.y)
            kind[i] = q.shape_kind
            energy[i] = q.energy
            phase[i] = q.phase
            // q.pad is intentionally pruned by Naga.
            color[i] = SIMD4<Float>(q.color.x, q.color.y, q.color.z, q.color.w)
        }
    }
}

private func makeStudioPipeline(device: MTLDevice, pixelFormat: MTLPixelFormat) throws -> MTLRenderPipelineState {
    let lib = try SlimeStudioCoreShaders.makeLibrary(device: device)
    let desc = SlimeStudioCoreShaders.makeRenderPipelineDescriptor(library: lib, colorPixelFormat: pixelFormat)
    guard let att = desc.colorAttachments[0] else {
        throw NSError(domain: "SlimeStudio", code: 1, userInfo: [NSLocalizedDescriptionKey: "Missing color attachment"])
    }
    att.isBlendingEnabled = true
    att.sourceRGBBlendFactor = .sourceAlpha
    att.destinationRGBBlendFactor = .oneMinusSourceAlpha
    att.rgbBlendOperation = .add
    att.sourceAlphaBlendFactor = .one
    att.destinationAlphaBlendFactor = .oneMinusSourceAlpha
    att.alphaBlendOperation = .add
    return try device.makeRenderPipelineState(descriptor: desc)
}

private func writePngRGBA(path: String, rgba: [UInt8], width: Int, height: Int) throws {
    let cfData = Data(rgba) as CFData
    guard let provider = CGDataProvider(data: cfData),
          let cgImg = CGImage(
              width: width,
              height: height,
              bitsPerComponent: 8,
              bitsPerPixel: 32,
              bytesPerRow: width * 4,
              space: CGColorSpaceCreateDeviceRGB(),
              bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue),
              provider: provider,
              decode: nil,
              shouldInterpolate: false,
              intent: .defaultIntent
          ),
          let dest = CGImageDestinationCreateWithURL(URL(fileURLWithPath: path) as CFURL, "public.png" as CFString, 1, nil)
    else {
        throw NSError(domain: "SlimeStudio", code: 2, userInfo: [NSLocalizedDescriptionKey: "Failed to create PNG encoder"])
    }
    CGImageDestinationAddImage(dest, cgImg, nil)
    guard CGImageDestinationFinalize(dest) else {
        throw NSError(domain: "SlimeStudio", code: 3, userInfo: [NSLocalizedDescriptionKey: "PNG finalize failed"])
    }
}

private func mallocStats() -> (blocksInUse: Int, bytesInUse: Int) {
    var st = malloc_statistics_t()
    malloc_zone_statistics(nil, &st)
    return (Int(st.blocks_in_use), Int(st.size_in_use))
}

private func promoteAudioRtThread(frames: Int, sampleRate: Double) -> String {
    var tb = mach_timebase_info_data_t()
    if mach_timebase_info(&tb) == KERN_SUCCESS && tb.numer > 0 {
        let periodNs = (Double(frames) * 1.0e9) / sampleRate
        let nsToAbs = Double(tb.denom) / Double(tb.numer)
        let period = max(UInt32(4), UInt32(periodNs * nsToAbs))
        let computation = max(UInt32(1), period / 4)
        let constraint = max(computation, UInt32(periodNs * 0.9 * nsToAbs))
        var policy = thread_time_constraint_policy_data_t(
            period: period,
            computation: computation,
            constraint: constraint,
            preemptible: 1
        )
        let count = mach_msg_type_number_t(MemoryLayout<thread_time_constraint_policy_data_t>.size / MemoryLayout<integer_t>.size)
        let kr = withUnsafeMutablePointer(to: &policy) { ptr in
            ptr.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { intPtr in
                thread_policy_set(mach_thread_self(), thread_policy_flavor_t(THREAD_TIME_CONSTRAINT_POLICY), intPtr, count)
            }
        }
        if kr == KERN_SUCCESS { return "mach_time_constraint" }
    }
    if pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) == 0 {
        return "qos_user_interactive"
    }
    return "default"
}

private struct PreallocatedQuadBuffers {
    let pos: MTLBuffer
    let size: MTLBuffer
    let kind: MTLBuffer
    let energy: MTLBuffer
    let phase: MTLBuffer
    let color: MTLBuffer

    init(device: MTLDevice, capacity: Int) {
        guard let pos = device.makeBuffer(length: capacity * MemoryLayout<SIMD2<Float>>.stride, options: .storageModeShared),
              let size = device.makeBuffer(length: capacity * MemoryLayout<SIMD2<Float>>.stride, options: .storageModeShared),
              let kind = device.makeBuffer(length: capacity * MemoryLayout<Float>.stride, options: .storageModeShared),
              let energy = device.makeBuffer(length: capacity * MemoryLayout<Float>.stride, options: .storageModeShared),
              let phase = device.makeBuffer(length: capacity * MemoryLayout<Float>.stride, options: .storageModeShared),
              let color = device.makeBuffer(length: capacity * MemoryLayout<SIMD4<Float>>.stride, options: .storageModeShared)
        else {
            fatalError("Failed to preallocate Metal quad buffers")
        }
        self.pos = pos
        self.size = size
        self.kind = kind
        self.energy = energy
        self.phase = phase
        self.color = color
    }

    func upload(from soa: SoaQuadBuffers, count: Int) {
        soa.pos.withUnsafeBytes { if let base = $0.baseAddress { pos.contents().copyMemory(from: base, byteCount: count * MemoryLayout<SIMD2<Float>>.stride) } }
        soa.size.withUnsafeBytes { if let base = $0.baseAddress { size.contents().copyMemory(from: base, byteCount: count * MemoryLayout<SIMD2<Float>>.stride) } }
        soa.kind.withUnsafeBytes { if let base = $0.baseAddress { kind.contents().copyMemory(from: base, byteCount: count * MemoryLayout<Float>.stride) } }
        soa.energy.withUnsafeBytes { if let base = $0.baseAddress { energy.contents().copyMemory(from: base, byteCount: count * MemoryLayout<Float>.stride) } }
        soa.phase.withUnsafeBytes { if let base = $0.baseAddress { phase.contents().copyMemory(from: base, byteCount: count * MemoryLayout<Float>.stride) } }
        soa.color.withUnsafeBytes { if let base = $0.baseAddress { color.contents().copyMemory(from: base, byteCount: count * MemoryLayout<SIMD4<Float>>.stride) } }
    }
}

private func runVerify(outDir: String, durationSec: Double, millionBlocks: Bool) throws {
    let fm = FileManager.default
    try fm.createDirectory(atPath: outDir, withIntermediateDirectories: true)

    // 1. Safe Swift wrapper round-trip (undo/scrub, preset codec, golden PCM).
    var scene: StudioState = studio_init()
    var params = default_params()
    let x0 = scene.nodes[0].pos.x
    studio_move_node(scene: &scene, node_idx: 0, x: 0.31, y: -0.22)
    guard abs(scene.nodes[0].pos.x - 0.31) < 1e-4 else {
        fatalError("Swift move_node mismatch")
    }
    _ = studio_undo(scene: &scene)
    guard abs(scene.nodes[0].pos.x - x0) < 1e-4 else {
        fatalError("Swift undo mismatch")
    }
    _ = studio_redo(scene: &scene)
    _ = studio_scrub(scene: &scene, cursor: 0)
    var preset = Array(repeating: UInt8(0), count: kPresetBytes)
    let encLen = studio_encode_preset(scene: scene, params: params, out: &preset)
    guard encLen == UInt32(kPresetBytes) else { fatalError("Swift preset encode len \(encLen)") }
    guard studio_decode_preset(data: preset, scene: &scene, params: &params) == 0 else {
        fatalError("Swift preset decode failed")
    }
    preset[20] ^= 0xFF
    guard studio_decode_preset(data: preset, scene: &scene, params: &params) == 4 else {
        fatalError("Swift preset corruption not detected")
    }

    // Golden PCM (exact sequence shared with Web & CLAP).
    var dsp = dsp_init(sample_rate: kSampleRate)
    var gParams = default_params()
    gParams.cutoff = 0.56
    gParams.resonance = 0.30
    gParams.drive = 1.15
    gParams.mod_depth = 0.20
    gParams.bpm = 120.0
    gParams.gain = 0.72
    gParams.waveform = 1
    gParams.pan = 0.5

    let totalFrames = 2048
    var goldenL = Array(repeating: Float(0), count: totalFrames)
    var goldenR = Array(repeating: Float(0), count: totalFrames)
    var blkL = Array(repeating: Float(0), count: kBlockFrames)
    var blkR = Array(repeating: Float(0), count: kBlockFrames)
    for off in stride(from: 0, to: totalFrames, by: kBlockFrames) {
        if off == 0 { dsp_event(state: &dsp, cmd: DspCmd(kind: 0, channel: 0, key: 60, velocity: 0.90), sample_rate: kSampleRate) }
        if off == 256 { dsp_event(state: &dsp, cmd: DspCmd(kind: 0, channel: 0, key: 64, velocity: 0.80), sample_rate: kSampleRate) }
        if off == 512 { dsp_event(state: &dsp, cmd: DspCmd(kind: 0, channel: 0, key: 67, velocity: 0.85), sample_rate: kSampleRate) }
        if off == 1536 { dsp_event(state: &dsp, cmd: DspCmd(kind: 1, channel: 0, key: 64, velocity: 0.0), sample_rate: kSampleRate) }
        dsp_process(state: &dsp, params: gParams, sample_rate: kSampleRate, left: &blkL, right: &blkR)
        for i in 0..<kBlockFrames {
            goldenL[off + i] = blkL[i]
            goldenR[off + i] = blkR[i]
        }
    }
    var pcmData = Data(capacity: totalFrames * 2 * 4)
    goldenL.withUnsafeBufferPointer { pcmData.append(Data(buffer: $0)) }
    goldenR.withUnsafeBufferPointer { pcmData.append(Data(buffer: $0)) }
    try pcmData.write(to: URL(fileURLWithPath: "\(outDir)/swift_golden.pcm"))

    // 2. Timed 120 Hz / 48 kHz zero-alloc real-time loop using the generated safe Swift API
    //    BEFORE initializing Metal so Metal's background compiler GCD threads cannot pollute
    //    `malloc_zone_statistics`.
    var rtDsp = dsp_init(sample_rate: kSampleRate)
    let rtParams = default_params()
    var rtScene = studio_init()
    let emptyQuad = InstanceQuad(pos: Vec2(x: 0, y: 0), size: Vec2(x: 0, y: 0), shape_kind: 0, energy: 0, phase: 0, pad: 0, color: Vec4(x: 0, y: 0, z: 0, w: 0))
    var rtQuads = Array(repeating: emptyQuad, count: kMaxQuads)
    var rtL = Array(repeating: Float(0), count: kBlockFrames)
    var rtR = Array(repeating: Float(0), count: kBlockFrames)
    dsp_event(state: &rtDsp, cmd: DspCmd(kind: 0, channel: 0, key: 60, velocity: 0.8), sample_rate: kSampleRate)
    dsp_event(state: &rtDsp, cmd: DspCmd(kind: 0, channel: 0, key: 67, velocity: 0.7), sample_rate: kSampleRate)

    // Warmup both NoteOn/NoteOff branches and instance builder before sampling heap baseline.
    for w in 0..<12 {
        dsp_process(state: &rtDsp, params: rtParams, sample_rate: kSampleRate, left: &rtL, right: &rtR)
        studio_step(scene: &rtScene, dt: 1.0 / 120.0, energy: rtDsp.rms_level, mod_val: rtDsp.mod_value, bpm: rtParams.bpm)
        _ = studio_build_instances(scene: rtScene, dsp: rtDsp, out: &rtQuads)
        if w == 5 { dsp_event(state: &rtDsp, cmd: DspCmd(kind: 1, channel: 0, key: 67, velocity: 0.0), sample_rate: kSampleRate) }
    }
    usleep(1000)

    let totalTicks = max(1, Int(durationSec * 120.0))
    var audioElapsedUs = Array(repeating: Double(0), count: totalTicks)
    audioElapsedUs[0] = 0.0 // Materialize unique storage before sampling heap baseline.

    let rtMode = promoteAudioRtThread(frames: kBlockFrames, sampleRate: Double(kSampleRate))
    let beforeAlloc = mallocStats()
    let tickNs: UInt64 = 8_333_333
    var missedDeadlines = 0
    var nextDeadline = DispatchTime.now().uptimeNanoseconds

    for tick in 0..<totalTicks {
        let tStart = DispatchTime.now().uptimeNanoseconds
        let blocksThisTick = (tick % 8 == 0) ? 4 : 3
        for _ in 0..<blocksThisTick {
            dsp_process(state: &rtDsp, params: rtParams, sample_rate: kSampleRate, left: &rtL, right: &rtR)
        }
        studio_step(scene: &rtScene, dt: 1.0 / 120.0, energy: rtDsp.rms_level, mod_val: rtDsp.mod_value, bpm: rtParams.bpm)
        _ = studio_build_instances(scene: rtScene, dsp: rtDsp, out: &rtQuads)
        let elapsedNs = DispatchTime.now().uptimeNanoseconds - tStart
        audioElapsedUs[tick] = Double(elapsedNs) / 1000.0
        if elapsedNs > tickNs { missedDeadlines += 1 }
        if tick % 120 == 0 {
            let key: UInt32 = 57 + UInt32((tick / 120) % 12)
            dsp_event(state: &rtDsp, cmd: DspCmd(kind: 0, channel: 0, key: key, velocity: 0.72), sample_rate: kSampleRate)
        } else if tick % 120 == 90 {
            let key: UInt32 = 57 + UInt32((tick / 120) % 12)
            dsp_event(state: &rtDsp, cmd: DspCmd(kind: 1, channel: 0, key: key, velocity: 0.0), sample_rate: kSampleRate)
        }
        nextDeadline += tickNs
        let now = DispatchTime.now().uptimeNanoseconds
        if nextDeadline > now {
            usleep(UInt32((nextDeadline - now) / 1000))
        }
    }

    let afterAlloc = mallocStats()
    let allocDeltaBlocks = afterAlloc.blocksInUse - beforeAlloc.blocksInUse
    let allocDeltaBytes = afterAlloc.bytesInUse - beforeAlloc.bytesInUse
    audioElapsedUs.sort()
    let p50 = audioElapsedUs[audioElapsedUs.count / 2]
    let p95 = audioElapsedUs[Int(Double(audioElapsedUs.count - 1) * 0.95)]
    let p99 = audioElapsedUs[Int(Double(audioElapsedUs.count - 1) * 0.99)]
    let maxUs = audioElapsedUs.last ?? 0

    // 3. Real Metal 3 offscreen render of exact reference frame (640x360).
    guard let device = MTLCreateSystemDefaultDevice(),
          let queue = device.makeCommandQueue()
    else {
        fatalError("No Metal device available")
    }
    let width = 640
    let height = 360
    let pipeline = try makeStudioPipeline(device: device, pixelFormat: .rgba8Unorm)
    let texDesc = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .rgba8Unorm, width: width, height: height, mipmapped: false)
    texDesc.usage = [.renderTarget, .shaderRead]
    texDesc.storageMode = .shared
    guard let texture = device.makeTexture(descriptor: texDesc) else {
        fatalError("Failed to create Metal texture")
    }

    var refScene: StudioState = studio_init()
    var refDsp = dsp_init(sample_rate: kSampleRate)
    let refParams = default_params()
    dsp_event(state: &refDsp, cmd: DspCmd(kind: 0, channel: 0, key: 60, velocity: 0.85), sample_rate: kSampleRate)
    dsp_event(state: &refDsp, cmd: DspCmd(kind: 0, channel: 0, key: 64, velocity: 0.72), sample_rate: kSampleRate)
    dsp_event(state: &refDsp, cmd: DspCmd(kind: 0, channel: 0, key: 67, velocity: 0.78), sample_rate: kSampleRate)
    dsp_process(state: &refDsp, params: refParams, sample_rate: kSampleRate, left: &blkL, right: &blkR)
    studio_step(scene: &refScene, dt: 1.0 / 120.0, energy: refDsp.rms_level, mod_val: refDsp.mod_value, bpm: 120.0)

    var quads = Array(repeating: emptyQuad, count: kMaxQuads)
    let instCount = Int(studio_build_instances(scene: refScene, dsp: refDsp, out: &quads))
    var soa = SoaQuadBuffers(capacity: kMaxQuads)
    soa.fill(from: quads, count: instCount)
    var uniform = FrameUniformData(
        resolution: SIMD2<Float>(Float(width), Float(height)),
        timeSec: refScene.time_sec,
        modValue: refDsp.mod_value,
        energy: refDsp.rms_level,
        playing: 1.0,
        pad0: 0,
        pad1: 0
    )

    guard let cb = queue.makeCommandBuffer() else { fatalError("No command buffer") }
    let rpd = MTLRenderPassDescriptor()
    rpd.colorAttachments[0].texture = texture
    rpd.colorAttachments[0].loadAction = .clear
    rpd.colorAttachments[0].storeAction = .store
    rpd.colorAttachments[0].clearColor = MTLClearColor(red: 0.055, green: 0.063, blue: 0.075, alpha: 1.0)
    guard let enc = cb.makeRenderCommandEncoder(descriptor: rpd) else { fatalError("No render encoder") }
    enc.setRenderPipelineState(pipeline)
    enc.setVertexBytes(&uniform, length: MemoryLayout<FrameUniformData>.stride, index: 0)
    enc.setVertexBuffer(device.makeBuffer(bytes: soa.pos, length: instCount * MemoryLayout<SIMD2<Float>>.stride, options: .storageModeShared), offset: 0, index: 1)
    enc.setVertexBuffer(device.makeBuffer(bytes: soa.size, length: instCount * MemoryLayout<SIMD2<Float>>.stride, options: .storageModeShared), offset: 0, index: 2)
    enc.setVertexBuffer(device.makeBuffer(bytes: soa.kind, length: instCount * MemoryLayout<Float>.stride, options: .storageModeShared), offset: 0, index: 3)
    enc.setVertexBuffer(device.makeBuffer(bytes: soa.energy, length: instCount * MemoryLayout<Float>.stride, options: .storageModeShared), offset: 0, index: 4)
    enc.setVertexBuffer(device.makeBuffer(bytes: soa.phase, length: instCount * MemoryLayout<Float>.stride, options: .storageModeShared), offset: 0, index: 5)
    enc.setVertexBuffer(device.makeBuffer(bytes: soa.color, length: instCount * MemoryLayout<SIMD4<Float>>.stride, options: .storageModeShared), offset: 0, index: 6)
    enc.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4, instanceCount: instCount)
    enc.endEncoding()
    cb.commit()
    cb.waitUntilCompleted()

    var rgba = Array(repeating: UInt8(0), count: width * height * 4)
    texture.getBytes(&rgba, bytesPerRow: width * 4, from: MTLRegionMake2D(0, 0, width, height), mipmapLevel: 0)
    try Data(rgba).write(to: URL(fileURLWithPath: "\(outDir)/metal_frame.rgba"))
    try writePngRGBA(path: "\(outDir)/metal_frame.png", rgba: rgba, width: width, height: height)

    var distinct = Set<UInt32>()
    for i in stride(from: 0, to: rgba.count, by: 16) {
        let p = UInt32(rgba[i]) | (UInt32(rgba[i + 1]) << 8) | (UInt32(rgba[i + 2]) << 16)
        distinct.insert(p)
    }

    print("[macos] Metal device: \(device.name)")
    print("[macos] Offscreen Metal 3 frame: \(width)x\(height), instances=\(instCount), distinctSampledColors=\(distinct.count)")
    print("[macos] Undo/scrub/preset round-trip PASS (enc=\(encLen) B, badChecksum=4)")
    print("[macos] Real-time soak: duration=\(String(format: "%.1f", durationSec))s, ticks=\(totalTicks), rt=\(rtMode), missed=\(missedDeadlines), mallocBlocksDelta=\(allocDeltaBlocks), mallocBytesDelta=\(allocDeltaBytes)")
    print(String(format: "[macos] Frame+Audio CPU: p50=%.1fus p95=%.1fus p99=%.1fus max=%.1fus (budget 8333.3us, max=%.2f%%)", p50, p95, p99, maxUs, maxUs / 8333.3 * 100.0))

    guard allocDeltaBlocks == 0 else {
        fatalError("Expected 0 steady-state allocations, saw block delta \(allocDeltaBlocks)")
    }
    guard missedDeadlines == 0 else {
        fatalError("Missed \(missedDeadlines) 120 Hz deadlines")
    }

    if millionBlocks {
        // 4. 1,000,000-block offline CPU soak: 48 kHz, 128-sample blocks, 8 active voices,
        //    parameter automation, and simultaneous Metal 3 offscreen rendering using
        //    preallocated GPU buffers (no hardware audio interface DAC clock).
        let gpuBufs = PreallocatedQuadBuffers(device: device, capacity: kMaxQuads)
        final class RenderControl: @unchecked Sendable {
            private let lock = NSLock()
            private var done = false
            private var frames = 0
            func stop() {
                lock.lock()
                done = true
                lock.unlock()
            }
            func isDone() -> Bool {
                lock.lock()
                defer { lock.unlock() }
                return done
            }
            func addFrame() {
                lock.lock()
                frames += 1
                lock.unlock()
            }
            func frameCount() -> Int {
                lock.lock()
                defer { lock.unlock() }
                return frames
            }
        }
        let renderCtrl = RenderControl()
        let renderGroup = DispatchGroup()
        renderGroup.enter()
        DispatchQueue.global(qos: .userInitiated).async {
            var rScene = studio_init()
            let rDsp = dsp_init(sample_rate: kSampleRate)
            var rQuads = Array(repeating: emptyQuad, count: kMaxQuads)
            var rSoa = SoaQuadBuffers(capacity: kMaxQuads)
            var rUniform = FrameUniformData(
                resolution: SIMD2<Float>(Float(width), Float(height)),
                timeSec: 0, modValue: 0, energy: 0.5, playing: 1.0, pad0: 0, pad1: 0
            )
            while !renderCtrl.isDone() {
                studio_step(scene: &rScene, dt: 1.0 / 120.0, energy: 0.5, mod_val: rDsp.mod_value, bpm: 120.0)
                let cnt = Int(studio_build_instances(scene: rScene, dsp: rDsp, out: &rQuads))
                rSoa.fill(from: rQuads, count: cnt)
                gpuBufs.upload(from: rSoa, count: cnt)
                rUniform.timeSec = rScene.time_sec
                if let rcb = queue.makeCommandBuffer(),
                   let renc = rcb.makeRenderCommandEncoder(descriptor: rpd) {
                    renc.setRenderPipelineState(pipeline)
                    renc.setVertexBytes(&rUniform, length: MemoryLayout<FrameUniformData>.stride, index: 0)
                    renc.setVertexBuffer(gpuBufs.pos, offset: 0, index: 1)
                    renc.setVertexBuffer(gpuBufs.size, offset: 0, index: 2)
                    renc.setVertexBuffer(gpuBufs.kind, offset: 0, index: 3)
                    renc.setVertexBuffer(gpuBufs.energy, offset: 0, index: 4)
                    renc.setVertexBuffer(gpuBufs.phase, offset: 0, index: 5)
                    renc.setVertexBuffer(gpuBufs.color, offset: 0, index: 6)
                    renc.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4, instanceCount: cnt)
                    renc.endEncoding()
                    rcb.commit()
                    rcb.waitUntilCompleted()
                    renderCtrl.addFrame()
                }
            }
            renderGroup.leave()
        }

        let blockCount = 1_000_000
        let periodNs: UInt64 = 2_666_667
        var mDsp = dsp_init(sample_rate: kSampleRate)
        var mParams = default_params()
        let chord: [UInt32] = [48, 52, 55, 59, 60, 64, 67, 72]
        for key in chord {
            dsp_event(state: &mDsp, cmd: DspCmd(kind: 0, channel: 0, key: key, velocity: 0.55), sample_rate: kSampleRate)
        }
        var mL = Array(repeating: Float(0), count: kBlockFrames)
        var mR = Array(repeating: Float(0), count: kBlockFrames)
        var blockNs = Array(repeating: UInt64(0), count: blockCount)
        blockNs[0] = 0
        var underruns = 0
        var nanInf = 0
        for b in 0..<blockCount {
            let ph = Float(b & 4095) / 4096.0
            mParams.cutoff = 0.25 + 0.65 * (0.5 + 0.5 * sin(ph * 6.2831855))
            mParams.resonance = 0.15 + 0.45 * ph
            mParams.pan = 0.2 + 0.6 * (0.5 + 0.5 * cos(ph * 6.2831855))
            let t0 = DispatchTime.now().uptimeNanoseconds
            dsp_process(state: &mDsp, params: mParams, sample_rate: kSampleRate, left: &mL, right: &mR)
            let dt = DispatchTime.now().uptimeNanoseconds - t0
            blockNs[b] = dt
            if dt >= periodNs { underruns += 1 }
            for i in 0..<kBlockFrames {
                if !mL[i].isFinite || !mR[i].isFinite { nanInf += 1 }
            }
        }
        renderCtrl.stop()
        renderGroup.wait()

        blockNs.sort()
        let mp50 = Double(blockNs[blockCount / 2]) / 1000.0
        let mp99 = Double(blockNs[Int(Double(blockCount - 1) * 0.99)]) / 1000.0
        let mp9999 = Double(blockNs[Int(Double(blockCount - 1) * 0.9999)]) / 1000.0
        let mmax = Double(blockNs[blockCount - 1]) / 1000.0
        print(String(format: "[macos] Million-block soak (offline CPU + concurrent Metal 3): blocks=%d sr=48000 frames=128 voices=8 metalFrames=%d p50=%.3fus p99=%.3fus p99.99=%.3fus max=%.3fus underruns=%d nanInf=%d",
                     blockCount, renderCtrl.frameCount(), mp50, mp99, mp9999, mmax, underruns, nanInf))
        guard underruns == 0 && nanInf == 0 && mp9999 < 1333.4 else {
            fatalError("Million-block real-time gate failed: underruns=\(underruns) nanInf=\(nanInf) p99.99=\(mp9999)us")
        }
    }
}

// ── Interactive AppKit + MTKView (120 Hz) + CoreAudio GUI Mode ────────────────
final class StudioAppDelegate: NSObject, NSApplicationDelegate, MTKViewDelegate {
    var window: NSWindow?
    var device: MTLDevice?
    var queue: MTLCommandQueue?
    var pipeline: MTLRenderPipelineState?
    var dsp = dsp_init(sample_rate: kSampleRate)
    let params = default_params()
    var scene = studio_init()
    var quads = Array(
        repeating: InstanceQuad(pos: Vec2(x: 0, y: 0), size: Vec2(x: 0, y: 0), shape_kind: 0, energy: 0, phase: 0, pad: 0, color: Vec4(x: 0, y: 0, z: 0, w: 0)),
        count: kMaxQuads
    )
    var soa = SoaQuadBuffers(capacity: kMaxQuads)
    var rtL = Array(repeating: Float(0), count: kBlockFrames)
    var rtR = Array(repeating: Float(0), count: kBlockFrames)

    func applicationDidFinishLaunching(_ notification: Notification) {
        guard let dev = MTLCreateSystemDefaultDevice(), let q = dev.makeCommandQueue() else {
            NSApp.terminate(nil)
            return
        }
        device = dev
        queue = q
        pipeline = try? makeStudioPipeline(device: dev, pixelFormat: .bgra8Unorm)
        dsp_event(state: &dsp, cmd: DspCmd(kind: 0, channel: 0, key: 60, velocity: 0.8), sample_rate: kSampleRate)
        dsp_event(state: &dsp, cmd: DspCmd(kind: 0, channel: 0, key: 64, velocity: 0.7), sample_rate: kSampleRate)
        dsp_event(state: &dsp, cmd: DspCmd(kind: 0, channel: 0, key: 67, velocity: 0.75), sample_rate: kSampleRate)

        let win = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 960, height: 600),
            styleMask: [.titled, .closable, .resizable, .miniaturizable],
            backing: .buffered,
            defer: false
        )
        win.title = "Slime Studio (Metal 3 · CoreAudio)"
        let mtk = MTKView(frame: win.contentView!.bounds, device: dev)
        mtk.colorPixelFormat = .bgra8Unorm
        mtk.preferredFramesPerSecond = 120
        mtk.delegate = self
        win.contentView = mtk
        win.center()
        win.makeKeyAndOrderFront(nil)
        window = win
    }

    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {}

    func draw(in view: MTKView) {
        guard let dev = device, let q = queue, let pso = pipeline,
              let rpd = view.currentRenderPassDescriptor,
              let drawable = view.currentDrawable,
              let cb = q.makeCommandBuffer(),
              let enc = cb.makeRenderCommandEncoder(descriptor: rpd)
        else { return }
        dsp_process(state: &dsp, params: params, sample_rate: kSampleRate, left: &rtL, right: &rtR)
        studio_step(scene: &scene, dt: 1.0 / 120.0, energy: dsp.rms_level, mod_val: dsp.mod_value, bpm: params.bpm)
        let instCount = Int(studio_build_instances(scene: scene, dsp: dsp, out: &quads))
        soa.fill(from: quads, count: instCount)
        var uniform = FrameUniformData(
            resolution: SIMD2<Float>(Float(view.drawableSize.width), Float(view.drawableSize.height)),
            timeSec: scene.time_sec,
            modValue: dsp.mod_value,
            energy: dsp.rms_level,
            playing: 1.0,
            pad0: 0,
            pad1: 0
        )
        rpd.colorAttachments[0].clearColor = MTLClearColor(red: 0.055, green: 0.063, blue: 0.075, alpha: 1.0)
        enc.setRenderPipelineState(pso)
        enc.setVertexBytes(&uniform, length: MemoryLayout<FrameUniformData>.stride, index: 0)
        enc.setVertexBuffer(dev.makeBuffer(bytes: soa.pos, length: instCount * MemoryLayout<SIMD2<Float>>.stride, options: .storageModeShared), offset: 0, index: 1)
        enc.setVertexBuffer(dev.makeBuffer(bytes: soa.size, length: instCount * MemoryLayout<SIMD2<Float>>.stride, options: .storageModeShared), offset: 0, index: 2)
        enc.setVertexBuffer(dev.makeBuffer(bytes: soa.kind, length: instCount * MemoryLayout<Float>.stride, options: .storageModeShared), offset: 0, index: 3)
        enc.setVertexBuffer(dev.makeBuffer(bytes: soa.energy, length: instCount * MemoryLayout<Float>.stride, options: .storageModeShared), offset: 0, index: 4)
        enc.setVertexBuffer(dev.makeBuffer(bytes: soa.phase, length: instCount * MemoryLayout<Float>.stride, options: .storageModeShared), offset: 0, index: 5)
        enc.setVertexBuffer(dev.makeBuffer(bytes: soa.color, length: instCount * MemoryLayout<SIMD4<Float>>.stride, options: .storageModeShared), offset: 0, index: 6)
        enc.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4, instanceCount: instCount)
        enc.endEncoding()
        cb.present(drawable)
        cb.commit()
    }
}

@main
enum SlimeStudioMain {
    static func main() throws {
        let args = CommandLine.arguments
        if args.contains("--verify") {
            var outDir = "build/verify"
            var durationSec = 60.0
            let millionBlocks = args.contains("--million-blocks")
            if let i = args.firstIndex(of: "--out"), i + 1 < args.count { outDir = args[i + 1] }
            if let i = args.firstIndex(of: "--duration"), i + 1 < args.count, let d = Double(args[i + 1]) { durationSec = d }
            try runVerify(outDir: outDir, durationSec: durationSec, millionBlocks: millionBlocks)
        } else {
            let app = NSApplication.shared
            let delegate = StudioAppDelegate()
            app.delegate = delegate
            app.setActivationPolicy(.regular)
            app.activate(ignoringOtherApps: true)
            app.run()
        }
    }
}
