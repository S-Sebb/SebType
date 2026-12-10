# SebType's Fcitx5 add-on over SebType's core (../core). Built by build.sh into the sebtype RPM.
cmake_minimum_required(VERSION 3.24)
project(sebtype-linux CXX)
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

# Static dependencies sebtype.spec builds into SEBTYPE_DEPS (marisa and OpenCC for core/src/chinese.cpp),
# so the package needs no soname a Fedora release can drop (#540).
set(SEBTYPE_DEPS "" CACHE PATH "The static libraries sebtype.spec builds")
if(SEBTYPE_DEPS)
  set(deps ${SEBTYPE_DEPS}/lib)
  set(Marisa_INCLUDE_PATH ${SEBTYPE_DEPS}/include CACHE PATH "" FORCE)
  set(Opencc_INCLUDE_PATH ${SEBTYPE_DEPS}/include CACHE PATH "" FORCE)
  set(Marisa_LIBRARY ${deps}/libmarisa.a CACHE FILEPATH "" FORCE)
  set(Opencc_LIBRARY "${deps}/libopencc.a;${deps}/libmarisa.a" CACHE STRING "" FORCE)
  # core-test's OpenCC tables: the bundled OpenCC's
  set(ZH_OPENCC ${SEBTYPE_DEPS}/share/opencc CACHE PATH "" FORCE)
  # core/ takes this target for 中文's model (core/CMakeLists.txt)
  add_library(libopencc INTERFACE)
  target_link_libraries(libopencc INTERFACE ${Opencc_LIBRARY})
  target_include_directories(libopencc INTERFACE ${SEBTYPE_DEPS}/include/opencc)
endif()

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

file(STRINGS "${CMAKE_SOURCE_DIR}/../VERSION" SEBTYPE_VERSION_STR LIMIT_COUNT 1)
string(STRIP "${SEBTYPE_VERSION_STR}" SEBTYPE_VERSION_STR)

add_library(sebtype MODULE src/sebtype.cpp src/tray.cpp)
set_target_properties(sebtype PROPERTIES PREFIX "" INSTALL_RPATH_USE_LINK_PATH OFF)
# llama.cpp's, ggml's and OpenCC's symbols stay inside the add-on: another add-on in Fcitx5's process
# may bring its own.
target_link_options(sebtype PRIVATE -Wl,--exclude-libs,ALL)
target_link_libraries(sebtype sebtype-pinyin sebtype-wubi sebtype-chinese sebtype_zh_lm
  sebtype-japanese sebtype-japanese-model
  Fcitx5::Core Fcitx5::Module::DBus Fcitx5::Module::NotificationItem PkgConfig::PNG)

# Standalone Apache-2.0 Linux daemon (/usr/bin/sebtype-im, Issue #789 Phase 3 PR 1).
# Built alongside the Fcitx5 add-on so main stays unbroken until PR 4 cutover.
add_library(sebtype-daemon-lib STATIC
  src/daemon/app.cpp
  src/daemon/control_service.cpp
  src/daemon/tray_service.cpp
  src/daemon/ibus_portal.cpp)
target_include_directories(sebtype-daemon-lib PUBLIC src/daemon)
target_link_libraries(sebtype-daemon-lib PUBLIC
  sebtype-pinyin sebtype-wubi sebtype-chinese sebtype_zh_lm
  sebtype-japanese sebtype-japanese-model
  PkgConfig::SYSTEMD PkgConfig::PNG)

add_executable(sebtype-im src/daemon/main.cpp)
set_target_properties(sebtype-im PROPERTIES INSTALL_RPATH_USE_LINK_PATH OFF)
target_compile_definitions(sebtype-im PRIVATE SEBTYPE_VERSION="${SEBTYPE_VERSION_STR}")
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
