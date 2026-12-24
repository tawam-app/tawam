#
# To learn more about a Podspec see http://guides.cocoapods.org/syntax/podspec.html.
# Run `pod lib lint tawam_bridge.podspec` to validate before publishing.
#
Pod::Spec.new do |s|
  s.name             = 'tawam_bridge'
  s.version          = '0.0.1'
  s.summary          = 'Builds the Tawam Rust library for iOS.'
  s.description      = <<-DESC
Static library linked into the Runner. The C ABI in tawam_ios.h is what Swift
calls; Dart uses flutter_rust_bridge against the same archive.
                       DESC
  s.homepage         = 'https://github.com/tawam-app/tawam'
  s.license          = { :type => 'GPL-3.0-or-later' }
  s.author           = { 'Tawam' => 'tawam@localhost' }
  s.source           = { :path => '.' }
  s.source_files     = 'Classes/**/*'
  s.dependency 'Flutter'
  s.platform = :ios, '15.0'
  s.swift_version = '5.0'
  s.static_framework = true

  s.script_phase = {
    :name => 'Build Rust library',
    :script => 'sh "$PODS_TARGET_SRCROOT/../cargokit/build_pod.sh" ../../rust tawam_bridge',
    :execution_position => :before_compile,
    :input_files => ['${BUILT_PRODUCTS_DIR}/cargokit_phony'],
    :output_files => ["${PODS_CONFIGURATION_BUILD_DIR}/tawam_bridge/libtawam_bridge.a"],
  }

  # force_load: Dart FFI and the C ABI look symbols up at runtime, so the
  # linker must keep every object, including tawam_ios_* .
  # Cargokit writes the archive under PODS_CONFIGURATION_BUILD_DIR/tawam_bridge.
  s.pod_target_xcconfig = {
    'DEFINES_MODULE' => 'YES',
    'EXCLUDED_ARCHS[sdk=iphonesimulator*]' => 'i386',
  }
  s.user_target_xcconfig = {
    'OTHER_LDFLAGS' => '$(inherited) -force_load ${PODS_CONFIGURATION_BUILD_DIR}/tawam_bridge/libtawam_bridge.a',
    # force_load alone isn't enough in a release build: only Dart names the frb_*
    # functions, at runtime, so the linker would drop them as dead code (and the
    # window stays black), and a full strip would hide them from dlsym.
    'DEAD_CODE_STRIPPING' => 'NO',
    'STRIP_STYLE' => 'non-global',
  }
end
