// SebType core: mmapped English binary lexicon (en_US.dict) and in-memory user trie. Apache-2.0, SebType.
#pragma once

#include "en_unicode.h"

#include <cstddef>
#include <cstdint>
#include <limits>
#include <string>
#include <string_view>
#include <type_traits>
#include <vector>

namespace sebtype::en {

inline constexpr int kMaxWordLength = 48;
inline constexpr uint32_t kNoOffset = std::numeric_limits<uint32_t>::max();

struct ShortcutTarget {
  std::string word;
  uint8_t freq = 0;  // 0..15; 15 = whitelist (autocorrectable)
  bool isWhitelist() const { return freq == 15; }
};

struct WordInfo {
  bool found = false;
  uint8_t freq = 0;  // 0..255
  bool notAWord = false;
  bool offensive = false;
  std::vector<ShortcutTarget> shortcuts;
};

struct NodeView {
  uint32_t nodeOffset = kNoOffset;       // unique handle for this node
  uint32_t childrenOffset = kNoOffset;   // child array handle (kNoOffset if none)
  uint32_t shortcutsOffset = kNoOffset;  // shortcuts handle (kNoOffset if none)
  char32_t chars[kMaxWordLength]{};
  uint8_t charCount = 0;
  uint8_t freq = 0;
  bool terminal = false;
  bool notAWord = false;
  bool offensive = false;
};

// Zero-copy mmapped reader for SebType's en_US.dict (format 202 radix trie).
class EnDict {
 public:
  EnDict() = default;
  ~EnDict();
  EnDict(const EnDict &) = delete;
  EnDict &operator=(const EnDict &) = delete;

  bool openFile(const std::string &path, int64_t offset = 0, int64_t length = 0);
  bool openBuffer(std::vector<uint8_t> bytes);
  void close();

  bool valid() const { return valid_; }
  uint32_t rootChildrenOffset() const { return valid_ && bodySize_ > 0 ? 0u : kNoOffset; }

  WordInfo lookup(std::u32string_view cps) const;
  bool has(std::string_view utf8) const;
  bool offensive(std::string_view utf8) const;

  bool readNode(uint32_t nodeOffset, NodeView &out) const;
  void readShortcuts(uint32_t shortcutsOffset, std::vector<ShortcutTarget> &out) const;

  // Iterates all children in the radix node array at arrayOffset; fn(const NodeView &).
  // Return false from fn to stop early.
  template <typename Fn>
  void forEachChild(uint32_t arrayOffset, Fn &&fn) const {
    if (!valid_ || arrayOffset == kNoOffset || arrayOffset >= bodySize_) return;
    size_t pos = arrayOffset;
    uint32_t count = body_[pos++];
    if (count & 0x80u) {
      if (pos >= bodySize_) return;
      count = ((count & 0x7Fu) << 8) | body_[pos++];
    }
    NodeView node;
    for (uint32_t i = 0; i < count; ++i) {
      size_t nextPos = pos;
      if (!parseNodeAt(pos, node, nextPos)) return;
      pos = nextPos;
      if constexpr (std::is_same_v<std::invoke_result_t<Fn, const NodeView &>, bool>) {
        if (!fn(node)) return;
      } else {
        fn(node);
      }
    }
  }

 private:
  bool parseMapped(const uint8_t *base, size_t size);
  bool readChar(size_t &pos, char32_t &out, bool useTable) const;
  bool readString(size_t &pos, char32_t *out, uint8_t &outLen, bool useTable) const;
  bool parseNodeAt(size_t pos, NodeView &out, size_t &nextPos) const;

  std::vector<uint8_t> owned_;
  void *mapBase_ = nullptr;
  size_t mapSize_ = 0;
#ifdef _WIN32
  void *fileHandle_ = nullptr;
  void *mapHandle_ = nullptr;
#endif
  const uint8_t *data_ = nullptr;
  size_t size_ = 0;
  const uint8_t *body_ = nullptr;
  size_t bodySize_ = 0;
  std::vector<char32_t> codePointTable_;
  bool valid_ = false;
};

// Lightweight in-memory trie (used by EnHistoryStore and EnPersonalStore) exposing the same
// traversal interface as EnDict so the spatial and T9 decoders run identically across all lexicons.
class MemoryTrie {
 public:
  MemoryTrie() { clear(); }

  void clear() {
    nodes_.clear();
    nodes_.push_back(Node{});  // node 0 = virtual root
  }

  bool empty() const { return nodes_.size() <= 1; }
  uint32_t rootChildrenOffset() const { return nodes_.size() > 1 ? 0u : kNoOffset; }

  // Inserts or updates a word entry (replaces shortcuts when replaceShortcuts is true, otherwise appends).
  void put(std::u32string_view cps, uint8_t freq, bool notAWord, std::vector<ShortcutTarget> shortcuts = {},
           bool replaceShortcuts = true);
  bool removeWord(std::u32string_view cps);

  WordInfo lookup(std::u32string_view cps) const;
  bool has(std::string_view utf8) const;

  bool readNode(uint32_t nodeOffset, NodeView &out) const;
  void readShortcuts(uint32_t shortcutsOffset, std::vector<ShortcutTarget> &out) const;

  template <typename Fn>
  void forEachChild(uint32_t parentIdx, Fn &&fn) const {
    if (parentIdx == kNoOffset || parentIdx >= nodes_.size()) return;
    NodeView view;
    for (uint32_t childIdx : nodes_[parentIdx].children) {
      fillView(childIdx, view);
      if constexpr (std::is_same_v<std::invoke_result_t<Fn, const NodeView &>, bool>) {
        if (!fn(view)) return;
      } else {
        fn(view);
      }
    }
  }

 private:
  struct Node {
    char32_t cp = 0;
    uint8_t freq = 0;
    bool terminal = false;
    bool notAWord = false;
    std::vector<uint32_t> children;
    std::vector<ShortcutTarget> shortcuts;
  };

  void fillView(uint32_t idx, NodeView &out) const;

  std::vector<Node> nodes_;
};

}  // namespace sebtype::en
