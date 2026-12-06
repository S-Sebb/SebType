# libsebtype.so, the phone's native library (#191, #564): core/ with SebType's own zero-GPL Chinese Pinyin
# engine (sebtype-pinyin over mmapped zh.dict), Chinese LM (sebtype-chinese), English (AOSP LatinIME +
# SebType's model), protobuf-lite for Mozc's protocol, and the JNI glue NativeCore.kt calls. Mozc itself is
# libmozc.so (Bazel, ../../../build-mozc.sh), which libsebtype.so links to.
cmake_minimum_required(VERSION 3.22)
project(sebtype-native CXX C)

set(CMAKE_BUILD_TYPE Release)
set(BUILD_TEST OFF)
set(BUILD_STATIC ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

list(APPEND CMAKE_MODULE_PATH ${CMAKE_CURRENT_SOURCE_DIR}/cmake)
set(RIME_JNI_ROOT ${CMAKE_CURRENT_SOURCE_DIR})

# build.gradle passes NATIVE_DEPS_CACHE (outside the tree, shared by worktrees) for protobuf-lite + protoc.
# Nothing is written into the source tree.
set(DOWNLOAD_PATH "${NATIVE_DEPS_CACHE}/downloads")
set(JNI_DEPS_DIR "${NATIVE_DEPS_CACHE}/deps")
# SebType (#223): the third-party builds, core/'s, and the headers they generate or link go to a folder of the
# same relative path in every checkout, not AGP's .cxx/<hash>/, whose hash differs per checkout. Their paths
# are compiler arguments (-I), so in .cxx/<hash>/ every new worktree missed sccache, and they went into the
# debug info and so into the library's build ID.
get_filename_component(RIME_JNI_BUILD_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../../build/native-cmake/${ANDROID_ABI}" ABSOLUTE)
set(JNI_INCLUDE_DIR "${RIME_JNI_BUILD_DIR}/include")
file(MAKE_DIRECTORY ${DOWNLOAD_PATH} ${JNI_DEPS_DIR} ${JNI_INCLUDE_DIR})

set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)

include(Helper)
include(protobuf)

# core/src/chinese.cpp delegates Traditional/Simplified conversion to PinyinEngine's built-in zh.dict OpenCC
# tables when ChineseModelPaths::opencc is empty; satisfy core/CMakeLists.txt's libopencc link without OpenCC.
add_library(libopencc INTERFACE)
target_include_directories(libopencc INTERFACE ${CMAKE_CURRENT_SOURCE_DIR}/opencc_stub)

# core/, without librime (SEBTYPE_CJK=OFF): build sebtype-logic, sebtype-pinyin, sebtype-english, sebtype-chinese.
set(SEBTYPE_CJK OFF CACHE BOOL "" FORCE)
set(SEBTYPE_PINYIN ON CACHE BOOL "" FORCE)
set(SEBTYPE_WUBI OFF CACHE BOOL "" FORCE)
set(SEBTYPE_JAPANESE OFF CACHE BOOL "" FORCE)
set(SEBTYPE_TESTS OFF CACHE BOOL "" FORCE)
set(SEBTYPE_MOZC_LIB ${MOZC_LIBS_DIR}/${ANDROID_ABI}/libmozc.so CACHE FILEPATH "" FORCE)

# llama.cpp for the models, before core/ adds its own static one: its CPU code in ggml's Android variants
# (about 1 MB each), of which the process loads the best the phone can run (#264). The NDK's default armv8-a
# has no dot product instructions, which made the models 2.5–3 times slower on the A001; the baseline variant
# runs on every arm64 phone and on the emulator's ARM translation, which has none.
set(BUILD_SHARED_LIBS ON)
foreach(off LLAMA_BUILD_TESTS LLAMA_BUILD_TOOLS LLAMA_BUILD_EXAMPLES LLAMA_BUILD_SERVER LLAMA_CURL GGML_OPENMP GGML_NATIVE)
  set(${off} OFF CACHE BOOL "" FORCE)
endforeach()
set(GGML_BACKEND_DL ON CACHE BOOL "" FORCE)
set(GGML_CPU_ALL_VARIANTS ON CACHE BOOL "" FORCE)
add_subdirectory(${LLAMA_DIR} ${RIME_JNI_BUILD_DIR}/llama EXCLUDE_FROM_ALL)
set(BUILD_SHARED_LIBS OFF)

add_subdirectory(${SEBTYPE_CORE_DIR} ${RIME_JNI_BUILD_DIR}/core)

# Mozc runs in this process (#220, #233): compile core/'s Mozc files and generated protobuf-lite protocol
# directly without librime (SEBTYPE_CJK=OFF skips core/src/rime.cpp).
set(MOZC_SRC ${SEBTYPE_CORE_DIR}/../engines/mozc/src)
set(PROTO_OUT ${RIME_JNI_BUILD_DIR}/mozc-proto)
set(MOZC_PROTOS protocol/commands.proto protocol/candidate_window.proto protocol/config.proto
  protocol/engine_builder.proto)
set(PROTO_SRCS)
foreach(p ${MOZC_PROTOS})
  string(REGEX REPLACE "\\.proto$" "" base ${p})
  list(APPEND PROTO_SRCS ${PROTO_OUT}/${base}.pb.cc)
  add_custom_command(OUTPUT ${PROTO_OUT}/${base}.pb.cc ${PROTO_OUT}/${base}.pb.h
    COMMAND ${CMAKE_COMMAND} -E make_directory ${PROTO_OUT}
    COMMAND ${PROTOC} --cpp_out=lite:${PROTO_OUT} -I ${MOZC_SRC} ${MOZC_SRC}/${p}
    DEPENDS ${MOZC_SRC}/${p})
endforeach()
add_library(sebtype-mozc STATIC
  ${SEBTYPE_CORE_DIR}/src/mozc.cpp
  ${SEBTYPE_CORE_DIR}/src/mozc_inprocess.cpp
  ${SEBTYPE_CORE_DIR}/src/mozc_learned.cpp
  ${PROTO_SRCS})
set_target_properties(sebtype-mozc PROPERTIES CXX_STANDARD 20 CXX_STANDARD_REQUIRED ON)
target_include_directories(sebtype-mozc PRIVATE ${PROTO_OUT})
target_link_libraries(sebtype-mozc PUBLIC sebtype-logic ${PROTOBUF_TARGET} ${SEBTYPE_MOZC_LIB})

add_library(sebtype SHARED sebtype_jni.cpp)
set_target_properties(sebtype PROPERTIES CXX_STANDARD 20 CXX_STANDARD_REQUIRED ON)
target_link_libraries(sebtype PRIVATE sebtype-logic sebtype-pinyin sebtype-mozc sebtype-english sebtype-chinese ggml c++_static log android)  # android: ATrace (english.cpp, chinese.cpp)
target_link_options(sebtype PRIVATE
    -Wl,--gc-sections
    -Wl,--as-needed
    -Wl,-z,max-page-size=16384
    -Wl,--exclude-libs,ALL
    -flto
)
