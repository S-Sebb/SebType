// sblm-bench: realistic sebtype-zh-keys + raw M=24 tree / M=6 nextWords benchmark for sebtype-rt.
// Reports p50 / p95 latencies across 1T/2T/4T AND exact RSS breakdown (VmRSS / RssAnon / RssFile)
// to verify zero load-time repacking RAM overhead. Apache-2.0, SebType.
//
//   sblm-bench MODEL.sblm [THREADS_CSV [ROUNDS]]
//   Example: sblm-bench zh_option1a.sblm 1,2,4 3
#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

#include "sblm_model.h"
#include "sblm_zh_lm.h"

namespace {

struct MemStats {
    double vmRssMb = 0.0;
    double rssAnonMb = 0.0;
    double rssFileMb = 0.0;
};

MemStats readProcMem() {
    MemStats m;
#if defined(__linux__)
    std::ifstream f("/proc/self/status");
    std::string line;
    auto parseKb = [](const std::string &l) {
        size_t pos = l.find(':');
        if (pos == std::string::npos) return 0.0;
        return std::strtod(l.c_str() + pos + 1, nullptr) / 1024.0;
    };
    while (std::getline(f, line)) {
        if (line.rfind("VmRSS:", 0) == 0) m.vmRssMb = parseKb(line);
        else if (line.rfind("RssAnon:", 0) == 0) m.rssAnonMb = parseKb(line);
        else if (line.rfind("RssFile:", 0) == 0) m.rssFileMb = parseKb(line);
    }
#endif
    return m;
}

double percentile(std::vector<double> v, double p) {
    if (v.empty()) return 0.0;
    std::sort(v.begin(), v.end());
    const size_t idx = std::min(v.size() - 1, static_cast<size_t>(p * static_cast<double>(v.size() - 1) + 0.5));
    return v[idx];
}

void benchRawWorkload(const sblm::Model &model, int threads, int iters) {
    using clock = std::chrono::steady_clock;
    auto ms = [](clock::time_point t0) {
        return std::chrono::duration<double, std::milli>(clock::now() - t0).count();
    };

    sblm::Session sess(model, threads, /*polling=*/false, 512);
    const auto &tok = model.tokenizer();
    const int V = tok.vocabSize();
    const int bos = std::max(0, tok.bosId());

    // Prefill a realistic 32-token context + <T> + 6 letters + <S> = 40 prefix cells
    int32_t root = -1;
    std::vector<sblm::Session::BatchItem> pBatch;
    for (int i = 0; i < 40; ++i) {
        const int t = (i == 0) ? bos : (7 + (i * 13) % std::max(1, V - 8));
        root = sess.allocCell(t, root);
        pBatch.push_back({root, false});
    }
    std::vector<float> logits;
    sess.evalBatch(pBatch.data(), static_cast<int>(pBatch.size()), logits);

    auto runTreeBatch = [&](int M, bool needLogits) {
        std::vector<int32_t> cells;
        std::vector<sblm::Session::BatchItem> items;
        cells.reserve(static_cast<size_t>(M));
        items.reserve(static_cast<size_t>(M));
        // 6 branches of depth 4 (= 24 tree nodes) or M=6 breadth-1 nextWords
        int32_t branchRoot = root;
        for (int i = 0; i < M; ++i) {
            const int32_t parent = (M >= 12 && (i % 4) != 0) ? cells[static_cast<size_t>(i - 1)] : branchRoot;
            const int t = 8 + (i * 37) % std::max(1, V - 9);
            const int32_t c = sess.allocCell(t, parent);
            cells.push_back(c);
            items.push_back({c, needLogits});
        }
        sess.evalBatch(items.data(), M, logits);
        sess.freeCells(cells);
    };

    // Warmup
    runTreeBatch(24, true);
    runTreeBatch(6, true);

    std::vector<double> m24Times, m6Times, fullKeyTimes;
    for (int i = 0; i < iters; ++i) {
        auto t0 = clock::now();
        runTreeBatch(24, true);
        m24Times.push_back(ms(t0));

        auto t1 = clock::now();
        runTreeBatch(6, true);
        m6Times.push_back(ms(t1));

        // Full keystroke composite: 1-tok ensureLetters + M=24 score tree + 3x M=2 beam + M=10 plain tree
        auto t2 = clock::now();
        runTreeBatch(1, false);
        runTreeBatch(24, true);
        for (int s = 0; s < 3; ++s) runTreeBatch(2, true);
        runTreeBatch(10, true);
        fullKeyTimes.push_back(ms(t2));
    }

    const MemStats mem = readProcMem();
    std::printf(
        "RAW  T=%d [%s] | M=24 tree p50/p95: %5.2f / %5.2f ms | M=6 next p50/p95: %5.2f / %5.2f ms | "
        "Composite key p50/p95: %5.2f / %5.2f ms | RSS %.1f MB (Anon %.1f MB, File %.1f MB)\n",
        threads, sess.kernels().name,
        percentile(m24Times, 0.5), percentile(m24Times, 0.95),
        percentile(m6Times, 0.5), percentile(m6Times, 0.95),
        percentile(fullKeyTimes, 0.5), percentile(fullKeyTimes, 0.95),
        mem.vmRssMb, mem.rssAnonMb, mem.rssFileMb);
}

void benchZhKeysWorkload(const std::string &path, int threads, int rounds) {
    using clock = std::chrono::steady_clock;
    auto ms = [](clock::time_point t0) {
        return std::chrono::duration<double, std::milli>(clock::now() - t0).count();
    };

    sblm_zh_lm::Model model(path, threads, /*polling=*/false);
    // Realistic candidate lists matching sebtype-zh-keys's exact typed sentence
    // ("nihao women jintiantianqihenhao ranhou zhongguo ")
    struct Step {
        std::string letters;
        std::vector<std::string> cands;
        bool commit = false;
        std::string commitText = {};
    };
    const std::vector<Step> steps = {
        {"n", {"你", "那", "年", "能"}},
        {"ni", {"你", "拟", "泥", "逆"}},
        {"nih", {"你好", "你和", "你很", "你会"}},
        {"niha", {"你好", "你哈", "你害", "你海"}},
        {"nihao", {"你好", "尼豪", "拟好", "你号"}, true, "你好"},
        {"w", {"我", "为", "无", "王"}},
        {"wo", {"我", "握", "窝", "卧"}},
        {"wom", {"我们", "我妈", "我买", "我没"}},
        {"wome", {"我们", "我没", "我妹", "我美"}},
        {"women", {"我们", "我门", "沃门", "卧门"}, true, "我们"},
        {"j", {"就", "家", "进", "经"}},
        {"ji", {"几", "机", "及", "记"}},
        {"jin", {"今", "进", "金", "近"}},
        {"jint", {"今天", "金条", "镜头", "进退"}},
        {"jinti", {"今天", "金体", "晶体", "禁体"}},
        {"jintia", {"今天", "金条", "紧贴", "进退"}},
        {"jintian", {"今天", "金田", "津贴", "近天"}},
        {"jintiant", {"今天天", "今天他", "今天太", "今天同"}},
        {"jintiantian", {"今天天气", "今天天天", "今天甜点", "今天天坛"}},
        {"jintiantianq", {"今天天气", "今天天晴", "今天天启", "今天天桥"}},
        {"jintiantianqi", {"今天天气", "今天天晴", "今天天启", "今天天齐"}},
        {"jintiantianqih", {"今天天气好", "今天天气很", "今天天气还", "今天天气和"}},
        {"jintiantianqihen", {"今天天气很", "今天天气很好", "今天天气狠", "今天天气恨"}},
        {"jintiantianqihenhao", {"今天天气很好", "今天天气真好", "今天天气狠好", "今天天气很豪"}, true, "今天天气很好"},
        {"r", {"人", "日", "如", "然"}},
        {"ra", {"然", "让", "热", "人"}},
        {"ran", {"然", "染", "燃", "髯"}},
        {"ranh", {"然后", "燃耗", "染黑", "染红"}},
        {"ranho", {"然后", "燃耗", "染红", "染猴"}},
        {"ranhou", {"然后", "燃后", "染后", "髯后"}, true, "然后"},
        {"z", {"在", "中", "这", "做"}},
        {"zh", {"这", "中", "知", "真"}},
        {"zho", {"中", "周", "重", "种"}},
        {"zhon", {"中", "重", "种", "终"}},
        {"zhong", {"中", "重", "种", "终"}},
        {"zhongg", {"中国", "中共", "中观", "中港"}},
        {"zhonggu", {"中国", "中古", "中谷", "中固"}},
        {"zhongguo", {"中国", "中果", "中过", "忠国"}, true, "中国"},
    };

    std::vector<double> rankMs, nextMs;
    for (int r = 0; r < rounds; ++r) {
        std::string context;
        model.profile = {};
        auto t0 = clock::now();
        model.nextWords(context, 5);
        nextMs.push_back(ms(t0));

        for (const auto &st : steps) {
            model.profile = {};
            t0 = clock::now();
            model.score(context, st.letters, st.cands);
            const auto own = model.generate(context, st.letters, 2, static_cast<int>(st.letters.size()));
            std::vector<std::string> best;
            for (const auto &g : own) best.push_back(g.text);
            for (const auto &c : st.cands) best.push_back(c);
            best.resize(std::min<size_t>(best.size(), 3));
            model.plain(context, best);
            rankMs.push_back(ms(t0));

            if (st.commit) {
                context += st.commitText;
                model.profile = {};
                t0 = clock::now();
                model.nextWords(context, 5);
                nextMs.push_back(ms(t0));
            }
        }
    }

    const MemStats mem = readProcMem();
    std::printf(
        "KEYS T=%d [%s] | rank p50/p95: %5.2f / %5.2f ms (%zu) | next p50/p95: %5.2f / %5.2f ms (%zu) | "
        "RSS %.1f MB (Anon %.1f MB, File %.1f MB)\n",
        threads, model.session().kernels().name,
        percentile(rankMs, 0.5), percentile(rankMs, 0.95), rankMs.size(),
        percentile(nextMs, 0.5), percentile(nextMs, 0.95), nextMs.size(),
        mem.vmRssMb, mem.rssAnonMb, mem.rssFileMb);
}

}  // namespace

