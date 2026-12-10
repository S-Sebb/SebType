# SebType's Fcitx5 add-on over SebType's core (../core). Built by build.sh into the sebtype RPM.
cmake_minimum_required(VERSION 3.24)
project(sebtype-linux C CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

option(SEBTYPE_TESTS "Build the core's unit tests" ON)
# SebType's own zero-GPL 中文 Pinyin (#564), Wubi 86 (#738), and 日本語 KanaKanjiEngine (#565) + models
# (#495, #565): zero librime, zero Mozc, zero protobuf.
# sebtype.spec passes prebuilt static libs in SEBTYPE_LLAMA_DIR; standalone CMake builds fall back to
# llama.cpp's source in LLAMA_DIR (engines/sebtype-lm/fetch-llama.sh) with GGML_NATIVE=OFF so the binary
# runs on any x86-64 CPU with AVX2 rather than the build host's (the add-on checks the CPU before loading).
set(SEBTYPE_PINYIN ON CACHE BOOL "" FORCE)
set(SEBTYPE_WUBI ON CACHE BOOL "" FORCE)
set(SEBTYPE_JAPANESE ON CACHE BOOL "" FORCE)
set(SEBTYPE_CHINESE_MODEL ON CACHE BOOL "" FORCE)
set(SEBTYPE_JAPANESE_MODEL ON CACHE BOOL "" FORCE)
set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)

# sebtype.spec passes prebuilt static llama.cpp (SEBTYPE_LLAMA_DIR) from its component cache; standalone
# `cmake -S linux` builds fall back to LLAMA_DIR inside core/CMakeLists.txt.
set(SEBTYPE_LLAMA_DIR "" CACHE PATH "Prebuilt static llama.cpp prefix with lib/ and include/ (sebtype.spec component cache)")
if(SEBTYPE_LLAMA_DIR)
  find_package(Threads REQUIRED)
  add_library(llama STATIC IMPORTED)
  set_target_properties(llama PROPERTIES
    IMPORTED_LOCATION "${SEBTYPE_LLAMA_DIR}/lib/libllama.a"
    INTERFACE_INCLUDE_DIRECTORIES "${SEBTYPE_LLAMA_DIR}/include")
  target_link_libraries(llama INTERFACE
    "${SEBTYPE_LLAMA_DIR}/lib/libggml.a"
    "${SEBTYPE_LLAMA_DIR}/lib/libggml-cpu.a"
    "${SEBTYPE_LLAMA_DIR}/lib/libggml-base.a"
    Threads::Threads ${CMAKE_DL_LIBS} m)
endif()

if(SEBTYPE_TESTS)
  enable_testing()
endif()
add_subdirectory(../core core)

find_package(Fcitx5Core REQUIRED)
find_package(Fcitx5ModuleDBus REQUIRED)
find_package(Fcitx5ModuleNotificationItem REQUIRED)
include("${FCITX_INSTALL_CMAKECONFIG_DIR}/Fcitx5Utils/Fcitx5CompilerSettings.cmake" OPTIONAL)
include(GNUInstallDirs)
find_package(PkgConfig REQUIRED)
pkg_check_modules(PNG REQUIRED IMPORTED_TARGET libpng)
pkg_check_modules(SYSTEMD REQUIRED IMPORTED_TARGET libsystemd)
pkg_check_modules(WAYLAND_CLIENT REQUIRED IMPORTED_TARGET wayland-client)
pkg_check_modules(WAYLAND_PROTOCOLS REQUIRED wayland-protocols)
pkg_check_modules(XKBCOMMON REQUIRED IMPORTED_TARGET xkbcommon)
pkg_check_modules(XCB REQUIRED IMPORTED_TARGET xcb)
pkg_check_modules(XCB_RANDR REQUIRED IMPORTED_TARGET xcb-randr)
pkg_check_modules(CAIRO REQUIRED IMPORTED_TARGET cairo)
pkg_check_modules(PANGO REQUIRED IMPORTED_TARGET pango)
pkg_check_modules(PANGOCAIRO REQUIRED IMPORTED_TARGET pangocairo)

