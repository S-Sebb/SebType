# SebType on Windows: the text services (sebtype.dll for 中文 / 日本語 and sebtype-en.dll for
# standalone English passthrough, #855) and their unit tests. The server (sebtype-server.exe) is
# built in pure Rust via Cargo from crates/sebtype-win-server (#870 Phase 4A).
#   cmake -S windows -B build -DSEBTYPE_ICONS=<make_icons.py's output>
# A 32-bit build for 32-bit apps takes -DSEBTYPE_TIP_ONLY=ON: the text services alone; sebtype.dll
# reaches the 64-bit server over its named pipe.
cmake_minimum_required(VERSION 3.20)
project(sebtype-windows CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
# The C++ runtime inside each file: the DLL loads into every app, which may not have Visual C++'s.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

option(SEBTYPE_TIP_ONLY "Build only the text service" OFF)
set(SEBTYPE_ICONS "" CACHE PATH "The tray icons, from make_icons.py")

add_compile_definitions(UNICODE _UNICODE NOMINMAX WIN32_LEAN_AND_MEAN)
if(MSVC)
  add_compile_options(/utf-8 /W3)
  # Parallelize .cpp compilation within each .vcxproj under MSBuild (#727).
  list(APPEND CMAKE_VS_GLOBALS UseMultiToolTask=true EnforceProcessCountAcrossBuilds=true)
endif()

# The text services: sebtype.dll (中文 / 日本語) and sebtype-en.dll (standalone English passthrough, #855).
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

configure_file(src/tip/sebtype-en.rc.in ${CMAKE_CURRENT_BINARY_DIR}/sebtype-en.rc @ONLY)
add_library(sebtype-en SHARED src/tip/en_dll.cpp src/tip/sebtype-en.def ${CMAKE_CURRENT_BINARY_DIR}/sebtype-en.rc)
set_target_properties(sebtype-en PROPERTIES PREFIX "")
target_include_directories(sebtype-en PRIVATE src/tip ../core/include)
target_link_libraries(sebtype-en PRIVATE user32 advapi32 ole32 oleaut32 uuid)
if(NOT MSVC)
  target_link_options(sebtype-en PRIVATE -static)
endif()

# The candidate window's layout (tested without a screen), tray menu/path/tooltip helpers, and
# C++ TIP named-pipe client/framing tests (windows/build.ps1 runs all three alongside Rust server tests).
if(NOT SEBTYPE_TIP_ONLY)
  add_executable(candidate-layout-test test/candidate_layout_test.cpp src/tip/candidate_layout.cpp)
  target_include_directories(candidate-layout-test PRIVATE src/tip ../core/include)
  add_executable(tray-util-test test/tray_util_test.cpp)
  target_include_directories(tray-util-test PRIVATE src/tip ../core/include)
  target_link_libraries(tray-util-test PRIVATE user32 advapi32)
  add_executable(pipe-test test/pipe_test.cpp)
  target_include_directories(pipe-test PRIVATE src ../core/include)
endif()
