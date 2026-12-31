package app.pilsner.push

import android.annotation.SuppressLint
import android.content.Context
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition

class AndroidPushModule : Module() {
  override fun definition() = ModuleDefinition {
    Name("PilsnerAndroidPush")

    Function("hasFirebaseConfiguration") {
      appContext.reactContext?.applicationContext?.let(::hasFirebaseConfiguration)
    }
  }

  // These resources are generated in the app package, not in this library.
  @SuppressLint("DiscouragedApi")
  private fun hasFirebaseConfiguration(context: Context): Boolean {
    val resources = context.resources
    return listOf("google_app_id", "gcm_defaultSenderId", "google_api_key").all { name ->
      val id = resources.getIdentifier(name, "string", context.packageName)
      id != 0 && resources.getString(id).isNotBlank()
    }
  }
}
