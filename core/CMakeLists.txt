cmake_minimum_required(VERSION 3.20)
project(sebtype-core CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

option(SEBTYPE_MOZC "Build 日本語 (Mozc)" OFF)
set(_SEBTYPE_PINYIN_DEFAULT OFF)
if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR)
  set(_SEBTYPE_PINYIN_DEFAULT ON)
endif()
option(SEBTYPE_PINYIN "Build SebType's own 中文 Pinyin engine (zero external deps)" ${_SEBTYPE_PINYIN_DEFAULT})
option(SEBTYPE_WUBI "Build SebType's own 中文 Wubi 86 engine (zero external deps)" ${_SEBTYPE_PINYIN_DEFAULT})
option(SEBTYPE_JAPANESE "Build SebType's own 日本語 engine (zero external deps)" ${_SEBTYPE_PINYIN_DEFAULT})
option(SEBTYPE_ENGLISH "Build English (AOSP's decoder and SebType's model, engines/latinime and engines/sebtype-lm)" OFF)
option(SEBTYPE_CHINESE_MODEL "Build SebType's Chinese model around PinyinEngine (engines/sebtype-lm, OpenCC)" OFF)
option(SEBTYPE_JAPANESE_MODEL "Build SebType's Japanese model around KanaKanjiEngine (engines/sebtype-lm)" OFF)

# Switching, menus and paging: no engine needed, so the unit tests link only this.
add_library(sebtype-logic STATIC src/core.cpp src/pager.cpp)
target_include_directories(sebtype-logic PUBLIC include)

# SebType's own 中文 Pinyin engine (#564): pure C++20 STL over mmapped zh.dict, zero external dependencies.
if(SEBTYPE_PINYIN)
  add_library(sebtype-pinyin STATIC src/pinyin_dict.cpp src/pinyin_lattice.cpp src/pinyin_store.cpp src/pinyin.cpp)
  target_link_libraries(sebtype-pinyin PUBLIC sebtype-logic)
endif()

# SebType's own 中文 Wubi 86 engine (#738): pure C++20 STL over mmapped wb86.dict, zero external dependencies.
if(SEBTYPE_WUBI)
  add_library(sebtype-wubi STATIC src/wubi_dict.cpp src/wubi_store.cpp src/wubi.cpp)
  target_link_libraries(sebtype-wubi PUBLIC sebtype-logic)
endif()

# SebType's own 日本語 engine (#565): pure C++20 STL over mmapped ja.dict, zero external dependencies.
if(SEBTYPE_JAPANESE)
  add_library(sebtype-japanese STATIC src/ja_dict.cpp src/ja_romaji.cpp src/ja_store.cpp src/ja_lattice.cpp src/japanese.cpp)
  target_link_libraries(sebtype-japanese PUBLIC sebtype-logic)
endif()

if(SEBTYPE_MOZC)
# protobuf: on Linux FindProtobuf's (which linux/ points at its static build), on Windows vcpkg's. On Android
# android/native builds protobuf-lite and sets PROTOBUF_TARGET and PROTOC first.
if(ANDROID)
  set(PROTOC_OUT lite:)
else()
  find_package(Protobuf REQUIRED)
  set(PROTOBUF_TARGET protobuf::libprotobuf)
  set(PROTOC protobuf::protoc)
  set(PROTOC_OUT)
endif()

# Mozc runs in this process (#220, #233): SEBTYPE_MOZC_LIB names the Mozc library with the C interface in
# src/sebtype_mozc.h, built from engines/mozc/src/sebtype (libsebtype-mozc.so on Linux, the import library of
# sebtype-mozc.dll on Windows, the phone's libmozc.so).
set(SEBTYPE_MOZC_LIB "" CACHE FILEPATH "The Mozc library with SebType's C interface")
set(MOZC_PROTOS protocol/commands.proto protocol/candidate_window.proto protocol/config.proto
  protocol/engine_builder.proto)

# Mozc's protocol, from the one Mozc source (engines/mozc).
set(MOZC_SRC ${CMAKE_CURRENT_SOURCE_DIR}/../engines/mozc/src)
set(PROTO_OUT ${CMAKE_CURRENT_BINARY_DIR}/proto)
set(PROTO_SRCS)
foreach(p ${MOZC_PROTOS})
  string(REGEX REPLACE "\\.proto$" "" base ${p})
  list(APPEND PROTO_SRCS ${PROTO_OUT}/${base}.pb.cc)
  add_custom_command(OUTPUT ${PROTO_OUT}/${base}.pb.cc ${PROTO_OUT}/${base}.pb.h
    COMMAND ${CMAKE_COMMAND} -E make_directory ${PROTO_OUT}
    COMMAND ${PROTOC} --cpp_out=${PROTOC_OUT}${PROTO_OUT} -I ${MOZC_SRC} ${MOZC_SRC}/${p}
    DEPENDS ${MOZC_SRC}/${p})
