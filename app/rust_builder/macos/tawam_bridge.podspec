#
# To learn more about a Podspec see http://guides.cocoapods.org/syntax/podspec.html.
# Run `pod lib lint tawam_bridge.podspec` to validate before publishing.
#
Pod::Spec.new do |s|
  s.name             = 'tawam_bridge'
  s.version          = '0.0.1'
  s.summary          = 'Builds the Tawam Rust library for macOS.'
  s.description      = <<-DESC
Static library linked into the Runner. Dart uses flutter_rust_bridge against
the archive; the window is a client of tawamd over the private Unix socket.
                       DESC
  s.homepage         = 'https://github.com/tawam-app/tawam'
  s.license          = { :type => 'GPL-3.0-or-later' }
  s.author           = { 'Tawam' => 'tawam@localhost' }
  s.source           = { :path => '.' }
  s.source_files     = 'Classes/**/*'
  s.dependency 'FlutterMacOS'
  # SMAppService, the embedded login agent, is macOS 13.
  s.platform = :osx, '13.0'
  s.swift_version = '5.0'
  s.static_framework = true
  # What the archive links against (`--print native-static-libs`): a static
  # library doesn't carry these, so the Runner must.
  s.frameworks = 'AppKit', 'CoreAudio', 'CoreFoundation', 'CoreLocation',
                 'Foundation', 'IOKit', 'Security', 'SystemConfiguration',
                 'UserNotifications'
  s.libraries = 'iconv'

  s.script_phase = {
    :name => 'Build Rust library',
    :script => 'sh "$PODS_TARGET_SRCROOT/../cargokit/build_pod.sh" ../../rust tawam_bridge',
    :execution_position => :before_compile,
    :input_files => ['${BUILT_PRODUCTS_DIR}/cargokit_phony'],
    :output_files => ["${PODS_CONFIGURATION_BUILD_DIR}/tawam_bridge/libtawam_bridge.a"],
  }

  # force_load: Dart FFI looks symbols up at runtime, so the linker must keep
  # every object. Cargokit writes the archive under
  # PODS_CONFIGURATION_BUILD_DIR/tawam_bridge.
  s.pod_target_xcconfig = {
    'DEFINES_MODULE' => 'YES',
  }
  s.user_target_xcconfig = {
    'OTHER_LDFLAGS' => '$(inherited) -force_load ${PODS_CONFIGURATION_BUILD_DIR}/tawam_bridge/libtawam_bridge.a',
    # force_load alone isn't enough in a release build: only Dart names the frb_*
    # functions, at runtime, so the linker would drop them as dead code (and the
    # window stays black): the Runner project sets DEAD_CODE_STRIPPING = NO, which a
    # setting here can't override. A full strip would hide them from dlsym.
    'STRIP_STYLE' => 'non-global',
  }
end