int main(int argc, char **argv) {
    if (argc < 2) {
        std::fprintf(stderr, "usage: sblm-bench MODEL.sblm [THREADS_CSV=1,2,4 [ROUNDS=3]]\n");
        return 2;
    }
    const std::string path = argv[1];
    const std::string threadsCsv = argc >= 3 ? argv[2] : "1,2,4";
    const int rounds = argc >= 4 ? std::atoi(argv[3]) : 3;

    std::vector<int> threadList;
    std::stringstream ss(threadsCsv);
    std::string tok;
    while (std::getline(ss, tok, ',')) {
        const int t = std::atoi(tok.c_str());
        if (t > 0) threadList.push_back(t);
    }
    if (threadList.empty()) threadList = {1, 2, 4};

    bool runZhKeys = false;
    {
        sblm::Model model;
        if (!model.openFile(path)) {
            std::fprintf(stderr, "Failed to open %s\n", path.c_str());
            return 1;
        }
        const auto &h = model.header();
        runZhKeys = (model.tokenizer().tokTId() >= 0 && model.tokenizer().tokBId() >= 0);
        const MemStats afterLoad = readProcMem();
        std::printf("=== sebtype-rt Benchmark (%s) ===\n", path.c_str());
        std::printf("Shape: %uL d=%u ffn=%u H=%u KV=%u V=%u conv=%u ngram=%ux%u | Load RSS: %.1f MB (Anon %.1f MB, File %.1f MB)\n",
                    h.n_layers, h.d_model, h.ffn_dim, h.n_heads, h.n_kv_heads, h.vocab_size,
                    h.conv_kernel, h.ngram_buckets, h.ngram_dim,
                    afterLoad.vmRssMb, afterLoad.rssAnonMb, afterLoad.rssFileMb);

        for (int t : threadList) {
            benchRawWorkload(model, t, std::max(5, rounds * 4));
        }
    }
    if (runZhKeys) {
        for (int t : threadList) {
            benchZhKeysWorkload(path, t, rounds);
        }
    }
    return 0;
}