endforeach()

add_library(sebtype-mozc STATIC src/mozc.cpp src/mozc_inprocess.cpp src/mozc_learned.cpp ${PROTO_SRCS})
target_include_directories(sebtype-mozc PRIVATE ${PROTO_OUT})
target_link_libraries(sebtype-mozc PUBLIC sebtype-logic ${PROTOBUF_TARGET} ${SEBTYPE_MOZC_LIB})
endif()

# SebType's models on llama.cpp (engines/sebtype-lm): the parent adds llama.cpp first, or LLAMA_DIR names its
# source (engines/sebtype-lm/fetch-llama.sh).
set(ENGINES ${CMAKE_CURRENT_SOURCE_DIR}/../engines)
if(SEBTYPE_ENGLISH OR SEBTYPE_CHINESE_MODEL OR SEBTYPE_JAPANESE_MODEL)
  if(NOT TARGET llama)
    foreach(off LLAMA_BUILD_TESTS LLAMA_BUILD_TOOLS LLAMA_BUILD_EXAMPLES LLAMA_BUILD_SERVER LLAMA_CURL
                BUILD_SHARED_LIBS GGML_OPENMP GGML_BACKEND_DL)
      set(${off} OFF CACHE BOOL "" FORCE)
    endforeach()
    add_subdirectory(${LLAMA_DIR} llama EXCLUDE_FROM_ALL)
    # llama.cpp is C++17: in C++20 its u8"" literals are char8_t, which MSVC won't take as char (#495).
    set_target_properties(llama PROPERTIES CXX_STANDARD 17)
  endif()
  if(NOT TARGET sebtype_lm)
    add_subdirectory(${ENGINES}/sebtype-lm sebtype-lm)
  endif()
endif()

