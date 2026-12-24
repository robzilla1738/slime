import Foundation
import Metal
guard let device = MTLCreateSystemDefaultDevice() else { fatalError("No Metal device") }
let code = try String(contentsOfFile: CommandLine.arguments[1], encoding: .utf8)
let library = try device.makeLibrary(source: code, options: nil)
let pipeline = try device.makeComputePipelineState(function: library.makeFunction(name: "sum_range")!)
let values = device.makeBuffer(length: 4, options: .storageModeShared)!
values.contents().storeBytes(of: UInt32.max, as: UInt32.self)
let queue = device.makeCommandQueue()!
let commands = queue.makeCommandBuffer()!
let encoder = commands.makeComputeCommandEncoder()!
encoder.setComputePipelineState(pipeline)
encoder.setBuffer(values, offset: 0, index: 0)
var size = UInt32(4)
encoder.setBytes(&size, length: 4, index: 30)
let one = MTLSize(width: 1, height: 1, depth: 1)
encoder.dispatchThreadgroups(one, threadsPerThreadgroup: one)
encoder.endEncoding()
commands.commit()
commands.waitUntilCompleted()
if let error = commands.error { throw error }
let result = values.contents().load(as: UInt32.self)
print(device.name, "sum =", result)
precondition(result == 10)
