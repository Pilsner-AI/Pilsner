package app.pilsner.projection

import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition

class PilsnerProjectionModule : Module() {
  private val engine = NativeProjection()

  override fun definition() = ModuleDefinition {
    Name("PilsnerProjection")

    Function("abiVersion") { engine.version() }
    Function("workspace") { input: ByteArray -> engine.project(2, input) }
    AsyncFunction("timeline") { input: ByteArray -> engine.project(1, input) }
    AsyncFunction("link") { input: ByteArray ->
      appContext.reactContext?.noBackupFilesDir?.let {
        // Android aliases /data/user/0 to /data/data. Only resolve the OS-owned
        // parent; Rust rejects links at the registry and SQLite file themselves.
        engine.link(it.canonicalFile.resolve("pilsner-host-links").absolutePath, input)
      }
    }

    OnDestroy { engine.close() }
  }
}
