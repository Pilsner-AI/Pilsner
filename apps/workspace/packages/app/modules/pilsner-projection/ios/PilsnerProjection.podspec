Pod::Spec.new do |s|
  s.name             = 'PilsnerProjection'
  s.version          = '0.1.0'
  s.summary          = 'Shared Rust projection engine for Pilsner'
  s.license          = 'Apache-2.0'
  s.author           = 'Pilsner'
  s.homepage         = 'https://pilsner.app'
  s.platforms        = { :ios => '15.1' }
  s.swift_version    = '5.4'
  s.source           = { :path => '.' }
  s.static_framework = true
  s.source_files     = 'PilsnerProjectionModule.swift'
  s.dependency 'ExpoModulesCore'

  if File.file?(File.join(__dir__, 'PilsnerClientEngine.xcframework', 'Info.plist'))
    s.vendored_frameworks = 'PilsnerClientEngine.xcframework'
    s.pod_target_xcconfig = {
      'SWIFT_ACTIVE_COMPILATION_CONDITIONS' => '$(inherited) PILSNER_NATIVE_ENGINE'
    }
  end
end
