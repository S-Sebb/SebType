// SebType on Windows: TSF CLSIDs, language profile GUIDs, and taskbar input-mode button GUID shared by
// sebtype.dll (中文 / 日本語) and sebtype-en.dll (English passthrough). Apache-2.0, SebType.
#pragma once

#include <windows.h>
#include <msctf.h>

namespace sebtype::win {

// {D4E5C593-4F73-475F-936C-0E29A6FE7A02} — 中文 and 日本語 text service (sebtype.dll).
inline constexpr GUID kClsid = {0xd4e5c593, 0x4f73, 0x475f, {0x93, 0x6c, 0x0e, 0x29, 0xa6, 0xfe, 0x7a, 0x02}};
// {5F3A9C1E-2B74-4D8A-9E61-7C4B8A1D3E05} — English zero-overhead passthrough text service (sebtype-en.dll, #846, #855).
inline constexpr GUID kClsidEn = {0x5f3a9c1e, 0x2b74, 0x4d8a, {0x9e, 0x61, 0x7c, 0x4b, 0x8a, 0x1d, 0x3e, 0x05}};
// English (en-US), 中文 (zh-CN), and 日本語 (ja-JP), the three profiles Windows lists and Win+Space switches between.
inline constexpr GUID kProfileEn = {0x9c6e4d12, 0x7a3b, 0x4e8f, {0xb2, 0x51, 0x3d, 0x8c, 0x6f, 0x9e, 0x1a, 0x42}};
inline constexpr GUID kProfileZh = {0x8aa7ddac, 0xa4b8, 0x4437, {0x9c, 0x0b, 0x86, 0x98, 0x87, 0x9e, 0xc9, 0x87}};
inline constexpr GUID kProfileJa = {0xb148fb02, 0xc235, 0x45d6, {0x99, 0x6c, 0x67, 0x2c, 0x78, 0x3e, 0xcd, 0x48}};
// The composition's display attributes: being typed, and the segment being converted.
inline constexpr GUID kAttrInput = {0x4bcfd6dc, 0xe2ab, 0x4cf0, {0x92, 0xef, 0x1f, 0x7b, 0x18, 0xa2, 0xeb, 0x88}};
inline constexpr GUID kAttrTarget = {0x8d3f6ec2, 0x5a30, 0x4fae, {0xb7, 0xd1, 0xd0, 0x90, 0x83, 0x9d, 0x4d, 0x28}};
// GUID_LBI_INPUTMODE: the taskbar's input indicator shows the button with this id; Windows' headers don't name it.
inline constexpr GUID kLbiInputMode = {0x2c77a81e, 0x41cc, 0x4178, {0xa3, 0xa7, 0x5f, 0x8a, 0x98, 0x75, 0x68, 0xe6}};

inline constexpr LANGID kLangEn = MAKELANGID(LANG_ENGLISH, SUBLANG_ENGLISH_US);
inline constexpr LANGID kLangZh = MAKELANGID(LANG_CHINESE, SUBLANG_CHINESE_SIMPLIFIED);
inline constexpr LANGID kLangJa = MAKELANGID(LANG_JAPANESE, SUBLANG_JAPANESE_JAPAN);

}  // namespace sebtype::win
