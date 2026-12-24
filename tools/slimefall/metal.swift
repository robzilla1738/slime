import Foundation
import Metal

struct ProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ message: String) { description = message }
}

struct Column: Decodable {
    let column_name: String
    let location: Int
    let format: String
    let stride_bytes: Int
}

struct Probe: Decodable {
    let source: String
    var expected: UInt32?
    var vertex: String?
    var fragment: String?
    var columns: [Column]?
}

func finish(_ commands: MTLCommandBuffer) throws {
    commands.commit()
    commands.waitUntilCompleted()
    if let error = commands.error { throw error }
    guard commands.status == .completed else { throw ProbeError("GPU commands did not complete") }
}

func compute(_ library: MTLLibrary, _ commands: MTLCommandBuffer, kernel: String, expected: UInt32) throws -> String {
    let device = library.device
    guard let function = library.makeFunction(name: kernel) else {
        throw ProbeError("Missing compute function \(kernel)")
    }
    let pipeline = try device.makeComputePipelineState(function: function)
    let bytes = MemoryLayout<UInt32>.stride
    guard let output = device.makeBuffer(length: bytes, options: .storageModeShared),
          let encoder = commands.makeComputeCommandEncoder() else {
        throw ProbeError("Cannot allocate output buffer or compute encoder")
    }
    output.contents().storeBytes(of: ~expected, as: UInt32.self)
    encoder.setComputePipelineState(pipeline)
    encoder.setBuffer(output, offset: 0, index: 0)
    // Naga emits a byte count for each runtime-sized array at buffer 30.
    var size = UInt32(bytes)
    encoder.setBytes(&size, length: bytes, index: 30)
    let one = MTLSize(width: 1, height: 1, depth: 1)
    encoder.dispatchThreadgroups(one, threadsPerThreadgroup: one)
    encoder.endEncoding()
    try finish(commands)
    let actual = output.contents().load(as: UInt32.self)
    guard actual == expected else { throw ProbeError("\(kernel) expected \(expected), read \(actual)") }
    return "\(kernel) = \(actual)"
}

