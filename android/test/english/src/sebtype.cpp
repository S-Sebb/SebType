// SebType's native English decoder with SebType's own English model (engines/sebtype-lm): the decoder
// finds the candidates for the typed letters, the model ranks them, decides the autocorrection and gives the
// next words.
//
// With SEBTYPE_LM_DUMP=FILE, every call also appends decide()'s inputs, for tools/english-lm/tune.py to replay
// it: context, typed, whether the typed word is a dictionary word, the typed word's ending term, the prompt's
// token ids up to the hint's <S>, then per scored word its text, the decoder's normalised score, the model's
// log probability, the same read after the typed letters' hint (AS_TYPED), its pieces' alone and their token
// ids: tools/english-lm/parity.py reads those tokens with the checkpoint (#609). Token ids are space-separated.
#include <algorithm>
#include <cstdlib>
#include <fstream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>

#include "en_decoder.h"
#include "en_dict.h"
#include "en_unicode.h"
#include "harness.h"
#include "sebtype_lm.h"

namespace harness {
namespace {

constexpr int MAX_RESULTS = 18;

sebtype::Layout readLayout(const std::string &path) {
    std::ifstream in(path);
    if (!in) throw std::runtime_error("can't read " + path);
    sebtype::Layout layout;
    std::string line;
    while (std::getline(in, line)) {
        if (line.empty() || line[0] == '#') continue;
        std::istringstream f(line);
        std::string name;
        sebtype::KeyRect k;
        f >> name >> k.x >> k.y >> k.width >> k.height;
        layout.width = std::max(layout.width, k.x + k.width);
        layout.height = std::max(layout.height, k.y + k.height);
        if (name == "space" || name.size() == 1) {
            k.code = name == "space" ? U' ' : char32_t(name[0]);
            layout.keys.push_back(k);
        }
    }
    return layout;
}

class SebTypeStack : public Stack {
public:
    SebTypeStack(const std::string &layout, const std::string &dict, const std::string &model)
        : mModel(model, 1) {
        if (!mDict.openFile(dict)) throw std::runtime_error("can't open English dictionary " + dict);
        mProx.setLayout(readLayout(layout));
        if (const char *dump = std::getenv("SEBTYPE_LM_DUMP")) mDump.open(dump, std::ios::app);
    }

    Output run(const Item &item) override {
        if (item.typed.empty()) {
            Output out;
            for (const auto &w : mModel.nextWords(item.context, 3)) out.strip.push_back(w.word);
            return out;
        }
        const auto typedCps = sebtype::en::utf8Decode(item.typed);
        const std::u32string_view typedView(typedCps.data(), typedCps.size());
        const auto results = sebtype::en::suggestEnDict(mDict, mProx, typedCps, item.xs, item.ys, MAX_RESULTS);
        std::vector<sebtype_lm::Candidate> candidates;
        candidates.reserve(results.size());
        bool typedIsWord = false;
        for (const auto &w : results) {
            typedIsWord |= (w.word == item.typed);
            candidates.push_back({w.word, sebtype::en::normalizedScore(typedView, w.word, w.score)});
        }
        const size_t limit = sebtype_lm::scoredLimit(item.context);
        const auto words = sebtype_lm::rankedWords(item.typed, candidates, limit);
        std::vector<float> asTyped;
        sebtype_lm::PieceScores pieces;
        float typedEnd = 0;
        const auto logProbs =
            mModel.score(item.context, item.typed, words, typedIsWord, &asTyped, false, &typedEnd, &pieces);
        if (mDump.is_open()) {
            const auto ids = [](const std::vector<int> &tokens) {
                std::string s;
                for (int t : tokens) s += (s.empty() ? "" : " ") + std::to_string(t);
                return s;
            };
            mDump << item.context << '\t' << item.typed << '\t' << typedIsWord << '\t' << typedEnd << '\t'
                  << ids(pieces.prompt);
            for (size_t i = 0; i < words.size(); i++) {
                float decoder = 0;
                for (const auto &c : candidates)
                    if (c.word == words[i]) decoder = std::max(decoder, c.decoderScore);
                mDump << '\t' << words[i] << '\t' << decoder << '\t' << logProbs[i] << '\t' << asTyped[i] << '\t'
                      << pieces.logProbs[i] << '\t' << ids(pieces.pieces[i]);
            }
            mDump << '\n';
        }
        const auto ranked =
            sebtype_lm::decide(item.typed, candidates, typedIsWord, logProbs, false, asTyped, typedEnd, limit);
        return {ranked.strip, ranked.committed};
    }

private:
    sebtype::en::EnDict mDict;
    sebtype::en::ProximityMap mProx;
    sebtype_lm::Model mModel;
    std::ofstream mDump;
};

}  // namespace

std::unique_ptr<Stack> makeStack(const std::vector<std::string> &args) {
    if (args.size() != 3) throw std::runtime_error("sebtype stack: LAYOUT DICT MODEL");
    return std::make_unique<SebTypeStack>(args[0], args[1], args[2]);
}

}  // namespace harness
