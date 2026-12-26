package app.pilsner.projection

internal class NativeProjection {
  private val available = try {
    System.loadLibrary("pilsner_mobile_jni")
    nativeVersion() == 1
  } catch (_: UnsatisfiedLinkError) {
    false
  }
  private var handle = 0
  private var closed = false

  fun version(): Int = if (available) 1 else 0

  fun link(directory: String, input: ByteArray): ByteArray? =
    if (available) nativeLink(directory.toByteArray(Charsets.UTF_8), input) else null

  @Synchronized
  fun project(operation: Int, input: ByteArray): ByteArray? {
    if (!available || closed) return null
    if (handle == 0) handle = nativeCreate()
    return if (handle == 0) null else nativeProject(handle, operation, input)
  }

  @Synchronized
  fun close() {
    closed = true
    if (handle != 0) {
      nativeDestroy(handle)
      handle = 0
    }
  }

  private external fun nativeVersion(): Int
  private external fun nativeLink(directory: ByteArray, input: ByteArray): ByteArray?
  private external fun nativeCreate(): Int
  private external fun nativeDestroy(handle: Int)
  private external fun nativeProject(handle: Int, operation: Int, input: ByteArray): ByteArray?
}