func render(_ library: MTLLibrary, _ commands: MTLCommandBuffer, _ probe: Probe) throws -> String {
    guard let vertex = probe.vertex, let fragment = probe.fragment, let columns = probe.columns,
          let vs = library.makeFunction(name: vertex), let fs = library.makeFunction(name: fragment) else {
        throw ProbeError("Missing render stages or vertex manifest")
    }
    let device = library.device
    let descriptor = MTLRenderPipelineDescriptor()
    descriptor.vertexFunction = vs
    descriptor.fragmentFunction = fs
    descriptor.colorAttachments[0].pixelFormat = .rgba8Unorm
    let formats: [String: MTLVertexFormat] = ["float32": .float, "float32x2": .float2, "float32x4": .float4]
    let data: [String: [Float]] = [
        "bounds": [-0.5, -0.5, 0.5, 0.5], "tint": [0, 1, 0, 1],
        "pos": [0, 0], "life": [1], "size": [0.5], "color": [1, 0, 0, 1],
    ]
    let layout = MTLVertexDescriptor()
    var buffers: [Int: [Float]] = [:]
    for column in columns {
        // Slot zero belongs to the camera. Each active instance column gets
        // its own slot, with a location and a stride from Slime's manifest.
        let location = column.location
        let slot = location + 1
        guard (0..<30).contains(location), buffers[slot] == nil,
              let format = formats[column.format], let values = data[column.column_name],
              values.count * MemoryLayout<Float>.stride == column.stride_bytes else {
            throw ProbeError("Unexpected vertex column \(column.column_name)")
        }
        layout.attributes[location].format = format
        layout.attributes[location].bufferIndex = slot
        layout.layouts[slot].stride = column.stride_bytes
        layout.layouts[slot].stepFunction = .perInstance
        buffers[slot] = values
    }
    descriptor.vertexDescriptor = layout
    let pipeline = try device.makeRenderPipelineState(descriptor: descriptor)
    let texture = MTLTextureDescriptor.texture2DDescriptor(
        pixelFormat: .rgba8Unorm, width: 32, height: 32, mipmapped: false)
    texture.usage = .renderTarget
    texture.storageMode = .shared
    guard let target = device.makeTexture(descriptor: texture) else {
        throw ProbeError("Cannot allocate shared render target")
    }
    let pass = MTLRenderPassDescriptor()
    pass.colorAttachments[0].texture = target
    pass.colorAttachments[0].loadAction = .clear
    pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 0)
    pass.colorAttachments[0].storeAction = .store
    guard let encoder = commands.makeRenderCommandEncoder(descriptor: pass) else {
        throw ProbeError("Cannot create render encoder")
    }
    encoder.setRenderPipelineState(pipeline)
    for (slot, values) in buffers {
        encoder.setVertexBytes(values, length: values.count * MemoryLayout<Float>.stride, index: slot)
    }
    let glow = vertex == "glow_vert"
    if glow {
        // Identity view-projection matrix followed by padded time.
        let camera: [Float] = [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1, 0,0,0,0]
        encoder.setVertexBytes(camera, length: camera.count * MemoryLayout<Float>.stride, index: 0)
    }
    encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4, instanceCount: 1)
    encoder.endEncoding()
    try finish(commands)
    func pixel(_ x: Int, _ y: Int) -> [UInt8] {
        var rgba = [UInt8](repeating: 0, count: 4)
        target.getBytes(&rgba, bytesPerRow: 4, from: MTLRegionMake2D(x, y, 1, 1), mipmapLevel: 0)
        return rgba
    }
    let center = pixel(16, 16), edge = pixel(8, 8), outside = pixel(0, 0)
    let clear: [UInt8] = [0, 0, 0, 0]
    let color: [UInt8] = glow ? [255, 0, 0, 255] : [0, 255, 0, 255]
    guard center == color, edge == (glow ? clear : color), outside == clear else {
        throw ProbeError("Unexpected center \(center), edge \(edge), outside \(outside)")
    }
    return "\(vertex) + \(fragment) center \(center), edge \(edge), outside \(outside)"
}

func run() throws {
    let args = CommandLine.arguments
    let probes: [Probe]
    let kernel: String
    if args.count == 2 {
        // Preserve the single-file range probe invoked by slime-lower.
        probes = [Probe(source: args[1], expected: 10)]
        kernel = "sum_range"
    } else if args.count == 3 && args[1] == "--suite" {
        let json = try Data(contentsOf: URL(fileURLWithPath: args[2]))
        probes = try JSONDecoder().decode([Probe].self, from: json)
        kernel = "on_gpu"
    } else {
        throw ProbeError("Usage: swift metal.swift range.msl | --suite cases.json")
    }
    guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else {
        throw ProbeError("No Metal device or command queue available")
    }
    print("Metal device: \(device.name)")
    let options = MTLCompileOptions()
    options.languageVersion = .version2_1
    for probe in probes {
        let name = URL(fileURLWithPath: probe.source).lastPathComponent
        do {
            let source = try String(contentsOfFile: probe.source, encoding: .utf8)
            let library = try device.makeLibrary(source: source, options: options)
            guard let commands = queue.makeCommandBuffer() else {
                throw ProbeError("Cannot create command buffer")
            }
            let result: String
            if let expected = probe.expected {
                result = try compute(library, commands, kernel: kernel, expected: expected)
            } else {
                result = try render(library, commands, probe)
            }
            print("\(name): \(result)")
        } catch {
            throw ProbeError("\(name): \(error)")
        }
    }
}

do {
    try run()
} catch {
    FileHandle.standardError.write(Data("Metal probe failed: \(error)\n".utf8))
    exit(1)
}
