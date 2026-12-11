// SebType zero-dependency inference runtime (sebtype-rt): parity CLI for Python-vs-C++ verification.
// Apache-2.0, SebType.
//
// Modes:
//   sblm-parity --logits MODEL.sblm OUT_BIN [THREADS]
//       Reads token ID lines from stdin; runs batched prefill AND sequential decode;
//       writes float32 logits [T, V] for each line sequentially to OUT_BIN and prints tree-vs-seq max diff.
//   sblm-parity --tree MODEL.sblm
//       Reads "PREFIX_IDS | BRANCH1_IDS | BRANCH2_IDS | ..." on stdin; evaluates as a shared KV-tree
//       and compares every node against independent sequential decode.
//   sblm-parity --tokenize MODEL.sblm [--bos]
//       Reads UTF-8 lines on stdin; prints space-separated token IDs.
//   sblm-parity --zh-score MODEL.sblm [THREADS]
//       Reads "CTX\tTYPED\tCAND1|CAND2|..." lines; prints tab-separated score() logProbs.
//   sblm-parity --zh-plain MODEL.sblm [THREADS]
//       Reads "CTX\tCAND1|CAND2|..." lines; prints tab-separated plain() logProbs.
//   sblm-parity --zh-gen MODEL.sblm WIDTH MAXCHARS [THREADS]
//       Reads "CTX\tTYPED" lines; prints "TEXT:LOGPROB\t..." from generate().
//   sblm-parity --zh-next MODEL.sblm N [THREADS]
//       Reads "CTX" lines; prints "TEXT:LOGPROB\t..." from nextWords().
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <iostream>
#include <sstream>
#include <string>
#include <vector>

#include "sblm_en_lm.h"
#include "sblm_ja_lm.h"
#include "sblm_model.h"
#include "sblm_zh_lm.h"

