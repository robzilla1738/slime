import Foundation
import Metal

struct ProbeError: Error, CustomStringConvertible {
    let description: String
    init(_ message: String) { description = message }
}

struct Manifest: Decodable {
    struct Entry: Decodable {
        let source_name: String
        let shader_name: String
        let stage: String
    }
    let entry_points: [Entry]

    func entry(_ source: String, stage: String) throws -> String {
        let matches = entry_points.filter { $0.source_name == source && $0.stage == stage }
        guard matches.count == 1 else { throw ProbeError("Expected one entry for \(source)") }
        return matches[0].shader_name
    }

    struct Resource: Decodable {
        let name: String
        let group: Int
        let binding: Int
        let kind: String
        let entries: [String]
    }
    let resources: [Resource]
}

func probe(_ directory: String) throws {
    let dir = URL(fileURLWithPath: directory)
    let source = try String(contentsOf: dir.appendingPathComponent("typed.msl"), encoding: .utf8)
    let data = try Data(contentsOf: dir.appendingPathComponent("typed.manifest.json"))
    let manifest = try JSONDecoder().decode(Manifest.self, from: data)
    guard let device = MTLCreateSystemDefaultDevice(),
          let queue = device.makeCommandQueue(),
          let commands = queue.makeCommandBuffer() else {
        throw ProbeError("Metal device or command queue unavailable")
    }
    let library = try device.makeLibrary(source: source, options: nil)
    let descriptor = MTLRenderPipelineDescriptor()
    let vertexName = try manifest.entry("cover", stage: "vertex")
    let fragmentName = try manifest.entry("readback", stage: "fragment")
    descriptor.vertexFunction = library.makeFunction(name: vertexName)
    descriptor.fragmentFunction = library.makeFunction(name: fragmentName)
    descriptor.colorAttachments[0].pixelFormat = .rgba8Unorm
    let pipeline = try device.makeRenderPipelineState(descriptor: descriptor)
    func texture(_ format: MTLPixelFormat, _ usage: MTLTextureUsage) throws -> MTLTexture {
        let spec = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: format, width: 2, height: 1, mipmapped: false)
        spec.storageMode = format == .depth32Float ? .private : .shared
        spec.usage = usage
        guard let result = device.makeTexture(descriptor: spec) else {
            throw ProbeError("Texture creation failed for \(format)")
        }
        return result
    }
    let image = try texture(.rgba8Unorm, .shaderRead)
    let pixels: [UInt8] = [64, 96, 0, 127, 192, 224, 0, 255]
    let both = MTLRegionMake2D(0, 0, 2, 1)
    image.replace(region: both, mipmapLevel: 0, withBytes: pixels, bytesPerRow: 8)
    let depth = try texture(.depth32Float, [.shaderRead, .renderTarget])
    let clear = MTLRenderPassDescriptor()
    clear.depthAttachment.texture = depth
    clear.depthAttachment.loadAction = .clear
    clear.depthAttachment.storeAction = .store
    clear.depthAttachment.clearDepth = 0.5
    guard let depthPass = commands.makeRenderCommandEncoder(descriptor: clear) else {
        throw ProbeError("Cannot encode the depth clear")
    }
    depthPass.endEncoding()
    let output = try texture(.rgba8Unorm, .renderTarget)
    let pass = MTLRenderPassDescriptor()
    pass.colorAttachments[0].texture = output
    pass.colorAttachments[0].loadAction = .clear
    pass.colorAttachments[0].storeAction = .store
    guard let draw = commands.makeRenderCommandEncoder(descriptor: pass) else {
        throw ProbeError("Cannot encode the readback pass")
    }
    draw.setRenderPipelineState(pipeline)
    // Metal flattens groups independently for each resource namespace.
    let ordered = manifest.resources.sorted { ($0.group, $0.binding) < ($1.group, $1.binding) }
    var ti = 0, si = 0
    for r in ordered {
        guard r.entries == [fragmentName] else { throw ProbeError("Unexpected use of \(r.name)") }
        switch (r.name, r.kind) {
        case ("image", "texture2d<float>"), ("depth", "depth_texture2d"):
            draw.setFragmentTexture(r.name == "image" ? image : depth, index: ti)
            ti += 1
        case ("nearest", "sampler"), ("compare_depth", "comparison_sampler"):
            let desc = MTLSamplerDescriptor()
            if r.kind == "comparison_sampler" { desc.compareFunction = .lessEqual }
            guard let sampler = device.makeSamplerState(descriptor: desc) else {
                throw ProbeError("Cannot create \(r.name)")
            }
            draw.setFragmentSamplerState(sampler, index: si)
            si += 1
        default: throw ProbeError("Unexpected resource \(r.name) of type \(r.kind)")
        }
    }
    guard ti == 2 && si == 2 else { throw ProbeError("Incomplete binding manifest") }
    draw.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
    draw.endEncoding()
    commands.commit()
    commands.waitUntilCompleted()
    guard commands.status == .completed else {
        throw ProbeError("Metal execution failed \(String(describing: commands.error))")
    }
    var actual = [UInt8](repeating: 0, count: 8)
    output.getBytes(&actual, bytesPerRow: 8, from: both, mipmapLevel: 0)
    guard actual == [64, 224, 255, 127, 192, 224, 0, 255] else {
        throw ProbeError("Unexpected RGBA readback \(actual)")
    }
    print("\(device.name) returned \(actual)")
}

do {
    guard CommandLine.arguments.count == 2 else { throw ProbeError("Expected shader directory") }
    try probe(CommandLine.arguments[1])
} catch {
    print(error)
    exit(1)
}
