# SebType zero-external-dependency C++20/SIMD inference runtime (sebtype-rt, Apache-2.0).
# Builds standalone (`cmake -S engines/sebtype-lm/rt`) or as a subdirectory of engines/sebtype-lm.
cmake_minimum_required(VERSION 3.20)
if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR)
  project(sebtype_rt CXX)
  set(CMAKE_CXX_STANDARD 20)
  set(CMAKE_CXX_STANDARD_REQUIRED ON)
  set(CMAKE_POSITION_INDEPENDENT_CODE ON)
  option(SBLM_BUILD_TESTS "Build sebtype-rt unit tests and parity tool" ON)
  option(SBLM_BUILD_BENCH "Build sblm-bench benchmark binary" ON)
  enable_testing()
else()
  option(SBLM_BUILD_TESTS "Build sebtype-rt unit tests and parity tool" OFF)
  option(SBLM_BUILD_BENCH "Build sblm-bench benchmark binary" OFF)
endif()

option(SBLM_ARM_DOTPROD "Compile ARMv8.2-A+dotprod runtime-dispatched kernel TU on aarch64" ON)

find_package(Threads REQUIRED)

set(SBLM_RT_SOURCES
  sblm_threadpool.cpp
  sblm_tokenizer.cpp
  sblm_model.cpp
  kernels_scalar.cpp
)

# Detect target processor architecture safely (handles cross-compilation like Android NDK).
string(TOLOWER "${CMAKE_SYSTEM_PROCESSOR}" _sblm_proc)
set(_sblm_is_x64 OFF)
set(_sblm_is_arm64 OFF)
if(_sblm_proc MATCHES "^(x86_64|amd64)$" OR CMAKE_GENERATOR_PLATFORM MATCHES "^(x64|X64)$")
  set(_sblm_is_x64 ON)
elseif(_sblm_proc MATCHES "^(aarch64|arm64)$" OR ANDROID_ABI STREQUAL "arm64-v8a")
  set(_sblm_is_arm64 ON)
endif()

if(_sblm_is_x64)
  list(APPEND SBLM_RT_SOURCES kernels_avx2.cpp)
  if(MSVC)
    set_source_files_properties(kernels_avx2.cpp PROPERTIES COMPILE_OPTIONS "/arch:AVX2")
  else()
    set_source_files_properties(kernels_avx2.cpp PROPERTIES COMPILE_OPTIONS "-mavx2;-mfma;-mf16c")
  endif()
elseif(_sblm_is_arm64)
  list(APPEND SBLM_RT_SOURCES kernels_neon.cpp)
  if(SBLM_ARM_DOTPROD)
    list(APPEND SBLM_RT_SOURCES kernels_neon_dotprod.cpp)
    set_source_files_properties(kernels_neon_dotprod.cpp PROPERTIES
      COMPILE_OPTIONS "-march=armv8.2-a+dotprod"
      COMPILE_DEFINITIONS "SBLM_ENABLE_ARM_DOTPROD=1")
  endif()
endif()

add_library(sebtype_rt STATIC ${SBLM_RT_SOURCES})
target_compile_features(sebtype_rt PUBLIC cxx_std_20)
target_include_directories(sebtype_rt PUBLIC ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(sebtype_rt PUBLIC Threads::Threads)
if(_sblm_is_arm64 AND SBLM_ARM_DOTPROD)
  target_compile_definitions(sebtype_rt PRIVATE SBLM_ENABLE_ARM_DOTPROD=1)
endif()
if(MSVC)
  target_compile_options(sebtype_rt PRIVATE /W4)
else()
  target_compile_options(sebtype_rt PRIVATE -Wall -Wextra)
endif()

if(CMAKE_SOURCE_DIR STREQUAL CMAKE_CURRENT_SOURCE_DIR)
  add_library(sebtype_zh_lm STATIC ../zh_lm.cpp)
  target_include_directories(sebtype_zh_lm PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/..)
  target_link_libraries(sebtype_zh_lm PUBLIC sebtype_rt)

  add_library(sebtype_ja_lm STATIC ../ja_lm.cpp)
  target_include_directories(sebtype_ja_lm PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/..)
  target_link_libraries(sebtype_ja_lm PUBLIC sebtype_rt)

  add_library(sebtype_lm STATIC ../sebtype_lm.cpp)
  target_include_directories(sebtype_lm PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/..)
  target_link_libraries(sebtype_lm PUBLIC sebtype_rt)

  if(MSVC)
    target_compile_options(sebtype_zh_lm PRIVATE /W4)
    target_compile_options(sebtype_ja_lm PRIVATE /W4)
    target_compile_options(sebtype_lm PRIVATE /W4)
  else()
    target_compile_options(sebtype_zh_lm PRIVATE -Wall -Wextra)
    target_compile_options(sebtype_ja_lm PRIVATE -Wall -Wextra)
    target_compile_options(sebtype_lm PRIVATE -Wall -Wextra)
  endif()

  if(SBLM_BUILD_TESTS)
    add_executable(sblm-rt-test sblm_rt_test.cpp)
    target_link_libraries(sblm-rt-test PRIVATE sebtype_zh_lm sebtype_ja_lm sebtype_lm)
    if(MSVC)
      target_compile_options(sblm-rt-test PRIVATE /W4)
    else()
      target_compile_options(sblm-rt-test PRIVATE -Wall -Wextra)
    endif()
    add_test(NAME sblm-rt-test COMMAND sblm-rt-test)

    add_executable(sblm-parity sblm_parity.cpp)
    target_link_libraries(sblm-parity PRIVATE sebtype_zh_lm sebtype_ja_lm sebtype_lm)
    if(MSVC)
      target_compile_options(sblm-parity PRIVATE /W4)
    else()
      target_compile_options(sblm-parity PRIVATE -Wall -Wextra)
    endif()
  endif()

  if(SBLM_BUILD_BENCH)
    add_executable(sblm-bench sblm_bench.cpp)
    target_link_libraries(sblm-bench PRIVATE sebtype_zh_lm)
    if(MSVC)
      target_compile_options(sblm-bench PRIVATE /W4)
    else()
      target_compile_options(sblm-bench PRIVATE -Wall -Wextra)
    endif()
  endif()
endif()
