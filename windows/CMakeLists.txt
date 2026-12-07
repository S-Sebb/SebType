# SebType on Windows: the server (sebtype-server.exe, with SebType's own 中文 Pinyin/Wubi 86 engines and
# chinese.gguf, plus SebType's own 日本語 KanaKanjiEngine and japanese.gguf) and the text service (sebtype.dll).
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

# The server, with SebType's own 中文 Pinyin + Wubi 86 (#564, #738) and 日本語 KanaKanji (#565) engines.
if(NOT SEBTYPE_TIP_ONLY)
  # Build SebType's own zero-GPL Pinyin, Wubi 86, and Japanese engines (no Mozc / Protobuf).
  set(SEBTYPE_MOZC OFF CACHE BOOL "" FORCE)
  set(SEBTYPE_PINYIN ON CACHE BOOL "" FORCE)
  set(SEBTYPE_WUBI ON CACHE BOOL "" FORCE)
  set(SEBTYPE_JAPANESE ON CACHE BOOL "" FORCE)
  set(SEBTYPE_TESTS OFF CACHE BOOL "" FORCE)
  # 中文's and 日本語's models (#495, #565): use prebuilt llama.cpp static libs when supplied (cached by CI, #727),
  # otherwise build llama.cpp's source in LLAMA_DIR for any x64 CPU with AVX2 (the server checks).
  set(SEBTYPE_CHINESE_MODEL ON CACHE BOOL "" FORCE)
  set(SEBTYPE_JAPANESE_MODEL ON CACHE BOOL "" FORCE)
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

  add_executable(sebtype-server WIN32 src/server.cpp)
  target_link_libraries(sebtype-server PRIVATE
    sebtype-pinyin sebtype-wubi sebtype-chinese sebtype_zh_lm
    sebtype-japanese sebtype-japanese-model advapi32 shell32 ole32)
endif()
