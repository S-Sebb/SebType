# SebType's Fcitx5 add-on over SebType's core (../core). Built by build.sh into the sebtype RPM.
cmake_minimum_required(VERSION 3.24)
project(sebtype-linux CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

option(SEBTYPE_TESTS "Build the core's unit tests" ON)
# SebType's own zero-GPL 中文 Pinyin (#564) and Wubi 86 (#738) engines + 中文 model (#495): zero librime.
# sebtype.spec passes prebuilt static libs in SEBTYPE_LLAMA_DIR; standalone CMake builds fall back to
# llama.cpp's source in LLAMA_DIR (engines/sebtype-lm/fetch-llama.sh) with GGML_NATIVE=OFF so the binary
# runs on any x86-64 CPU with AVX2 rather than the build host's (the add-on checks the CPU before loading).
set(SEBTYPE_CJK OFF CACHE BOOL "" FORCE)
set(SEBTYPE_PINYIN ON CACHE BOOL "" FORCE)
set(SEBTYPE_WUBI ON CACHE BOOL "" FORCE)
set(SEBTYPE_CHINESE_MODEL ON CACHE BOOL "" FORCE)
set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)

# Static dependencies sebtype.spec builds into SEBTYPE_DEPS (marisa, OpenCC for core/src/chinese.cpp, and
# protobuf for Mozc), so the package needs no soname a Fedora release can drop (#540).
set(SEBTYPE_DEPS "" CACHE PATH "The static libraries sebtype.spec builds")
if(SEBTYPE_DEPS)
  set(deps ${SEBTYPE_DEPS}/lib)
  set(Marisa_INCLUDE_PATH ${SEBTYPE_DEPS}/include CACHE PATH "" FORCE)
  set(Opencc_INCLUDE_PATH ${SEBTYPE_DEPS}/include CACHE PATH "" FORCE)
  set(Protobuf_INCLUDE_DIR ${SEBTYPE_DEPS}/include CACHE PATH "" FORCE)
  set(Marisa_LIBRARY ${deps}/libmarisa.a CACHE FILEPATH "" FORCE)
  set(Opencc_LIBRARY "${deps}/libopencc.a;${deps}/libmarisa.a" CACHE STRING "" FORCE)
  set(Protobuf_LIBRARY ${deps}/libprotobuf.a CACHE FILEPATH "" FORCE)
  set(Protobuf_PROTOC_EXECUTABLE ${SEBTYPE_DEPS}/bin/protoc CACHE FILEPATH "" FORCE)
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

# 日本語 (Mozc, in-process, #220, #233): built here without librime (core/CMakeLists.txt's SEBTYPE_CJK still
# bundles librime for platforms not yet switched).
set(SEBTYPE_MOZC_LIB "" CACHE FILEPATH "The Mozc library with SebType's C interface")
find_package(Protobuf REQUIRED)
set(MOZC_SRC ${CMAKE_CURRENT_SOURCE_DIR}/../engines/mozc/src)
set(MOZC_PROTO_OUT ${CMAKE_CURRENT_BINARY_DIR}/mozc-proto)
set(MOZC_PROTOS protocol/commands.proto protocol/candidate_window.proto protocol/config.proto
  protocol/engine_builder.proto)
set(MOZC_PROTO_SRCS)
foreach(p ${MOZC_PROTOS})
  string(REGEX REPLACE "\\.proto$" "" base ${p})
  list(APPEND MOZC_PROTO_SRCS ${MOZC_PROTO_OUT}/${base}.pb.cc)
  add_custom_command(OUTPUT ${MOZC_PROTO_OUT}/${base}.pb.cc ${MOZC_PROTO_OUT}/${base}.pb.h
    COMMAND ${CMAKE_COMMAND} -E make_directory ${MOZC_PROTO_OUT}
    COMMAND protobuf::protoc --cpp_out=${MOZC_PROTO_OUT} -I ${MOZC_SRC} ${MOZC_SRC}/${p}
    DEPENDS ${MOZC_SRC}/${p})
endforeach()

