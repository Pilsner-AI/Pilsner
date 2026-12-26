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
        engine.link(it.resolve("pilsner-host-links").absolutePath, input)
      }
    }

    OnDestroy { engine.close() }
  }
}
