# sebtype-lm-window (window.cpp): the model's context window in long text, cost and quality (#359).
# sebtype-zh-keys (zh_keys.cpp): the Chinese model's jobs, timed one by one (#264), on sebtype-rt.
cmake_minimum_required(VERSION 3.22)
project(sebtype_lm_bench C CXX)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/.. sebtype-lm)
add_executable(sebtype-lm-window window.cpp)
target_link_libraries(sebtype-lm-window PRIVATE sebtype_lm pthread)
add_executable(sebtype-zh-keys zh_keys.cpp)
target_link_libraries(sebtype-zh-keys PRIVATE sebtype_zh_lm)
