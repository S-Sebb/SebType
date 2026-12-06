# SebType on Windows: the server (sebtype-server.exe, with SebType's own 中文 Pinyin/Wubi 86 engines and
# chinese.gguf) and the text service (sebtype.dll). The server runs Mozc from sebtype-mozc.dll
# (pc/windows/mozc/build.ps1), installed beside it.
#   cmake -S windows -B build -DSEBTYPE_ICONS=<make_icons.py's output> -DLLAMA_PREBUILT=<prebuilt llama.cpp>
# A 32-bit build for 32-bit apps takes -DSEBTYPE_TIP_ONLY=ON: the text service alone; it reaches the 64-bit
# server over its pipe.
cmake_minimum_required(VERSION 3.20)
project(sebtype-windows CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
# The C++ runtime inside each file: the DLL loads into every app, which may not have Visual C++'s.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

option(SEBTYPE_TIP_ONLY "Build only the text service" OFF)
set(SEBTYPE_ICONS "" CACHE PATH "The tray icons, from make_icons.py")
set(LLAMA_PREBUILT "" CACHE PATH "Prebuilt llama.cpp (include/, lib/{llama,ggml,ggml-base,ggml-cpu}.lib)")

add_compile_definitions(UNICODE _UNICODE NOMINMAX WIN32_LEAN_AND_MEAN)
if(MSVC)
  add_compile_options(/utf-8 /W3)
  # Parallelize .cpp compilation within each .vcxproj under MSBuild (#727).
  list(APPEND CMAKE_VS_GLOBALS UseMultiToolTask=true EnforceProcessCountAcrossBuilds=true)
endif()

# The text service.
set(ICONS ${SEBTYPE_ICONS})
set(PIG ${CMAKE_CURRENT_SOURCE_DIR}/data/sebtype-logo.png)
configure_file(src/tip/sebtype.rc.in ${CMAKE_CURRENT_BINARY_DIR}/sebtype.rc @ONLY)
add_library(sebtype SHARED src/tip/dll.cpp src/tip/textservice.cpp src/tip/edit.cpp src/tip/candidate_window.cpp
  src/tip/candidate_layout.cpp src/tip/langbar.cpp src/tip/sebtype.def ${CMAKE_CURRENT_BINARY_DIR}/sebtype.rc)
set_target_properties(sebtype PROPERTIES PREFIX "")
target_include_directories(sebtype PRIVATE src/tip ../core/include)
target_link_libraries(sebtype PRIVATE d2d1 dwrite windowscodecs shcore shlwapi advapi32 ole32 oleaut32 uuid)
if(NOT MSVC)
  target_link_options(sebtype PRIVATE -static)
endif()

# The candidate window's layout (tested without a screen), pipe calls to a hanging server, and legacy Rime
# user data migration (windows/build.ps1 runs all three).
if(NOT SEBTYPE_TIP_ONLY)
  add_executable(candidate-layout-test test/candidate_layout_test.cpp src/tip/candidate_layout.cpp)
  target_include_directories(candidate-layout-test PRIVATE src/tip)
  add_executable(pipe-test test/pipe_test.cpp)
  target_include_directories(pipe-test PRIVATE src ../core/include)
endif()

# The server, with SebType's own 中文 Pinyin + Wubi 86 engines (#564, #738) and in-process Mozc (#233).
if(NOT SEBTYPE_TIP_ONLY)
  # sebtype-mozc.dll's import library, from the exports Bazel builds it with: the DLL itself isn't needed here.
  set(MOZC_DEF ${CMAKE_CURRENT_SOURCE_DIR}/../engines/mozc/src/sebtype/sebtype_mozc.def)
  set(MOZC_IMPLIB ${CMAKE_CURRENT_BINARY_DIR}/sebtype-mozc.lib)
  add_custom_command(OUTPUT ${MOZC_IMPLIB}
    COMMAND ${CMAKE_AR} /nologo /machine:x64 /def:${MOZC_DEF} /out:${MOZC_IMPLIB} DEPENDS ${MOZC_DEF})
  add_custom_target(sebtype-mozc-implib DEPENDS ${MOZC_IMPLIB})

  # Zero librime dependency: disable core's combined Rime+Mozc target (SEBTYPE_CJK) and build SebType's own
  # zero-GPL Pinyin + Wubi 86 engines alongside core's Mozc sources directly.
  set(SEBTYPE_CJK OFF CACHE BOOL "" FORCE)
  set(SEBTYPE_PINYIN ON CACHE BOOL "" FORCE)
  set(SEBTYPE_WUBI ON CACHE BOOL "" FORCE)
  set(SEBTYPE_JAPANESE OFF CACHE BOOL "" FORCE)
  set(SEBTYPE_TESTS OFF CACHE BOOL "" FORCE)
  # 中文's model (#495): use prebuilt llama.cpp static libs when supplied (cached by CI, #727),
  # otherwise build llama.cpp's source in LLAMA_DIR for any x64 CPU with AVX2 (the server checks).
  set(SEBTYPE_CHINESE_MODEL ON CACHE BOOL "" FORCE)
  set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
  if(LLAMA_PREBUILT)
    foreach(lib llama ggml ggml-base ggml-cpu)
      add_library(${lib} STATIC IMPORTED GLOBAL)
      set_target_properties(${lib} PROPERTIES IMPORTED_LOCATION "${LLAMA_PREBUILT}/lib/${lib}.lib")
    endforeach()
    set_target_properties(llama PROPERTIES
      INTERFACE_INCLUDE_DIRECTORIES "${LLAMA_PREBUILT}/include"
      INTERFACE_LINK_LIBRARIES "ggml;ggml-base;ggml-cpu")
  endif()
  add_subdirectory(../core core)

  add_executable(rime-migrate-test test/rime_migrate_test.cpp)
  target_include_directories(rime-migrate-test PRIVATE src ../core/src)
  target_link_libraries(rime-migrate-test PRIVATE sebtype-pinyin)

  find_package(Protobuf REQUIRED)
  set(MOZC_SRC ${CMAKE_CURRENT_SOURCE_DIR}/../engines/mozc/src)
  set(MOZC_PROTOS protocol/commands.proto protocol/candidate_window.proto protocol/config.proto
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
  add_library(sebtype-mozc-core STATIC
    ../core/src/mozc.cpp ../core/src/mozc_inprocess.cpp ../core/src/mozc_learned.cpp ${PROTO_SRCS})
  target_include_directories(sebtype-mozc-core PRIVATE ../core/src ${PROTO_OUT})
  target_link_libraries(sebtype-mozc-core PUBLIC sebtype-logic protobuf::libprotobuf ${MOZC_IMPLIB})
  add_dependencies(sebtype-mozc-core sebtype-mozc-implib)

  add_executable(sebtype-server WIN32 src/server.cpp)
  target_link_libraries(sebtype-server PRIVATE
    sebtype-pinyin sebtype-wubi sebtype-chinese sebtype_zh_lm sebtype-mozc-core advapi32 shell32 ole32 delayimp)
  # Mozc's DLL loads at the first 日本語 key, not with the server: 中文 alone doesn't map its dictionary.
  target_link_options(sebtype-server PRIVATE /DELAYLOAD:sebtype-mozc.dll)
endif()
