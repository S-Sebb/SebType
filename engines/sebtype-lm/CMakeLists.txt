# SebType's model loaders (Apache-2.0) on llama.cpp (MIT): English's, Chinese's, and Japanese's.
# The parent adds llama.cpp first (fetch-llama.sh fetches it), so the `llama` target exists.
add_library(sebtype_lm STATIC sebtype_lm.cpp)
target_include_directories(sebtype_lm PUBLIC ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(sebtype_lm PUBLIC llama)
add_library(sebtype_zh_lm STATIC zh_lm.cpp)
target_include_directories(sebtype_zh_lm PUBLIC ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(sebtype_zh_lm PUBLIC llama)
add_library(sebtype_ja_lm STATIC ja_lm.cpp)
target_include_directories(sebtype_ja_lm PUBLIC ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(sebtype_ja_lm PUBLIC llama)
add_executable(ja_lm_test EXCLUDE_FROM_ALL ja_lm_test.cpp)
target_link_libraries(ja_lm_test PRIVATE sebtype_ja_lm)
