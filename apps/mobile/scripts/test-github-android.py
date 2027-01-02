import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("profile", Path(__file__).with_name("prepare-github-android.py"))
profile = importlib.util.module_from_spec(spec)
spec.loader.exec_module(profile)

GRADLE = """android {
    applicationId 'app.pilsner.mobile.github'
    buildTypes {
        debug {
            signingConfig signingConfigs.debug
        }
        release {
            // Template default:
            signingConfig signingConfigs.debug
        }
    }
}
"""
MANIFEST = """<manifest xmlns:android="http://schemas.android.com/apk/res/android">
  <application android:allowBackup="false"><activity><intent-filter>
    <data android:scheme="pilsner-github"/>
    <data android:scheme="exp+pilsner"/>
  </intent-filter></activity></application>
</manifest>
"""

class ProfileTest(unittest.TestCase):
    def test_signed_channel_identity_is_different_and_release_has_no_debug_key(self):
        gradle, manifest = profile.transform(GRADLE, MANIFEST)
        self.assertEqual(gradle.count("signingConfig signingConfigs.debug"), 1)
        self.assertIn('android:scheme="exp+pilsner-github"', manifest)
        self.assertNotIn('android:scheme="exp+pilsner"', manifest)

    def test_refuses_play_package_or_drift(self):
        cases = [
            (GRADLE.replace("app.pilsner.mobile.github", "app.pilsner.mobile"), MANIFEST),
            (GRADLE.replace("signingConfig signingConfigs.debug", ""), MANIFEST),
            (GRADLE, MANIFEST.replace("pilsner-github", "pilsner")),
            (GRADLE, MANIFEST.replace('allowBackup="false"', 'allowBackup="true"')),
        ]
        for gradle, manifest in cases:
            with self.subTest(gradle=gradle, manifest=manifest), self.assertRaises(ValueError):
                profile.transform(gradle, manifest)

if __name__ == "__main__":
    unittest.main()
