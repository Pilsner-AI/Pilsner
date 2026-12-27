# Xcode editor target qualification

The Pilsner Xcode editor target was qualified at the source and runtime
contract level on 2026-12-27 in an isolated desktop test slot.

`registry.test.ts`, `runtime.test.ts`, and `runtime.posix.test.ts` passed all
34 tests. The suite covers Xcode application discovery, `.xcworkspace` before
`.xcodeproj` precedence, Swift `Package.swift` fallback, preferred project
selection, file argument forwarding, missing-document refusal and the macOS
`open -a` launch command. Existing packaged editor-target evidence covers the
full 21-target registry and authorization boundary.

The test uses a fake macOS runtime and does not claim a launch on an installed
Mac. Native macOS platform qualification remains a separate release item.