namespace {

std::vector<int> parseIds(const std::string &s) {
    std::vector<int> out;
    std::istringstream iss(s);
    int v = 0;
    while (iss >> v) out.push_back(v);
    return out;
}

std::vector<std::string> splitPipe(const std::string &s) {
    std::vector<std::string> out;
    std::stringstream ss(s);
    std::string item;
    while (std::getline(ss, item, '|')) out.push_back(item);
    return out;
}

int modeLogits(const std::string &modelPath, const std::string &outPath, int threads) {
    sblm::Model model;
    if (!model.openFile(modelPath)) {
        std::fprintf(stderr, "Failed to open %s\n", modelPath.c_str());
        return 1;
    }
    const int V = model.tokenizer().vocabSize();
    sblm::Session sessBatch(model, threads, false, 512);
    sblm::Session sessSeq(model, 1, false, 512);

    std::ofstream out(outPath, std::ios::binary);
    if (!out) {
        std::fprintf(stderr, "Failed to open output %s\n", outPath.c_str());
        return 1;
    }

    float maxBatchVsSeqDiff = 0.0f;
    std::string line;
    int nLines = 0;
    while (std::getline(std::cin, line)) {
        const auto ids = parseIds(line);
        if (ids.empty()) continue;
        ++nLines;

        // 1. Batched prefill
        sessBatch.reset();
        std::vector<sblm::Session::BatchItem> batch;
        batch.reserve(ids.size());
        int32_t parent = -1;
        for (int t : ids) {
            const int32_t c = sessBatch.allocCell(t, parent);
            batch.push_back({c, true});
            parent = c;
        }
        std::vector<float> logitsBatch;
        if (sessBatch.evalBatch(batch.data(), static_cast<int>(batch.size()), logitsBatch) !=
            static_cast<int>(ids.size())) {
            std::fprintf(stderr, "evalBatch failed\n");
            return 1;
        }

        // 2. Sequential 1-token-at-a-time decode
        sessSeq.reset();
        parent = -1;
        for (size_t i = 0; i < ids.size(); ++i) {
            const int32_t c = sessSeq.allocCell(ids[i], parent);
            sblm::Session::BatchItem item{c, true};
            std::vector<float> l;
            if (sessSeq.evalBatch(&item, 1, l) != 1) return 1;
            const float *lb = logitsBatch.data() + i * static_cast<size_t>(V);
            for (int v = 0; v < V; ++v) {
                maxBatchVsSeqDiff = std::max(maxBatchVsSeqDiff, std::fabs(lb[v] - l[static_cast<size_t>(v)]));
            }
            parent = c;
        }

        out.write(reinterpret_cast<const char *>(logitsBatch.data()),
                  static_cast<std::streamsize>(logitsBatch.size() * sizeof(float)));
    }
    std::printf("backend=%s lines=%d max_batch_vs_seq_diff=%.6e\n", sessBatch.kernels().name, nLines,
                maxBatchVsSeqDiff);
    return 0;
}

int modeTree(const std::string &modelPath) {
    sblm::Model model;
    if (!model.openFile(modelPath)) return 1;
    const int V = model.tokenizer().vocabSize();
    sblm::Session tree(model, 2, false, 512);
    sblm::Session seq(model, 1, false, 512);

    float maxDiff = 0.0f;
    int totalNodes = 0;
    std::string line;
    while (std::getline(std::cin, line)) {
        if (line.empty()) continue;
        const auto parts = splitPipe(line);
        if (parts.size() < 2) continue;
        const auto prefix = parseIds(parts[0]);
        if (prefix.empty()) continue;

        tree.reset();
        std::vector<sblm::Session::BatchItem> pBatch;
        int32_t pCell = -1;
        for (int t : prefix) {
            pCell = tree.allocCell(t, pCell);
            pBatch.push_back({pCell, false});
        }
        std::vector<float> dummy;
        if (tree.evalBatch(pBatch.data(), static_cast<int>(pBatch.size()), dummy) != 0) return 1;

        std::vector<std::vector<int>> branches;
        std::vector<sblm::Session::BatchItem> bBatch;
        std::vector<std::vector<int>> bNodeIdx;
        for (size_t bi = 1; bi < parts.size(); ++bi) {
            const auto br = parseIds(parts[bi]);
            branches.push_back(br);
            std::vector<int> idxs;
            int32_t cur = pCell;
            for (int t : br) {
                cur = tree.allocCell(t, cur);
                idxs.push_back(static_cast<int>(bBatch.size()));
                bBatch.push_back({cur, true});
            }
            bNodeIdx.push_back(std::move(idxs));
        }
        std::vector<float> treeLogits;
        if (tree.evalBatch(bBatch.data(), static_cast<int>(bBatch.size()), treeLogits) !=
            static_cast<int>(bBatch.size())) {
            return 1;
        }

        // Compare every branch node against fresh sequential evaluation
        for (size_t bi = 0; bi < branches.size(); ++bi) {
            std::vector<int> full = prefix;
            full.insert(full.end(), branches[bi].begin(), branches[bi].end());
            seq.reset();
            int32_t c = -1;
            for (size_t i = 0; i < full.size(); ++i) {
                c = seq.allocCell(full[i], c);
                const bool inBranch = i >= prefix.size();
                sblm::Session::BatchItem item{c, inBranch};
                std::vector<float> l;
                if (seq.evalBatch(&item, 1, l) < 0) return 1;
                if (inBranch) {
                    const int slot = bNodeIdx[bi][i - prefix.size()];
                    const float *tl = treeLogits.data() + static_cast<size_t>(slot) * V;
                    for (int v = 0; v < V; ++v) {
                        maxDiff = std::max(maxDiff, std::fabs(tl[v] - l[static_cast<size_t>(v)]));
                    }
                    ++totalNodes;
                }
            }
        }
    }
    std::printf("tree_nodes=%d max_tree_vs_seq_diff=%.6e\n", totalNodes, maxDiff);
    return maxDiff < 1e-4f ? 0 : 1;
}

int modeTokenize(const std::string &modelPath, bool addBos) {
    sblm::Model model;
    if (!model.openFile(modelPath)) return 1;
    const auto &tok = model.tokenizer();
    std::string line;
    while (std::getline(std::cin, line)) {
        const auto ids = tok.encode(line, addBos);
        for (size_t i = 0; i < ids.size(); ++i) {
            std::printf("%s%d", i ? " " : "", ids[i]);
        }
        std::printf("\n");
    }
    return 0;
}

int modeZhScore(const std::string &modelPath, int threads) {
    sblm_zh_lm::Model model(modelPath, threads, false);
    std::string line;
    while (std::getline(std::cin, line)) {
        if (line.empty()) continue;
        const auto t1 = line.find('\t');
        const auto t2 = line.find('\t', t1 + 1);
        if (t1 == std::string::npos || t2 == std::string::npos) return 2;
        const std::string ctx = line.substr(0, t1);
        const std::string typed = line.substr(t1 + 1, t2 - t1 - 1);
        const auto cands = splitPipe(line.substr(t2 + 1));
        const auto sc = model.score(ctx, typed, cands);
        for (size_t i = 0; i < sc.size(); ++i) std::printf("%s%.6f", i ? "\t" : "", sc[i]);
        std::printf("\n");
    }
    return 0;
}

int modeZhPlain(const std::string &modelPath, int threads) {
    sblm_zh_lm::Model model(modelPath, threads, false);
    std::string line;
    while (std::getline(std::cin, line)) {
        if (line.empty()) continue;
        const auto t1 = line.find('\t');
        if (t1 == std::string::npos) return 2;
        const std::string ctx = line.substr(0, t1);
        const auto cands = splitPipe(line.substr(t1 + 1));
        const auto sc = model.plain(ctx, cands);
        for (size_t i = 0; i < sc.size(); ++i) std::printf("%s%.6f", i ? "\t" : "", sc[i]);
        std::printf("\n");
    }
    return 0;
}

int modeZhGen(const std::string &modelPath, int width, int maxChars, int threads) {
    sblm_zh_lm::Model model(modelPath, threads, false);
    std::string line;
    while (std::getline(std::cin, line)) {
        if (line.empty()) continue;
        const auto t1 = line.find('\t');
        if (t1 == std::string::npos) return 2;
        const auto out = model.generate(line.substr(0, t1), line.substr(t1 + 1), width, maxChars);
        for (size_t i = 0; i < out.size(); ++i) {
            std::printf("%s%s:%.6f", i ? "\t" : "", out[i].text.c_str(), out[i].logProb);
        }
        std::printf("\n");
    }
    return 0;
}

int modeZhNext(const std::string &modelPath, size_t n, int threads) {
    sblm_zh_lm::Model model(modelPath, threads, false);
    std::string line;
    while (std::getline(std::cin, line)) {
        const auto out = model.nextWords(line, n);
        for (size_t i = 0; i < out.size(); ++i) {
            std::printf("%s%s:%.6f", i ? "\t" : "", out[i].text.c_str(), out[i].logProb);
        }
        std::printf("\n");
    }
    return 0;
}

}  // namespace

