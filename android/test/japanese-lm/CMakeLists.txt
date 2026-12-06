# The Japanese harness (#565): jabench, core/'s Mozc engine (core/src/mozc.cpp, mozc_inprocess.cpp)
# linked against SebType's in-process Mozc library (libsebtype-mozc.so), as SebType's Linux and Android
# builds run it. bench.sh configures and builds it in the pinned Fedora container on yanglab16.
cmake_minimum_required(VERSION 3.22)
project(japanese_harness C CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_C_FLAGS_RELEASE "-O3 -DNDEBUG")
set(CMAKE_CXX_FLAGS_RELEASE "-O3 -DNDEBUG")
add_compile_options(-march=x86-64-v3)

set(CORE ${CMAKE_CURRENT_SOURCE_DIR}/../../../core)
option(SEBTYPE_HARNESS_MOZC "Build Mozc support into jabench" ON)
set(SEBTYPE_MOZC_LIB "" CACHE FILEPATH "Path to libsebtype-mozc.so")

set(JABENCH_SRCS
  src/main.cpp
  ${CORE}/src/pager.cpp
  ${CORE}/src/ja_dict.cpp
  ${CORE}/src/ja_romaji.cpp
  ${CORE}/src/ja_store.cpp
  ${CORE}/src/ja_lattice.cpp
  ${CORE}/src/japanese.cpp)
set(JABENCH_INCS ${CORE}/include ${CORE}/src)
set(JABENCH_LIBS pthread)

if(SEBTYPE_HARNESS_MOZC)
  find_package(Protobuf REQUIRED)
  if(NOT SEBTYPE_MOZC_LIB)
    message(FATAL_ERROR "SEBTYPE_MOZC_LIB must point to libsebtype-mozc.so (or pass -DSEBTYPE_HARNESS_MOZC=OFF)")
  endif()
  get_filename_component(SEBTYPE_MOZC_DIR "${SEBTYPE_MOZC_LIB}" DIRECTORY)
  set(MOZC_SRC ${CMAKE_CURRENT_SOURCE_DIR}/../../../engines/mozc/src)
  set(MOZC_PROTOS
    protocol/commands.proto
    protocol/candidate_window.proto
    protocol/config.proto
    protocol/engine_builder.proto)

  set(PROTO_OUT ${CMAKE_CURRENT_BINARY_DIR}/proto)
  set(PROTO_SRCS)
  foreach(p ${MOZC_PROTOS})
    string(REGEX REPLACE "\\.proto$" "" base ${p})
    list(APPEND PROTO_SRCS ${PROTO_OUT}/${base}.pb.cc)
    add_custom_command(OUTPUT ${PROTO_OUT}/${base}.pb.cc ${PROTO_OUT}/${base}.pb.h
      COMMAND ${CMAKE_COMMAND} -E make_directory ${PROTO_OUT}
      COMMAND protobuf::protoc --cpp_out=${PROTO_OUT} -I ${MOZC_SRC} ${MOZC_SRC}/${p}
      DEPENDS ${MOZC_SRC}/${p})
  endforeach()

  list(APPEND JABENCH_SRCS
    ${CORE}/src/mozc.cpp
    ${CORE}/src/mozc_inprocess.cpp
    ${CORE}/src/mozc_learned.cpp
    ${PROTO_SRCS})
  list(APPEND JABENCH_INCS ${PROTO_OUT})
  list(APPEND JABENCH_LIBS protobuf::libprotobuf "${SEBTYPE_MOZC_LIB}")
endif()

add_executable(jabench ${JABENCH_SRCS})
target_include_directories(jabench PRIVATE ${JABENCH_INCS})
target_link_libraries(jabench PRIVATE ${JABENCH_LIBS})
if(SEBTYPE_HARNESS_MOZC)
  target_compile_definitions(jabench PRIVATE SEBTYPE_HARNESS_MOZC=1)
  set_target_properties(jabench PROPERTIES BUILD_RPATH "${SEBTYPE_MOZC_DIR}")
endif()

# Tiny LD_PRELOAD shim that freezes wall-clock time (CLOCK_REALTIME / gettimeofday / time) to
# 2025-01-01T00:00:00Z while leaving CLOCK_MONOTONIC untouched for real latency timing, so Mozc's
# DateRewriter ("きょう", "いま") produces 100% reproducible candidates across runs (#565).
add_library(fixed_clock SHARED src/fixed_clock.c)
target_link_libraries(fixed_clock PRIVATE dl)
