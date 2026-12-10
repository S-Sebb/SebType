# The English harness's host executables (#231, #789); bench.sh configures it.
#   english-core:    SebType's full English engine (core/src/english.cpp) on data/en-dict/en_US.dict + sebtype-lm.
#   english-sebtype: direct SebType decoder + sebtype-lm driver (supports SEBTYPE_LM_DUMP for tools/english-lm/dev.sh).
cmake_minimum_required(VERSION 3.22)
project(english_harness C CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
# Run at -O3 as in the app. x86-64-v3 (AVX2) lets ggml use SIMD, as it uses NEON on the phone.
set(CMAKE_C_FLAGS_RELEASE "-O3 -DNDEBUG")
set(CMAKE_CXX_FLAGS_RELEASE "-O3 -DNDEBUG")
add_compile_options(-march=x86-64-v3 -fexceptions -DHAVE_PTHREAD)

if(NOT LLAMA_DIR)
  message(FATAL_ERROR "LLAMA_DIR: llama.cpp checkout (engines/sebtype-lm/fetch-llama.sh)")
endif()

foreach(off LLAMA_BUILD_TESTS LLAMA_BUILD_TOOLS LLAMA_BUILD_EXAMPLES LLAMA_BUILD_SERVER LLAMA_CURL
            BUILD_SHARED_LIBS GGML_NATIVE GGML_OPENMP GGML_AVX512 GGML_BACKEND_DL)
  set(${off} OFF CACHE BOOL "" FORCE)
endforeach()
foreach(on GGML_AVX GGML_AVX2 GGML_FMA GGML_F16C GGML_BMI2)
  set(${on} ON CACHE BOOL "" FORCE)
endforeach()

add_subdirectory(${LLAMA_DIR} llama EXCLUDE_FROM_ALL)
add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../../engines/sebtype-lm sebtype-lm)

set(SEBTYPE_ENGLISH ON CACHE BOOL "" FORCE)
set(SEBTYPE_TESTS OFF CACHE BOOL "" FORCE)
add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../../core core)

add_executable(english-core src/main.cpp src/core.cpp)
target_link_libraries(english-core PRIVATE sebtype-english pthread)

add_executable(english-sebtype src/main.cpp src/sebtype.cpp)
target_include_directories(english-sebtype PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/../../../core/src)
target_link_libraries(english-sebtype PRIVATE sebtype-english sebtype_lm pthread)
