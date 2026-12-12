# libsebtype.so, the phone's native library (#191, #564, #565, #789): core/ with SebType's own zero-GPL
# Chinese Pinyin engine (sebtype-pinyin over mmapped zh.dict), Chinese LM (sebtype-chinese), Japanese
# KanaKanji engine (sebtype-japanese over mmapped ja.dict), Japanese LM (sebtype-japanese-model), English
# (sebtype-english over mmapped en_US.dict + SebType's model on sebtype-rt), and the JNI glue NativeCore.kt calls.
cmake_minimum_required(VERSION 3.22)
project(sebtype-native CXX C)

set(CMAKE_BUILD_TYPE Release)
set(BUILD_TEST OFF)
set(BUILD_STATIC ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

# SebType (#223): core/'s build outputs go to a folder of the same relative path in every checkout, not
# AGP's .cxx/<hash>/, whose hash differs per checkout. Their paths are compiler arguments (-I), so in
# .cxx/<hash>/ every new worktree missed sccache, and they went into the debug info and build ID.
get_filename_component(NATIVE_BUILD_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../../build/native-cmake/${ANDROID_ABI}" ABSOLUTE)

set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)

# core/: build sebtype-logic, sebtype-pinyin, sebtype-japanese, sebtype-japanese-model, sebtype-english, sebtype-chinese.
# sebtype-rt compiles both baseline NEON and ARMv8.2-A+dotprod kernels with runtime HWCAP_ASIMDDP dispatch.
set(SEBTYPE_PINYIN ON CACHE BOOL "" FORCE)
set(SEBTYPE_WUBI OFF CACHE BOOL "" FORCE)
set(SEBTYPE_JAPANESE ON CACHE BOOL "" FORCE)
set(SEBTYPE_JAPANESE_MODEL ON CACHE BOOL "" FORCE)
set(SEBTYPE_TESTS OFF CACHE BOOL "" FORCE)

add_subdirectory(${SEBTYPE_CORE_DIR} ${NATIVE_BUILD_DIR}/core)

add_library(sebtype SHARED sebtype_jni.cpp)
set_target_properties(sebtype PROPERTIES CXX_STANDARD 20 CXX_STANDARD_REQUIRED ON)
target_link_libraries(sebtype PRIVATE sebtype-logic sebtype-pinyin sebtype-japanese sebtype-japanese-model sebtype-english sebtype-chinese c++_static log android)  # android: ATrace (english.cpp, chinese.cpp, japanese_model.cpp)
target_link_options(sebtype PRIVATE
    -Wl,--gc-sections
    -Wl,--as-needed
    -Wl,-z,max-page-size=16384
    -Wl,--exclude-libs,ALL
    -flto
)
