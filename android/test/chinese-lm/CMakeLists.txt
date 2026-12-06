# The Chinese harness (#259, #564): zhbench, core/'s zero-GPL PinyinEngine (core/src/pinyin*.cpp over
# data/chinese/zh.dict) and SebType's Chinese model on llama.cpp (LLAMA_DIR, engines/sebtype-lm/fetch-llama.sh).
# Zero librime or external OpenCC dependency (opencc_stub delegates s2t/t2s to PinyinEngine's zh.dict tables).
cmake_minimum_required(VERSION 3.22)
project(chinese_harness C CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_C_FLAGS_RELEASE "-O3 -DNDEBUG")
set(CMAKE_CXX_FLAGS_RELEASE "-O3 -DNDEBUG")
# x86-64-v3 (AVX2) lets ggml use SIMD, as it uses NEON on the phone; the English harness does the same.
add_compile_options(-march=x86-64-v3)

foreach(off LLAMA_BUILD_TESTS LLAMA_BUILD_TOOLS LLAMA_BUILD_EXAMPLES LLAMA_BUILD_SERVER LLAMA_CURL
            BUILD_SHARED_LIBS GGML_NATIVE GGML_OPENMP GGML_AVX512 GGML_BACKEND_DL)
  set(${off} OFF CACHE BOOL "" FORCE)
endforeach()
foreach(on GGML_AVX GGML_AVX2 GGML_FMA GGML_F16C GGML_BMI2)
  set(${on} ON CACHE BOOL "" FORCE)
endforeach()
add_subdirectory(${LLAMA_DIR} llama EXCLUDE_FROM_ALL)

# The model's loader and core/'s Chinese engine around PinyinEngine, as the keyboard builds them (#264, #564).
set(CORE ${CMAKE_CURRENT_SOURCE_DIR}/../../../core)
set(OPENCC_STUB ${CMAKE_CURRENT_SOURCE_DIR}/../../native/src/main/cpp/opencc_stub)
add_subdirectory(${CORE}/../engines/sebtype-lm sebtype-lm)
add_executable(zhbench
  src/main.cpp
  ${CORE}/src/pager.cpp
  ${CORE}/src/chinese.cpp
  ${CORE}/src/pinyin_dict.cpp
  ${CORE}/src/pinyin_lattice.cpp
  ${CORE}/src/pinyin_store.cpp
  ${CORE}/src/pinyin.cpp)
target_include_directories(zhbench PRIVATE ${CORE}/include ${OPENCC_STUB})
target_link_libraries(zhbench PRIVATE sebtype_zh_lm pthread)

add_executable(zh_lm_test src/zh_lm_test.cpp)
target_link_libraries(zh_lm_test PRIVATE sebtype_zh_lm pthread)
