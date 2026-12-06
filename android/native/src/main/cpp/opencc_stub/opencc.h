// SebType Android: no-op OpenCC C header for core/src/chinese.cpp, which delegates Traditional/Simplified
// conversion to PinyinEngine's built-in zh.dict OpenCC tables when ChineseModelPaths::opencc is empty.
// Apache-2.0, SebType.
#pragma once

#include <cstddef>

using opencc_t = void *;

inline opencc_t opencc_open(const char *) { return reinterpret_cast<opencc_t>(-1); }
inline int opencc_close(opencc_t) { return 0; }
inline char *opencc_convert_utf8(opencc_t, const char *, size_t) { return nullptr; }
inline void opencc_convert_utf8_free(char *) {}
