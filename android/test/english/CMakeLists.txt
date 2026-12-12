# The English harness's host executables (#231, #789); bench.sh configures it.
#   english-core:    SebType's full English engine (core/src/english.cpp) on data/en-dict/en_US.dict + sebtype-lm.
#   english-sebtype: direct SebType decoder + sebtype-lm driver (supports SEBTYPE_LM_DUMP for tools/english-lm/dev.sh).
cmake_minimum_required(VERSION 3.22)
project(english_harness C CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
# Run at -O3 as in the app. sebtype-rt dispatches AVX2/scalar at runtime.
set(CMAKE_C_FLAGS_RELEASE "-O3 -DNDEBUG")
set(CMAKE_CXX_FLAGS_RELEASE "-O3 -DNDEBUG")
add_compile_options(-fexceptions -DHAVE_PTHREAD)

add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../../engines/sebtype-lm sebtype-lm)

set(SEBTYPE_ENGLISH ON CACHE BOOL "" FORCE)
set(SEBTYPE_TESTS OFF CACHE BOOL "" FORCE)
add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../../core core)

add_executable(english-core src/main.cpp src/core.cpp)
target_link_libraries(english-core PRIVATE sebtype-english pthread)

add_executable(english-sebtype src/main.cpp src/sebtype.cpp)
target_include_directories(english-sebtype PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/../../../core/src)
target_link_libraries(english-sebtype PRIVATE sebtype-english sebtype_lm pthread)
