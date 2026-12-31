const fs = require("node:fs/promises");
const path = require("node:path");
const { AndroidConfig, withAndroidManifest, withDangerousMod } = require("expo/config-plugins");

const FULL_BACKUP = "pilsner_full_backup_rules";
const DATA_EXTRACTION = "pilsner_data_extraction_rules";
const DOMAINS = [
  "root", "file", "database", "sharedpref", "external",
  "device_root", "device_file", "device_database", "device_sharedpref",
];

function exclusions(indent) {
  return DOMAINS.map((domain) => `${indent}<exclude domain="${domain}" path="." />`).join("\n");
}

function withAndroidBackupExclusions(config) {
  config = withAndroidManifest(config, (modConfig) => {
    const application = AndroidConfig.Manifest.getMainApplicationOrThrow(modConfig.modResults);
    application.$["android:fullBackupContent"] = `@xml/${FULL_BACKUP}`;
    application.$["android:dataExtractionRules"] = `@xml/${DATA_EXTRACTION}`;
    return modConfig;
  });

  // Some Android 12+ devices still transfer app data when allowBackup is false.
  return withDangerousMod(config, ["android", async (modConfig) => {
    const dir = path.join(modConfig.modRequest.platformProjectRoot, "app/src/main/res/xml");
    await fs.mkdir(dir, { recursive: true });
    await fs.writeFile(path.join(dir, `${FULL_BACKUP}.xml`), `<?xml version="1.0" encoding="utf-8"?>
<full-backup-content>
${exclusions("    ")}
</full-backup-content>
`);
    await fs.writeFile(path.join(dir, `${DATA_EXTRACTION}.xml`), `<?xml version="1.0" encoding="utf-8"?>
<data-extraction-rules>
    <cloud-backup>
${exclusions("        ")}
    </cloud-backup>
    <device-transfer>
${exclusions("        ")}
    </device-transfer>
</data-extraction-rules>
`);
    return modConfig;
  }]);
}

module.exports = withAndroidBackupExclusions;
