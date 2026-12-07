# libsebtype.so, the phone's native library (#191, #564, #565): core/ with SebType's own zero-GPL Chinese
# Pinyin engine (sebtype-pinyin over mmapped zh.dict), Chinese LM (sebtype-chinese), Japanese KanaKanji
# engine (sebtype-japanese over mmapped ja.dict), Japanese LM (sebtype-japanese-model), English (AOSP
# LatinIME + SebType's model), and the JNI glue NativeCore.kt calls.
cmake_minimum_required(VERSION 3.22)
project(sebtype-native CXX C)

set(CMAKE_BUILD_TYPE Release)
set(BUILD_TEST OFF)
set(BUILD_STATIC ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

# SebType (#223): core/'s and llama.cpp's build outputs go to a folder of the same relative path in every
# checkout, not AGP's .cxx/<hash>/, whose hash differs per checkout. Their paths are compiler arguments (-I),
# so in .cxx/<hash>/ every new worktree missed sccache, and they went into the debug info and build ID.
get_filename_component(NATIVE_BUILD_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../../build/native-cmake/${ANDROID_ABI}" ABSOLUTE)

set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)

# core/src/chinese.cpp delegates Traditional/Simplified conversion to PinyinEngine's built-in zh.dict OpenCC
# tables when ChineseModelPaths::opencc is empty; satisfy core/CMakeLists.txt's libopencc link without OpenCC.
add_library(libopencc INTERFACE)
target_include_directories(libopencc INTERFACE ${CMAKE_CURRENT_SOURCE_DIR}/opencc_stub)

# core/: build sebtype-logic, sebtype-pinyin, sebtype-japanese, sebtype-japanese-model, sebtype-english, sebtype-chinese.
set(SEBTYPE_MOZC OFF CACHE BOOL "" FORCE)
set(SEBTYPE_PINYIN ON CACHE BOOL "" FORCE)
set(SEBTYPE_WUBI OFF CACHE BOOL "" FORCE)
set(SEBTYPE_JAPANESE ON CACHE BOOL "" FORCE)
set(SEBTYPE_JAPANESE_MODEL ON CACHE BOOL "" FORCE)
set(SEBTYPE_TESTS OFF CACHE BOOL "" FORCE)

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
add_subdirectory(${LLAMA_DIR} ${NATIVE_BUILD_DIR}/llama EXCLUDE_FROM_ALL)
set(BUILD_SHARED_LIBS OFF)

add_subdirectory(${SEBTYPE_CORE_DIR} ${NATIVE_BUILD_DIR}/core)

add_library(sebtype SHARED sebtype_jni.cpp)
set_target_properties(sebtype PROPERTIES CXX_STANDARD 20 CXX_STANDARD_REQUIRED ON)
target_link_libraries(sebtype PRIVATE sebtype-logic sebtype-pinyin sebtype-japanese sebtype-japanese-model sebtype-english sebtype-chinese ggml c++_static log android)  # android: ATrace (english.cpp, chinese.cpp, japanese_model.cpp)
target_link_options(sebtype PRIVATE
    -Wl,--gc-sections
    -Wl,--as-needed
    -Wl,-z,max-page-size=16384
    -Wl,--exclude-libs,ALL
    -flto
)