find_program(WAYLAND_SCANNER wayland-scanner REQUIRED)
pkg_get_variable(WAYLAND_PROTOCOLS_DIR wayland-protocols pkgdatadir)
find_path(PLASMA_WAYLAND_PROTOCOLS_DIR plasma-window-management.xml
  PATHS /usr/share/plasma-wayland-protocols /usr/local/share/plasma-wayland-protocols
  REQUIRED)

set(SEBTYPE_WL_GEN_DIR "${CMAKE_CURRENT_BINARY_DIR}/protocols")
file(MAKE_DIRECTORY "${SEBTYPE_WL_GEN_DIR}")

function(sebtype_wayland_protocol NAME XML_PATH NEED_CODE)
  set(HDR "${SEBTYPE_WL_GEN_DIR}/${NAME}-client-protocol.h")
  add_custom_command(
    OUTPUT "${HDR}"
    COMMAND "${WAYLAND_SCANNER}" client-header "${XML_PATH}" "${HDR}"
    DEPENDS "${XML_PATH}"
    COMMENT "Generating Wayland client header ${NAME}-client-protocol.h")
  list(APPEND SEBTYPE_WL_GEN_HEADERS "${HDR}")
  set(SEBTYPE_WL_GEN_HEADERS "${SEBTYPE_WL_GEN_HEADERS}" PARENT_SCOPE)
  if(NEED_CODE)
    set(SRC "${SEBTYPE_WL_GEN_DIR}/${NAME}-protocol.c")
    add_custom_command(
      OUTPUT "${SRC}"
      COMMAND "${WAYLAND_SCANNER}" private-code "${XML_PATH}" "${SRC}"
      DEPENDS "${XML_PATH}" "${HDR}"
      COMMENT "Generating Wayland private-code ${NAME}-protocol.c")
    list(APPEND SEBTYPE_WL_GEN_SOURCES "${SRC}")
    set(SEBTYPE_WL_GEN_SOURCES "${SEBTYPE_WL_GEN_SOURCES}" PARENT_SCOPE)
  endif()
endfunction()

sebtype_wayland_protocol(input-method-unstable-v1
  "${WAYLAND_PROTOCOLS_DIR}/unstable/input-method/input-method-unstable-v1.xml" TRUE)
sebtype_wayland_protocol(text-input-unstable-v1
  "${WAYLAND_PROTOCOLS_DIR}/unstable/text-input/text-input-unstable-v1.xml" FALSE)
sebtype_wayland_protocol(viewporter
  "${WAYLAND_PROTOCOLS_DIR}/stable/viewporter/viewporter.xml" TRUE)
sebtype_wayland_protocol(fractional-scale-v1
  "${WAYLAND_PROTOCOLS_DIR}/staging/fractional-scale/fractional-scale-v1.xml" TRUE)
sebtype_wayland_protocol(plasma-window-management
  "${PLASMA_WAYLAND_PROTOCOLS_DIR}/plasma-window-management.xml" TRUE)

add_library(sebtype-wayland-protocols STATIC ${SEBTYPE_WL_GEN_SOURCES} ${SEBTYPE_WL_GEN_HEADERS})
target_include_directories(sebtype-wayland-protocols PUBLIC "${SEBTYPE_WL_GEN_DIR}")
target_link_libraries(sebtype-wayland-protocols PUBLIC PkgConfig::WAYLAND_CLIENT)

file(STRINGS "${CMAKE_SOURCE_DIR}/../VERSION" SEBTYPE_VERSION_STR LIMIT_COUNT 1)
string(STRIP "${SEBTYPE_VERSION_STR}" SEBTYPE_VERSION_STR)

