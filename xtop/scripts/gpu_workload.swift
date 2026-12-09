// Bounded, explicit Metal workload for verifying the GPU collector on macOS.
// swiftc scripts/gpu_workload.swift -o target/gpu-workload
// cargo run --example sample_live -- 20 (in another terminal)
// ./target/gpu-workload
import Foundation
import Metal

guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else {
    fatalError("Metal device unavailable")
}
let source = """
#include <metal_stdlib>
using namespace metal;
kernel void exercise(device float *result [[buffer(0)]], uint id [[thread_position_in_grid]]) {
    float value = float(id) * 0.001f;
    for (uint i = 0; i < 2048; ++i) { value = sin(value) + cos(value * 0.17f); }
    result[id] = value;
}
"""
let library = try device.makeLibrary(source: source, options: nil)
let pipeline = try device.makeComputePipelineState(function: library.makeFunction(name: "exercise")!)
let count = 1024 * 1024
let buffer = device.makeBuffer(length: count * MemoryLayout<Float>.size, options: .storageModeShared)!
let end = Date().addingTimeInterval(4)
var commands = 0
while Date() < end {
    let command = queue.makeCommandBuffer()!
    let encoder = command.makeComputeCommandEncoder()!
    encoder.setComputePipelineState(pipeline)
    encoder.setBuffer(buffer, offset: 0, index: 0)
    encoder.dispatchThreads(MTLSize(width: count, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: min(256, pipeline.maxTotalThreadsPerThreadgroup), height: 1, depth: 1))
    encoder.endEncoding()
    command.commit()
    command.waitUntilCompleted()
    if command.status == .error { fatalError(command.error?.localizedDescription ?? "GPU command failed") }
    commands += 1
}
print("Completed \(commands) Metal workloads on \(device.name)")