# English: AOSP LatinIME's decoder, untouched (Apache-2.0), called without Java, and SebType's model.
# jni.h, for the decoder's types: the NDK's on Android, a JDK's (JAVA_HOME) elsewhere.
if(SEBTYPE_ENGLISH)
  file(GLOB_RECURSE LATINIME_SRC ${ENGINES}/latinime/src/*.cpp)
  add_library(latinime STATIC ${LATINIME_SRC})
  target_include_directories(latinime PUBLIC ${ENGINES}/latinime/src)
  set_target_properties(latinime PROPERTIES CXX_STANDARD 17)
  target_compile_options(latinime PRIVATE -w)
  if(NOT ANDROID)
    find_path(JNI_H jni.h PATHS ENV JAVA_HOME PATH_SUFFIXES include REQUIRED NO_DEFAULT_PATH)
    target_include_directories(latinime PUBLIC ${JNI_H} ${JNI_H}/linux)
  endif()
  add_library(sebtype-english STATIC src/english.cpp)
  target_link_libraries(sebtype-english PUBLIC sebtype-logic PRIVATE latinime sebtype_lm)
  # llama.cpp's Unicode tables (src/unicode.h), linked already, for Java's letters in english.cpp
  target_include_directories(sebtype-english PRIVATE $<TARGET_PROPERTY:llama,SOURCE_DIR>)
endif()

# 中文's model around PinyinEngine (src/chinese.cpp, #264), with OpenCC for 繁 when built with an external
# OpenCC (libopencc on Linux, opencc_stub on Android where PinyinEngine's built-in zh.dict tables convert,
# vcpkg's OpenCC on Windows, pkg-config's elsewhere).
if(SEBTYPE_CHINESE_MODEL)
  add_library(sebtype-chinese STATIC src/chinese.cpp)
  if(TARGET libopencc)
    set(OPENCC_TARGET libopencc)
  elseif(WIN32)
    find_package(OpenCC CONFIG REQUIRED)  # vcpkg's (windows/build.ps1)
    set(OPENCC_TARGET OpenCC::OpenCC)
  else()
    find_package(PkgConfig REQUIRED)
    pkg_check_modules(OpenCC REQUIRED IMPORTED_TARGET opencc)
    set(OPENCC_TARGET PkgConfig::OpenCC)
  endif()
  target_link_libraries(sebtype-chinese PUBLIC sebtype-logic PRIVATE sebtype_zh_lm ${OPENCC_TARGET})
endif()

# 日本語's model around KanaKanjiEngine (src/japanese_model.cpp, #565).
if(SEBTYPE_JAPANESE_MODEL)
  add_library(sebtype-japanese-model STATIC src/japanese_model.cpp)
  target_include_directories(sebtype-japanese-model PRIVATE src)
  target_link_libraries(sebtype-japanese-model PUBLIC sebtype-logic PRIVATE sebtype_ja_lm)
endif()

option(SEBTYPE_TESTS "Build the core's unit tests" ON)
if(SEBTYPE_TESTS)
  enable_testing()
  find_package(GTest REQUIRED)
  add_executable(core-test test/core_test.cpp)
  target_link_libraries(core-test sebtype-logic GTest::gtest_main)
  if(SEBTYPE_ENGLISH)
    # The English tests load the rebuilt dictionary and the committed model.
    target_link_libraries(core-test sebtype-english sebtype_lm)
    target_compile_definitions(core-test PRIVATE SEBTYPE_ENGLISH
      EN_DICT="${CMAKE_CURRENT_SOURCE_DIR}/../data/en-dict/en_US.dict"
      EN_MODEL="${ENGINES}/sebtype-lm/english.gguf" EN_USER_DIR="${CMAKE_CURRENT_BINARY_DIR}/english-user"
      EN_LEGACY_HISTORY="${CMAKE_CURRENT_SOURCE_DIR}/test/data/UserHistoryDictionary.en_US.dict")
  endif()
  if(SEBTYPE_CHINESE_MODEL)
    # The model around a stand-in Rime: the committed model, and OpenCC's tables (ZH_OPENCC: the system's,
    # or linux/'s bundled OpenCC's).
    set(ZH_OPENCC /usr/share/opencc CACHE PATH "The folder with OpenCC's s2t.json and t2s.json")
    target_link_libraries(core-test sebtype-chinese)
    target_compile_definitions(core-test PRIVATE SEBTYPE_CHINESE_MODEL
      ZH_MODEL="${ENGINES}/sebtype-lm/chinese.gguf" ZH_OPENCC="${ZH_OPENCC}")
  endif()
  add_test(NAME core-test COMMAND core-test)
  if(SEBTYPE_PINYIN)
    add_executable(pinyin-test test/pinyin_test.cpp)
    target_include_directories(pinyin-test PRIVATE src)
    target_link_libraries(pinyin-test sebtype-pinyin GTest::gtest_main)
    add_test(NAME pinyin-test COMMAND pinyin-test)
  endif()
  if(SEBTYPE_WUBI)
    add_executable(wubi-test test/wubi_test.cpp)
    target_include_directories(wubi-test PRIVATE src)
    target_link_libraries(wubi-test sebtype-wubi GTest::gtest_main)
    if(SEBTYPE_PINYIN)
      target_link_libraries(wubi-test sebtype-pinyin)
      target_compile_definitions(wubi-test PRIVATE SEBTYPE_PINYIN)
    endif()
    add_test(NAME wubi-test COMMAND wubi-test)
  endif()
  if(SEBTYPE_JAPANESE)
    add_executable(japanese-test test/japanese_test.cpp)
    target_include_directories(japanese-test PRIVATE src)
    target_link_libraries(japanese-test sebtype-japanese GTest::gtest_main)
    add_test(NAME japanese-test COMMAND japanese-test)
  endif()
  if(SEBTYPE_JAPANESE AND SEBTYPE_JAPANESE_MODEL)
    add_executable(japanese-model-test test/japanese_model_test.cpp)
    target_include_directories(japanese-model-test PRIVATE src)
    target_link_libraries(japanese-model-test sebtype-japanese-model sebtype-japanese GTest::gtest_main)
    target_compile_definitions(japanese-model-test PRIVATE JA_MODEL="${ENGINES}/sebtype-lm/japanese.gguf")
    add_test(NAME japanese-model-test COMMAND japanese-model-test)
  endif()
  if(SEBTYPE_MOZC)
    # 日本語's engine around a stand-in Mozc (the test's own makeMozcTransport).
    add_executable(mozc-test test/mozc_test.cpp src/mozc.cpp src/mozc_learned.cpp ${PROTO_SRCS})
    target_include_directories(mozc-test PRIVATE src ${PROTO_OUT})
    target_link_libraries(mozc-test sebtype-logic ${PROTOBUF_TARGET} GTest::gtest_main)
    add_test(NAME mozc-test COMMAND mozc-test)
    # In-process Mozc transport around minimal sebtype_mozc_* C stubs (startup/preload logging).
    add_executable(mozc-inprocess-test test/mozc_inprocess_test.cpp src/mozc_inprocess.cpp src/mozc_learned.cpp ${PROTO_SRCS})
    target_include_directories(mozc-inprocess-test PRIVATE src ${PROTO_OUT})
    target_link_libraries(mozc-inprocess-test sebtype-logic ${PROTOBUF_TARGET} GTest::gtest_main)
    add_test(NAME mozc-inprocess-test COMMAND mozc-inprocess-test)
  endif()
endif()