add_library(sebtype MODULE src/sebtype.cpp src/tray.cpp)
set_target_properties(sebtype PROPERTIES PREFIX "" INSTALL_RPATH_USE_LINK_PATH OFF)
# llama.cpp's and ggml's symbols stay inside the add-on: another add-on in Fcitx5's process
# may bring its own.
target_link_options(sebtype PRIVATE -Wl,--exclude-libs,ALL)
target_link_libraries(sebtype sebtype-pinyin sebtype-wubi sebtype-chinese sebtype_zh_lm
  sebtype-japanese sebtype-japanese-model
  Fcitx5::Core Fcitx5::Module::DBus Fcitx5::Module::NotificationItem PkgConfig::PNG)

# Standalone Apache-2.0 Linux daemon (/usr/bin/sebtype-im, Issue #789 Phase 3 PR 1 + PR 2 + PR 3).
# Built alongside the Fcitx5 add-on so main stays unbroken until PR 4 cutover.
add_library(sebtype-daemon-lib STATIC
  src/daemon/app.cpp
  src/daemon/control_service.cpp
  src/daemon/tray_service.cpp
  src/daemon/ibus_portal.cpp
  src/daemon/wayland_im.cpp
  src/daemon/xim_server.cpp
  src/daemon/ui/candidate_layout.cpp
  src/daemon/ui/candidate_renderer.cpp
  src/daemon/ui/wayland_popup.cpp
  src/daemon/ui/x11_popup.cpp
  src/daemon/ui/popup_controller.cpp)
target_compile_options(sebtype-daemon-lib PRIVATE -Wall -Wextra)
target_include_directories(sebtype-daemon-lib PUBLIC src/daemon)
target_link_libraries(sebtype-daemon-lib PUBLIC
  sebtype-pinyin sebtype-wubi sebtype-chinese sebtype_zh_lm
  sebtype-japanese sebtype-japanese-model
  sebtype-wayland-protocols
  PkgConfig::SYSTEMD PkgConfig::PNG
  PkgConfig::WAYLAND_CLIENT PkgConfig::XKBCOMMON
  PkgConfig::XCB PkgConfig::XCB_RANDR
  PkgConfig::CAIRO PkgConfig::PANGO PkgConfig::PANGOCAIRO)

add_executable(sebtype-im src/daemon/main.cpp)
set_target_properties(sebtype-im PROPERTIES INSTALL_RPATH_USE_LINK_PATH OFF)
target_compile_options(sebtype-im PRIVATE -Wall -Wextra)
target_compile_definitions(sebtype-im PRIVATE SEBTYPE_VERSION="${SEBTYPE_VERSION_STR}")
target_link_options(sebtype-im PRIVATE -Wl,--as-needed)
target_link_libraries(sebtype-im PRIVATE sebtype-daemon-lib)