int main(int argc, char **argv) {
    if (argc < 3) {
        std::fprintf(stderr, "usage: sblm-parity (--logits|--tree|--tokenize|--zh-score|--zh-plain|--zh-gen|--zh-next) MODEL ...\n");
        return 2;
    }
    const std::string mode = argv[1];
    const std::string modelPath = argv[2];
    if (mode == "--logits" && argc >= 4) {
        return modeLogits(modelPath, argv[3], argc >= 5 ? std::atoi(argv[4]) : 1);
    }
    if (mode == "--tree") {
        return modeTree(modelPath);
    }
    if (mode == "--tokenize") {
        const bool addBos = (argc >= 4 && std::string(argv[3]) == "--bos");
        return modeTokenize(modelPath, addBos);
    }
    if (mode == "--zh-score") {
        return modeZhScore(modelPath, argc >= 4 ? std::atoi(argv[3]) : 1);
    }
    if (mode == "--zh-plain") {
        return modeZhPlain(modelPath, argc >= 4 ? std::atoi(argv[3]) : 1);
    }
    if (mode == "--zh-gen" && argc >= 5) {
        return modeZhGen(modelPath, std::atoi(argv[3]), std::atoi(argv[4]), argc >= 6 ? std::atoi(argv[5]) : 1);
    }
    if (mode == "--zh-next" && argc >= 4) {
        return modeZhNext(modelPath, static_cast<size_t>(std::atoi(argv[3])), argc >= 5 ? std::atoi(argv[4]) : 1);
    }
    std::fprintf(stderr, "Unknown mode or missing args: %s\n", mode.c_str());
    return 2;
}
