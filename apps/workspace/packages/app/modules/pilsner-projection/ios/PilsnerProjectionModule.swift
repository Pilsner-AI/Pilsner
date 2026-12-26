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

  #if PILSNER_NATIVE_ENGINE
  func link(_ input: Data) -> Data? {
    guard (1...Int(PILSNER_LINK_MAX_INPUT)).contains(input.count) else { return nil }
    let manager = FileManager.default
    guard let support = try? manager.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                         appropriateFor: nil, create: true) else { return nil }
    var folder = support.appendingPathComponent("PilsnerDevice", isDirectory: true)
    do {
      try manager.createDirectory(at: folder, withIntermediateDirectories: true,
                                  attributes: [.protectionKey: FileProtectionType.complete])
      var options = URLResourceValues()
      options.isExcludedFromBackup = true
      try folder.setResourceValues(options)
    } catch {
      return nil
    }
    let path = Data(folder.resolvingSymlinksInPath().appendingPathComponent("links").path.utf8)
    let capacity = Int(PILSNER_LINK_MAX_OUTPUT)
    var output = Data(count: capacity)
    let count = path.withUnsafeBytes { directory in
      input.withUnsafeBytes { request in
        output.withUnsafeMutableBytes { result in
          pilsner_mobile_link(directory.bindMemory(to: UInt8.self).baseAddress, path.count,
                              request.bindMemory(to: UInt8.self).baseAddress, input.count,
                              result.bindMemory(to: UInt8.self).baseAddress, capacity)
        }
      }
    }
    guard (1...capacity).contains(count) else { return nil }
    output.count = count
    return output
  }
  #endif

  deinit { close() }
}

public final class PilsnerProjectionModule: Module {
  private let engine = ProjectionEngine()

  public func definition() -> ModuleDefinition {
    Name("PilsnerProjection")

    Function("abiVersion") { self.engine.version() }
    Function("workspace") { (input: Data) -> Data? in self.engine.project(2, input) }
    AsyncFunction("timeline") { (input: Data) -> Data? in self.engine.project(1, input) }
    #if PILSNER_NATIVE_ENGINE
    AsyncFunction("link") { (input: Data) -> Data? in self.engine.link(input) }
    #endif

    OnDestroy { self.engine.close() }
  }
}