if(SEBTYPE_TESTS)
  find_package(GTest REQUIRED)
  add_executable(dbus-tray-test test/dbus_tray_test.cpp)
  target_compile_definitions(dbus-tray-test PRIVATE SEBTYPE_ICONS_DIR="${CMAKE_SOURCE_DIR}/../pc/icons")
  target_link_libraries(dbus-tray-test PRIVATE sebtype-daemon-lib GTest::gtest_main)
  add_test(NAME dbus-tray-test COMMAND dbus-tray-test)

  add_executable(ibus-portal-test test/ibus_portal_test.cpp)
  target_link_libraries(ibus-portal-test PRIVATE sebtype-daemon-lib GTest::gtest_main)
  add_test(NAME ibus-portal-test COMMAND ibus-portal-test)

  add_executable(wayland-im-test test/wayland_im_test.cpp)
  target_compile_options(wayland-im-test PRIVATE -Wall -Wextra)
  target_compile_definitions(wayland-im-test PRIVATE
    SEBTYPE_ZH_DICT="${CMAKE_SOURCE_DIR}/../data/chinese/zh.dict"
    SEBTYPE_JA_DICT="${CMAKE_SOURCE_DIR}/../data/japanese/ja.dict")
  target_link_libraries(wayland-im-test PRIVATE sebtype-daemon-lib GTest::gtest_main)
  add_test(NAME wayland-im-test COMMAND wayland-im-test)

  add_executable(candidate-layout-test test/candidate_layout_test.cpp)
  target_compile_options(candidate-layout-test PRIVATE -Wall -Wextra)
  target_compile_definitions(candidate-layout-test PRIVATE
    SEBTYPE_PIG_PNG="${CMAKE_SOURCE_DIR}/../windows/data/sebtype-logo.png")
  target_link_libraries(candidate-layout-test PRIVATE sebtype-daemon-lib GTest::gtest_main)
  add_test(NAME candidate-layout-test COMMAND candidate-layout-test)

  add_executable(xim-protocol-test test/xim_protocol_test.cpp)
  target_compile_options(xim-protocol-test PRIVATE -Wall -Wextra)
  target_compile_definitions(xim-protocol-test PRIVATE
    SEBTYPE_ZH_DICT="${CMAKE_SOURCE_DIR}/../data/chinese/zh.dict"
    SEBTYPE_JA_DICT="${CMAKE_SOURCE_DIR}/../data/japanese/ja.dict")
  target_link_libraries(xim-protocol-test PRIVATE sebtype-daemon-lib GTest::gtest_main)
  add_test(NAME xim-protocol-test COMMAND xim-protocol-test)
endif()

install(TARGETS sebtype DESTINATION "${CMAKE_INSTALL_LIBDIR}/fcitx5")
install(FILES data/sebtype.conf DESTINATION "${CMAKE_INSTALL_DATADIR}/fcitx5/addon")
install(FILES data/notificationitem.conf DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype/fcitx5/addon")
install(FILES ${CMAKE_SOURCE_DIR}/../engines/sebtype-lm/chinese.gguf DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype")
install(FILES ${CMAKE_SOURCE_DIR}/../engines/sebtype-lm/japanese.gguf DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype")
install(FILES ${CMAKE_SOURCE_DIR}/../data/chinese/zh.dict DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype")
install(FILES ${CMAKE_SOURCE_DIR}/../data/wubi/wb86.dict DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype")
install(FILES ${CMAKE_SOURCE_DIR}/../data/japanese/ja.dict DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype")

# The tray icons (../pc/icons), each size drawn at its own pixels (#275). The tray item sends every size from
# sebtype/tray as its pixmaps (#441). The menu's icons are named sebtype-<state> in hicolor, where every icon
# theme looks last, so they need no icon theme of SebType's (#278); the @2 folders take the double-size
# drawing, and scalable the 48 px one as an SVG.
set(icons ${CMAKE_SOURCE_DIR}/../pc/icons)
install(DIRECTORY ${icons}/ DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype/tray" FILES_MATCHING PATTERN "*.png"
  PATTERN scalable EXCLUDE)
file(GLOB states RELATIVE ${icons}/scalable ${icons}/scalable/*.svg)
foreach(pair 16:16x16 22:22x22 24:24x24 32:32x32 48:48x48 64:64x64 32:16x16@2 44:22x22@2 48:24x24@2 64:32x32@2)
  string(REPLACE ":" ";" pair ${pair})
  list(GET pair 0 size)
  list(GET pair 1 dir)
  foreach(state ${states})
    string(REPLACE .svg .png png ${state})
    install(FILES ${icons}/${size}/${png} DESTINATION "${CMAKE_INSTALL_DATADIR}/icons/hicolor/${dir}/status"
      RENAME sebtype-${png})
  endforeach()
endforeach()
foreach(state ${states})
  install(FILES ${icons}/scalable/${state} DESTINATION "${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/status"
    RENAME sebtype-${state})
endforeach()
