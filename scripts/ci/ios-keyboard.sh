#!/usr/bin/env bash
# Manual qualification, in a disposable macOS job.
set -euo pipefail
umask 077

die() { printf 'ios-keyboard: %s\n' "$*" >&2; exit 1; }
[[ $(uname -s) == Darwin ]] || die "Xcode and an iOS simulator are required"
[[ ${RUNNER_ENVIRONMENT:-} == github-hosted && ${GITHUB_ACTIONS:-} == true ]] ||
  die "Run on a disposable GitHub-hosted macOS runner"
[[ $# == 1 && $1 == /* ]] || die "Usage: $0 ABSOLUTE_EMPTY_EVIDENCE_DIRECTORY"
evidence=$1
: "${PILSNER_IOS_XCODE_VERSION:?Set the exact installed Xcode version}"
: "${PILSNER_IOS_RUNTIME_VERSION:?Set the exact installed iOS simulator version}"
expected_device=${PILSNER_IOS_DEVICE_TYPE:-com.apple.CoreSimulator.SimDeviceType.iPhone-16-Pro}
repo=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$evidence"
[[ -z $(ls -A "$evidence") ]] || die "Evidence directory must be empty"
scratch=$(mktemp -d "${RUNNER_TEMP:?}/pilsner-ios-keyboard.XXXXXXXX")
udid=
cleanup() {
  local status=$?
  trap - EXIT
  if [[ -n $udid ]]; then
    if [[ $status != 0 && -d "$evidence/keyboard" ]]; then
      xcrun simctl io "$udid" screenshot "$evidence/failure.png" >/dev/null 2>&1 || true
    fi
    if command -v agent-device >/dev/null && [[ -n ${AGENT_DEVICE_STATE_DIR:-} ]]; then
      agent-device daemon stop --clean >/dev/null 2>&1 || true
    fi
    xcrun simctl shutdown "$udid" >/dev/null 2>&1 || true
    xcrun simctl delete "$udid" >/dev/null 2>&1 || true
  fi
  rm -rf -- "$scratch"
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

cd "$repo"
node_expected=$(tr -d '[:space:]' <.node-version)
rust_expected=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
[[ $(node -p 'process.versions.node') == "$node_expected" ]] || die "Expected Node $node_expected"
[[ $(rustc --version | cut -d ' ' -f2) == "$rust_expected" ]] || die "Expected Rust $rust_expected"
[[ $(npm --version) == 11.21.3 ]] || die "Expected npm 11.21.3"
[[ $(xcodebuild -version | sed -n 's/^Xcode //p') == "$PILSNER_IOS_XCODE_VERSION" ]] ||
  die "Selected Xcode does not match $PILSNER_IOS_XCODE_VERSION"
[[ $(pod _1.16.2_ --version) == 1.16.2 ]] || die "Install CocoaPods 1.16.2"
[[ $(python3 -c 'import sys; print(sys.version_info >= (3, 11))') == True ]] ||
  die "Expected Python 3.11 or newer"

runtime=$(xcrun simctl list runtimes -j | python3 -c '
import json, sys
matches = [r["identifier"] for r in json.load(sys.stdin)["runtimes"]
           if r.get("isAvailable") and ".iOS-" in r["identifier"] and r["version"] == sys.argv[1]]
if len(matches) != 1:
    sys.exit("The pinned iOS runtime must already be installed")
print(matches[0])
' "$PILSNER_IOS_RUNTIME_VERSION")
xcrun simctl list devicetypes -j | python3 -c '
import json, sys
if not any(d["identifier"] == sys.argv[1] for d in json.load(sys.stdin)["devicetypes"]):
    sys.exit("The pinned iPhone type is not installed")
' "$expected_device"
{
  git rev-parse HEAD
  node --version
  npm --version
  rustc --version
  xcodebuild -version
  printf '%s\n%s\nCocoaPods 1.16.2\nagent-device 0.22.15\n' "$runtime" "$expected_device"
} >"$evidence/tools.txt"

export APP_VARIANT=development CI=1 EXPO_NO_TELEMETRY=1 COCOAPODS_DISABLE_STATS=true
unset EXPO_TOKEN EAS_BUILD EAS_BUILD_PROFILE FASTLANE_SESSION FASTLANE_USER
unset PILSNER_GOOGLE_SERVICES_FILE_PROD PILSNER_GOOGLE_SERVICES_FILE_DEBUG
unset PILSNER_GOOGLE_SERVICE_INFO_PLIST_PROD PILSNER_GOOGLE_SERVICE_INFO_PLIST_DEBUG
# Ignore inherited driver credentials, cloud endpoints, and device selection.
for name in ${!AGENT_DEVICE_@}; do unset "$name"; done
export AGENT_DEVICE_STATE_DIR="$scratch/agent-device-state" AGENT_DEVICE_NO_UPDATE_NOTIFIER=1
export AGENT_DEVICE_IOS_RUNNER_DERIVED_PATH="$scratch/agent-device-runner"
export CARGO_TARGET_DIR="$scratch/cargo" npm_config_cache="$scratch/npm-cache"
mkdir -p "$scratch/bin" "$scratch/source" "$AGENT_DEVICE_STATE_DIR"
# Only tracked source enters the native build; ignored local projects and signing files stay out.
git archive HEAD | tar -x -C "$scratch/source"
cargo build --locked -p pilsner-cli -p pilsner-terminal-worker -p pilsner-automation \
  >"$evidence/rust-build.log" 2>&1
npm install --prefix "$scratch/driver" --ignore-scripts --no-audit --no-fund --no-package-lock \
  --save-exact agent-device@0.22.15 >"$evidence/agent-device-install.log" 2>&1
pod_path=$(command -v pod)
cat >"$scratch/bin/pod" <<'POD'
#!/usr/bin/env bash
exec "$PILSNER_IOS_POD_PATH" _1.16.2_ "$@"
POD
chmod 700 "$scratch/bin/pod"
export PILSNER_IOS_POD_PATH="$pod_path"
export PATH="$scratch/bin:$scratch/driver/node_modules/.bin:$PATH"
agent-device --version >>"$evidence/tools.txt"
cd "$scratch/source/apps/workspace"
npm ci --no-audit --no-fund >"$evidence/npm-ci.log" 2>&1
npm run build:app-deps >"$evidence/app-dependencies.log" 2>&1
cd packages/app
export NODE_BINARY
NODE_BINARY=$(command -v node)
# Bundle JS into the simulator binary so the journey needs no Metro or developer client.
node ../../node_modules/expo/bin/cli prebuild --platform ios --no-install \
  >"$evidence/expo-prebuild.log" 2>&1
(cd ios && pod install) >"$evidence/pods.log" 2>&1
shopt -s nullglob
workspaces=(ios/*.xcworkspace)
projects=(ios/*.xcodeproj)
[[ ${#workspaces[@]} == 1 && ${#projects[@]} == 1 ]] || die "Unexpected Xcode projects"
scheme=$(basename "${projects[0]}" .xcodeproj)
derived="$scratch/derived"
xcodebuild -workspace "${workspaces[0]}" -scheme "$scheme" -configuration Release \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath "$derived" CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO \
  DEVELOPMENT_TEAM= build >"$evidence/xcodebuild.log" 2>&1
apps=("$derived"/Build/Products/Release-iphonesimulator/*.app)
[[ ${#apps[@]} == 1 ]] || die "Expected one simulator app"
app=${apps[0]}
bundle=$(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' "$app/Info.plist")
[[ $bundle == app.pilsner.mobile.debug && -f "$app/main.jsbundle" ]] ||
  die "Expected a bundled development-identity simulator app"
printf '%s\n' "$bundle" >>"$evidence/tools.txt"

# This preference is only applied to the ephemeral hosted runner user.
defaults write com.apple.iphonesimulator ConnectHardwareKeyboard -bool NO
udid=$(xcrun simctl create "Pilsner Keyboard $(basename "$scratch")" "$expected_device" "$runtime")
[[ $udid =~ ^[A-Fa-f0-9-]{36}$ ]] || die "Simulator creation did not return a UDID"
xcrun simctl boot "$udid"
xcrun simctl bootstatus "$udid" -b >"$evidence/simulator-boot.log" 2>&1
xcrun simctl spawn "$udid" defaults write -g AppleLanguages -array en
xcrun simctl install "$udid" "$app"
# Record SpringBoard before the fixture connects. No account or host data exists yet.
for appearance in light dark; do
  xcrun simctl ui "$udid" appearance "$appearance"
  sleep 2
  xcrun simctl io "$udid" screenshot "$evidence/home-$appearance.png"
done
xcrun simctl ui "$udid" appearance light
export PILSNER_COMPOSER_KEYBOARD_UDID="$udid"
export PILSNER_COMPOSER_KEYBOARD_SESSION="pilsner-ios-keyboard-$(basename "$scratch")"
export PILSNER_COMPOSER_KEYBOARD_ARTIFACTS_DIR="$evidence/keyboard"
python3 -B "$repo/scripts/ci/ios-keyboard-fixture.py" "$CARGO_TARGET_DIR/debug/pilsner" "$scratch" -- \
  node "$repo/scripts/ci/ios-keyboard-register.mjs" 2>&1 | tee "$evidence/journey.log"
[[ $(awk '/^PASS (chat|workspace-draft|new-workspace)-(commands|files|files-grown)/ { n++ } END { print n+0 }' "$evidence/journey.log") == 45 ]] ||
  die "The composer journey did not report all 45 expected assertions"
printf 'PASS: REL-001 iOS simulator composer journey completed\n'
