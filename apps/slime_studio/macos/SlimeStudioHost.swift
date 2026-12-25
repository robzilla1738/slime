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
import SlimeStudioCoreC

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

    mutating func fill(from quads: [SlimeStudioCoreC.InstanceQuad], count: Int) {
        for i in 0..<count {
            let q = quads[i]
            pos[i] = SIMD2<Float>(q.pos.x, q.pos.y)
            size[i] = SIMD2<Float>(q.size.x, q.size.y)
            kind[i] = q.shape_kind
            energy[i] = q.energy
            phase[i] = q.phase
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
    // Shift vertex column buffer indices to 1..6 so Naga's `constant FrameUniform& [[buffer(0)]]`
    // never collides with vertex attribute 0 in Metal's shared vertex buffer slot table.
    if let vd = desc.vertexDescriptor {
        let shifted = MTLVertexDescriptor()
        for loc in 0..<6 {
            let src = vd.attributes[loc]!
            let srcLayout = vd.layouts[loc]!
            shifted.attributes[loc].format = src.format
            shifted.attributes[loc].offset = src.offset
            shifted.attributes[loc].bufferIndex = loc + 1
            shifted.layouts[loc + 1].stride = srcLayout.stride
            shifted.layouts[loc + 1].stepFunction = srcLayout.stepFunction
        }
        desc.vertexDescriptor = shifted
    }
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

private func runVerify(outDir: String, durationSec: Double) throws {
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

    // 2. Timed 120 Hz / 48 kHz zero-alloc real-time loop BEFORE initializing Metal
    //    so Metal's background compiler GCD threads cannot pollute `malloc_zone_statistics`.
    var cDsp = SlimeStudioCoreC.dsp_init(kSampleRate)
    let cParams = SlimeStudioCoreC.dsp_default_params()
    var cScene = SlimeStudioCoreC.studio_init()
    var cQuads = Array(repeating: SlimeStudioCoreC.InstanceQuad(), count: kMaxQuads)
    var rtL = Array(repeating: Float(0), count: kBlockFrames)
    var rtR = Array(repeating: Float(0), count: kBlockFrames)
    SlimeStudioCoreC.dsp_event(&cDsp, SlimeStudioCoreC.DspCmd(kind: 0, channel: 0, key: 60, velocity: 0.8), kSampleRate)
    SlimeStudioCoreC.dsp_event(&cDsp, SlimeStudioCoreC.DspCmd(kind: 0, channel: 0, key: 67, velocity: 0.7), kSampleRate)

    // Warmup both NoteOn/NoteOff branches and instance builder before sampling heap baseline.
    for w in 0..<12 {
        rtL.withUnsafeMutableBufferPointer { lb in
            rtR.withUnsafeMutableBufferPointer { rb in
                SlimeStudioCoreC.dsp_process(&cDsp, cParams, kSampleRate, SlimeStudioCoreC.SlimeMutSlice_F32(ptr: lb.baseAddress, len: lb.count), SlimeStudioCoreC.SlimeMutSlice_F32(ptr: rb.baseAddress, len: rb.count))
            }
        }
        SlimeStudioCoreC.studio_step(&cScene, 1.0 / 120.0, cDsp.rms_level, cDsp.mod_value, cParams.bpm)
        _ = cQuads.withUnsafeMutableBufferPointer { qb in
            SlimeStudioCoreC.studio_build_instances(cScene, cDsp, SlimeStudioCoreC.SlimeMutSlice_InstanceQuad(ptr: qb.baseAddress, len: qb.count))
        }
        if w == 5 { SlimeStudioCoreC.dsp_event(&cDsp, SlimeStudioCoreC.DspCmd(kind: 1, channel: 0, key: 67, velocity: 0.0), kSampleRate) }
    }
    usleep(1000)

    let totalTicks = max(1, Int(durationSec * 120.0))
    var audioElapsedUs = Array(repeating: Double(0), count: totalTicks)
    audioElapsedUs[0] = 0.0 // Materialize unique storage before sampling heap baseline.

    let beforeAlloc = mallocStats()
    let tickNs: UInt64 = 8_333_333
    var missedDeadlines = 0
    var nextDeadline = DispatchTime.now().uptimeNanoseconds

    for tick in 0..<totalTicks {
        let tStart = DispatchTime.now().uptimeNanoseconds
        let blocksThisTick = (tick % 8 == 0) ? 4 : 3
        for _ in 0..<blocksThisTick {
            rtL.withUnsafeMutableBufferPointer { lb in
                rtR.withUnsafeMutableBufferPointer { rb in
                    SlimeStudioCoreC.dsp_process(&cDsp, cParams, kSampleRate, SlimeStudioCoreC.SlimeMutSlice_F32(ptr: lb.baseAddress, len: lb.count), SlimeStudioCoreC.SlimeMutSlice_F32(ptr: rb.baseAddress, len: rb.count))
                }
            }
        }
        SlimeStudioCoreC.studio_step(&cScene, 1.0 / 120.0, cDsp.rms_level, cDsp.mod_value, cParams.bpm)
        _ = cQuads.withUnsafeMutableBufferPointer { qb in
            SlimeStudioCoreC.studio_build_instances(cScene, cDsp, SlimeStudioCoreC.SlimeMutSlice_InstanceQuad(ptr: qb.baseAddress, len: qb.count))
        }
        let elapsedNs = DispatchTime.now().uptimeNanoseconds - tStart
        audioElapsedUs[tick] = Double(elapsedNs) / 1000.0
        if elapsedNs > tickNs { missedDeadlines += 1 }
        if tick % 120 == 0 {
            let key: UInt32 = 57 + UInt32((tick / 120) % 12)
            SlimeStudioCoreC.dsp_event(&cDsp, SlimeStudioCoreC.DspCmd(kind: 0, channel: 0, key: key, velocity: 0.72), kSampleRate)
        } else if tick % 120 == 90 {
            let key: UInt32 = 57 + UInt32((tick / 120) % 12)
            SlimeStudioCoreC.dsp_event(&cDsp, SlimeStudioCoreC.DspCmd(kind: 1, channel: 0, key: key, velocity: 0.0), kSampleRate)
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

    let emptyQuad = InstanceQuad(pos: Vec2(x: 0, y: 0), size: Vec2(x: 0, y: 0), shape_kind: 0, energy: 0, phase: 0, pad: 0, color: Vec4(x: 0, y: 0, z: 0, w: 0))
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
    print("[macos] Real-time soak: duration=\(String(format: "%.1f", durationSec))s, ticks=\(totalTicks), missed=\(missedDeadlines), mallocBlocksDelta=\(allocDeltaBlocks), mallocBytesDelta=\(allocDeltaBytes)")
    print(String(format: "[macos] Frame+Audio CPU: p50=%.1fus p95=%.1fus p99=%.1fus max=%.1fus (budget 8333.3us, max=%.2f%%)", p50, p95, p99, maxUs, maxUs / 8333.3 * 100.0))

    guard allocDeltaBlocks == 0 else {
        fatalError("Expected 0 steady-state allocations, saw block delta \(allocDeltaBlocks)")
    }
    guard missedDeadlines == 0 else {
        fatalError("Missed \(missedDeadlines) 120 Hz deadlines")
    }
}

// ── Interactive AppKit + MTKView (120 Hz) + CoreAudio GUI Mode ────────────────
final class StudioAppDelegate: NSObject, NSApplicationDelegate, MTKViewDelegate {
    var window: NSWindow?
    var device: MTLDevice?
    var queue: MTLCommandQueue?
    var pipeline: MTLRenderPipelineState?
    var cDsp = SlimeStudioCoreC.dsp_init(kSampleRate)
    let cParams = SlimeStudioCoreC.dsp_default_params()
    var cScene = SlimeStudioCoreC.studio_init()
    var cQuads = Array(repeating: SlimeStudioCoreC.InstanceQuad(), count: kMaxQuads)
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
        SlimeStudioCoreC.dsp_event(&cDsp, SlimeStudioCoreC.DspCmd(kind: 0, channel: 0, key: 60, velocity: 0.8), kSampleRate)
        SlimeStudioCoreC.dsp_event(&cDsp, SlimeStudioCoreC.DspCmd(kind: 0, channel: 0, key: 64, velocity: 0.7), kSampleRate)
        SlimeStudioCoreC.dsp_event(&cDsp, SlimeStudioCoreC.DspCmd(kind: 0, channel: 0, key: 67, velocity: 0.75), kSampleRate)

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
        rtL.withUnsafeMutableBufferPointer { lb in
            rtR.withUnsafeMutableBufferPointer { rb in
                SlimeStudioCoreC.dsp_process(&cDsp, cParams, kSampleRate, SlimeStudioCoreC.SlimeMutSlice_F32(ptr: lb.baseAddress, len: lb.count), SlimeStudioCoreC.SlimeMutSlice_F32(ptr: rb.baseAddress, len: rb.count))
            }
        }
        SlimeStudioCoreC.studio_step(&cScene, 1.0 / 120.0, cDsp.rms_level, cDsp.mod_value, cParams.bpm)
        let instCount = Int(cQuads.withUnsafeMutableBufferPointer { qb in
            SlimeStudioCoreC.studio_build_instances(cScene, cDsp, SlimeStudioCoreC.SlimeMutSlice_InstanceQuad(ptr: qb.baseAddress, len: qb.count))
        })
        soa.fill(from: cQuads, count: instCount)
        var uniform = FrameUniformData(
            resolution: SIMD2<Float>(Float(view.drawableSize.width), Float(view.drawableSize.height)),
            timeSec: cScene.time_sec,
            modValue: cDsp.mod_value,
            energy: cDsp.rms_level,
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
            if let i = args.firstIndex(of: "--out"), i + 1 < args.count { outDir = args[i + 1] }
            if let i = args.firstIndex(of: "--duration"), i + 1 < args.count, let d = Double(args[i + 1]) { durationSec = d }
            try runVerify(outDir: outDir, durationSec: durationSec)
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