add_library(sebtype-mozc-core STATIC
  ../core/src/mozc.cpp ../core/src/mozc_inprocess.cpp ../core/src/mozc_learned.cpp ${MOZC_PROTO_SRCS})
target_include_directories(sebtype-mozc-core PRIVATE ../core/src ${MOZC_PROTO_OUT})
target_link_libraries(sebtype-mozc-core PUBLIC sebtype-logic protobuf::libprotobuf ${SEBTYPE_MOZC_LIB})

if(SEBTYPE_TESTS)
  find_package(GTest REQUIRED)
  add_executable(mozc-test ../core/test/mozc_test.cpp ../core/src/mozc.cpp ../core/src/mozc_learned.cpp ${MOZC_PROTO_SRCS})
  target_include_directories(mozc-test PRIVATE ../core/src ${MOZC_PROTO_OUT})
  target_link_libraries(mozc-test sebtype-logic protobuf::libprotobuf GTest::gtest_main)
  add_test(NAME mozc-test COMMAND mozc-test)

  add_executable(mozc-inprocess-test ../core/test/mozc_inprocess_test.cpp ../core/src/mozc_inprocess.cpp
    ../core/src/mozc_learned.cpp ${MOZC_PROTO_SRCS})
  target_include_directories(mozc-inprocess-test PRIVATE ../core/src ${MOZC_PROTO_OUT})
  target_link_libraries(mozc-inprocess-test sebtype-logic protobuf::libprotobuf GTest::gtest_main)
  add_test(NAME mozc-inprocess-test COMMAND mozc-inprocess-test)
endif()

find_package(Fcitx5Core REQUIRED)
find_package(Fcitx5ModuleDBus REQUIRED)
find_package(Fcitx5ModuleNotificationItem REQUIRED)
include("${FCITX_INSTALL_CMAKECONFIG_DIR}/Fcitx5Utils/Fcitx5CompilerSettings.cmake" OPTIONAL)
include(GNUInstallDirs)
find_package(PkgConfig REQUIRED)
pkg_check_modules(PNG REQUIRED IMPORTED_TARGET libpng)

add_library(sebtype MODULE src/sebtype.cpp src/tray.cpp)
# Mozc's library (SEBTYPE_MOZC_LIB, from Bazel) goes to %{_libdir}/sebtype, beside Fcitx5's add-on folder. Set
# on the target: Fcitx5's compiler settings override CMAKE_INSTALL_RPATH.
set_target_properties(sebtype PROPERTIES PREFIX "" INSTALL_RPATH "$ORIGIN/../sebtype" INSTALL_RPATH_USE_LINK_PATH OFF)
# llama.cpp's, ggml's, OpenCC's and protobuf's symbols stay inside the add-on: another add-on in Fcitx5's process
# may bring its own.
target_link_options(sebtype PRIVATE -Wl,--exclude-libs,ALL)
target_link_libraries(sebtype sebtype-mozc-core sebtype-pinyin sebtype-wubi sebtype-chinese sebtype_zh_lm
  Fcitx5::Core Fcitx5::Module::DBus Fcitx5::Module::NotificationItem PkgConfig::PNG)

install(TARGETS sebtype DESTINATION "${CMAKE_INSTALL_LIBDIR}/fcitx5")
if(SEBTYPE_MOZC_LIB)
  install(PROGRAMS ${SEBTYPE_MOZC_LIB} DESTINATION "${CMAKE_INSTALL_LIBDIR}/sebtype")
endif()
install(FILES data/sebtype.conf DESTINATION "${CMAKE_INSTALL_DATADIR}/fcitx5/addon")
install(FILES data/notificationitem.conf DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype/fcitx5/addon")
install(FILES ${CMAKE_SOURCE_DIR}/../engines/sebtype-lm/chinese.gguf DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype")
install(FILES ${CMAKE_SOURCE_DIR}/../data/chinese/zh.dict DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype")
install(FILES ${CMAKE_SOURCE_DIR}/../data/wubi/wb86.dict DESTINATION "${CMAKE_INSTALL_DATADIR}/sebtype")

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
