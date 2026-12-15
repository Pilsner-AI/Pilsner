import ExpoModulesCore
import Foundation

#if PILSNER_NATIVE_ENGINE
import PilsnerClientEngine
#endif

private final class ProjectionEngine {
  #if PILSNER_NATIVE_ENGINE
  private let lock = NSLock()
  private var handle: UInt32 = 0
  private var closed = false
  #endif

  func version() -> Int {
    #if PILSNER_NATIVE_ENGINE
    return Int(pilsner_mobile_abi_version())
    #else
    return 0
    #endif
  }

  func project(_ operation: UInt32, _ input: Data) -> Data? {
    #if PILSNER_NATIVE_ENGINE
    guard version() == 1, (1...Int(PILSNER_MOBILE_MAX_BYTES)).contains(input.count) else {
      return nil
    }
    lock.lock()
    defer { lock.unlock() }
    guard !closed else { return nil }
    if handle == 0 { handle = pilsner_mobile_create() }
    guard handle != 0 else { return nil }

    let size = input.withUnsafeBytes { bytes in
      pilsner_mobile_process(handle, operation,
                             bytes.bindMemory(to: UInt8.self).baseAddress, input.count)
    }
    guard (1...Int(PILSNER_MOBILE_MAX_BYTES)).contains(size) else { return nil }
    var output = Data(count: size)
    let copied = output.withUnsafeMutableBytes { bytes in
      pilsner_mobile_take_result(handle, bytes.bindMemory(to: UInt8.self).baseAddress, size)
    }
    return copied == size ? output : nil
    #else
    return nil
    #endif
  }

  func close() {
    #if PILSNER_NATIVE_ENGINE
    lock.lock()
    defer { lock.unlock() }
    closed = true
    if handle != 0 {
      pilsner_mobile_destroy(handle)
      handle = 0
    }
    #endif
  }

  deinit { close() }
}

public final class PilsnerProjectionModule: Module {
  private let engine = ProjectionEngine()

  public func definition() -> ModuleDefinition {
    Name("PilsnerProjection")

    Function("abiVersion") { self.engine.version() }
    Function("workspace") { (input: Data) -> Data? in self.engine.project(2, input) }
    AsyncFunction("timeline") { (input: Data) -> Data? in self.engine.project(1, input) }

    OnDestroy { self.engine.close() }
  }
}
