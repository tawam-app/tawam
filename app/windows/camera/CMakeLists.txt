# The Tawam camera: a DirectShow camera that browsers and video call apps
# find, which the camera window sends the phone's camera to
# (runner/mirror.cpp). It's Softcam (MIT, github.com/tshino/softcam) under
# Tawam's name and class ID, so it sits beside other Softcam cameras.
# Windows finds it once registered, as an administrator:
#   regsvr32 tawam_camera.dll
cmake_minimum_required(VERSION 3.14)

include(FetchContent)
# Softcam 1.8.1.
FetchContent_Declare(softcam
  URL https://github.com/tshino/softcam/archive/afb424c2415b04da627fa1a7b4706575c2ba3010.tar.gz
  URL_HASH SHA256=8c7aaa2b8f74bac15bf27f16889e1fd9eaa4d7a2e3d981bc88c751820262c0b5
  DOWNLOAD_EXTRACT_TIMESTAMP TRUE
  # It has no CMake build of its own: this file is it.
  SOURCE_SUBDIR none)
FetchContent_MakeAvailable(softcam)
set(SOFTCAM "${softcam_SOURCE_DIR}/src")

# Its shared memory and mutex under Tawam's name too.
file(READ "${SOFTCAM}/softcamcore/FrameBuffer.cpp" FRAME_BUFFER)
string(REPLACE "DirectShow Softcam/" "Tawam camera/" FRAME_BUFFER
  "${FRAME_BUFFER}")
file(WRITE "${CMAKE_CURRENT_BINARY_DIR}/FrameBuffer.cpp" "${FRAME_BUFFER}")

add_library(tawam_camera SHARED
  "camera.cpp"
  "camera.def"
  "${CMAKE_CURRENT_BINARY_DIR}/FrameBuffer.cpp"
  "${SOFTCAM}/softcamcore/DShowSoftcam.cpp"
  "${SOFTCAM}/softcamcore/Misc.cpp"
  "${SOFTCAM}/softcamcore/SenderAPI.cpp"
  "${SOFTCAM}/softcamcore/Watchdog.cpp"
  "${SOFTCAM}/baseclasses/amfilter.cpp"
  "${SOFTCAM}/baseclasses/amvideo.cpp"
  "${SOFTCAM}/baseclasses/combase.cpp"
  "${SOFTCAM}/baseclasses/dllentry.cpp"
  "${SOFTCAM}/baseclasses/dllsetup.cpp"
  "${SOFTCAM}/baseclasses/mtype.cpp"
  "${SOFTCAM}/baseclasses/source.cpp"
  "${SOFTCAM}/baseclasses/winutil.cpp"
  "${SOFTCAM}/baseclasses/wxdebug.cpp"
  "${SOFTCAM}/baseclasses/wxlist.cpp"
  "${SOFTCAM}/baseclasses/wxutil.cpp"
)
# Its version resource: the template tawamd and tawam_bridge.dll use too.
set(TAWAM_VERSION_NUMBERS "${TAWAM_VERSION_MAJOR},${TAWAM_VERSION_MINOR},${TAWAM_VERSION_PATCH},0")
set(TAWAM_FILE_TYPE "0x2L")
set(TAWAM_FILE_DESCRIPTION "Tawam camera")
set(TAWAM_INTERNAL_NAME "tawam_camera")
set(TAWAM_FILE_NAME "tawam_camera.dll")
configure_file("${CMAKE_CURRENT_SOURCE_DIR}/../../../packaging/windows/winres/version.rc.in"
  "${CMAKE_CURRENT_BINARY_DIR}/version.rc" @ONLY)
target_sources(tawam_camera PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/version.rc")
target_include_directories(tawam_camera PRIVATE
  "${SOFTCAM}" "${SOFTCAM}/softcamcore" "${SOFTCAM}/baseclasses")
target_compile_definitions(tawam_camera PRIVATE
  WIN32 UNICODE _UNICODE _CRT_SECURE_NO_WARNINGS)
target_compile_features(tawam_camera PRIVATE cxx_std_17)
target_compile_options(tawam_camera PRIVATE /EHsc /W1)
target_link_libraries(tawam_camera PRIVATE
  strmiids winmm ole32 oleaut32 uuid advapi32 user32)

install(TARGETS tawam_camera RUNTIME DESTINATION "${CMAKE_INSTALL_PREFIX}"
  COMPONENT Runtime)
install(FILES "${softcam_SOURCE_DIR}/LICENSE"
  DESTINATION "${CMAKE_INSTALL_PREFIX}" RENAME "tawam_camera-LICENSE.txt"
  COMPONENT Runtime)
