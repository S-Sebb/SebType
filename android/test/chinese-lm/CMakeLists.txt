# The Chinese harness (#259, #564, #790): zhbench, core/'s zero-GPL PinyinEngine (core/src/pinyin*.cpp over
# data/chinese/zh.dict) and SebType's Chinese model on sebtype-rt (engines/sebtype-lm/rt).
# Zero external engine dependencies (s2t/t2s uses PinyinEngine's built-in zh.dict tables).
cmake_minimum_required(VERSION 3.22)
project(chinese_harness C CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_C_FLAGS_RELEASE "-O3 -DNDEBUG")
set(CMAKE_CXX_FLAGS_RELEASE "-O3 -DNDEBUG")

# The model's loader and core/'s Chinese engine around PinyinEngine, as the keyboard builds them (#264, #564).
set(CORE ${CMAKE_CURRENT_SOURCE_DIR}/../../../core)
add_subdirectory(${CORE}/../engines/sebtype-lm sebtype-lm)
add_executable(zhbench
  src/main.cpp
  ${CORE}/src/core.cpp
  ${CORE}/src/pager.cpp
  ${CORE}/src/recent_context.cpp
  ${CORE}/src/chinese.cpp
  ${CORE}/src/pinyin_dict.cpp
  ${CORE}/src/pinyin_lattice.cpp
  ${CORE}/src/pinyin_store.cpp
  ${CORE}/src/pinyin.cpp)
target_include_directories(zhbench PRIVATE ${CORE}/include)
target_link_libraries(zhbench PRIVATE sebtype_zh_lm pthread)

add_executable(zh_lm_test src/zh_lm_test.cpp)
target_link_libraries(zh_lm_test PRIVATE sebtype_zh_lm pthread)
