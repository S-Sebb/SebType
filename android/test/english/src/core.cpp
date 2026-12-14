// The new keyboard's English (#244, #789): core/src/english.cpp, SebType's native decoder on the rebuilt
// dictionary with SebType's model, driven as the keyboard drives it: the text before the word, then one key at a time.
#include <algorithm>
#include <cctype>
#include <condition_variable>
#include <fstream>
#include <mutex>
#include <sstream>
#include <stdexcept>

#include <sebtype/core.h>
#include <sebtype/hosts.h>

#include "harness.h"

namespace harness {
namespace {

constexpr uint32_t BackSpace = 0xff08;
constexpr uint32_t ReturnKey = 0xff0d;

bool isWordChar(unsigned char c) { return std::isalpha(c) != 0 || c == '\''; }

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
        if (name == "space" || name.size() == 1) {  // function keys stay out, as the app leaves them
            k.code = name == "space" ? U' ' : char32_t(name[0]);
            layout.keys.push_back(k);
        }
    }
    return layout;
}

class CoreStack : public Stack {
public:
    CoreStack(const std::string &layout, const std::string &dict, const std::string &model, bool session)
        : mSession(session) {
        const auto lay = readLayout(layout);
        auto readyCb = [this] {
            std::lock_guard g(mMutex);
            mReadies++;
            mReady.notify_all();
        };
        if (mSession) {
            sebtype::Settings cs;
            cs.languages = {sebtype::Lang::English};
            cs.learning = true;
            mCore = std::make_unique<sebtype::Core>(
                [dict, model, readyCb](sebtype::Lang l) -> std::unique_ptr<sebtype::Engine> {
                    return l == sebtype::Lang::English ? sebtype::makeEnglish({dict, 0, 0, model, ""}, readyCb)
                                                       : nullptr;
                },
                cs);
            mCore->setField(sebtype::Field::Text, true);
            mCore->setScope("test.app", true);
            mCore->setLayout(lay);
            const int before = readies();
            mCore->key({'a', 0, false});
            mCore->key({BackSpace, 0, false});
            waitReady(before);
            mCore->forget();
        } else {
            mEngine = sebtype::makeEnglish({dict, 0, 0, model, ""}, readyCb);
            mEngine->setLayout(lay);
            // The model loads on the first letter: typed and deleted, as a user's first word would load it.
            const int before = readies();
            mEngine->key({'a', 0, false});
            mEngine->key({BackSpace, 0, false});
            waitReady(before);
        }
    }

    bool sessionMode() const override { return mSession; }

    void forget() override {
        if (mCore) mCore->forget();
    }

    void endVerify() override {
        if (mCore) {
            if (auto *e = mCore->engine(sebtype::Lang::English)) e->clear();
            (void)mCore->takeCommit();
        }
    }

    // The field's text before the word, and its next words computed (the user reads them before typing).
    void begin(const Item &item) override {
        if (mCore) {
            if (auto *e = mCore->engine(sebtype::Lang::English)) e->clear();
            const int before = readies();
            mCore->setContext(item.context.empty() ? "" : item.context + " ");
            waitReady(before);
            return;
        }
        const int before = readies();
        mEngine->setContext(item.context.empty() ? "" : item.context + " ");
        waitReady(before);
    }

    Output run(const Item &item) override {
        const size_t n = item.typed.size();
        Output out;
        if (n == 0) {  // a next-word item, timed from the text's change to its words
            begin(item);
            const auto cands = mCore ? mCore->candidates(3) : mEngine->candidates(3);
            for (const auto &c : cands) out.strip.push_back(c.text);
            return out;
        }
        // The letter shows at once, then the decoder's strip (settle), then the model's ranking through READY
        // (#310): that is what the user reads, so the time per key runs until it comes.
        const int x = n <= item.xs.size() ? item.xs[n - 1] : -1;
        const int y = n <= item.ys.size() ? item.ys[n - 1] : -1;
        const int before = readies();
        const sebtype::Key k{uint32_t(static_cast<unsigned char>(item.typed[n - 1])), 0, false, x, y};
        if (mCore) {
            mCore->key(k);
            mCore->settle();
        } else {
            mEngine->key(k);
            mEngine->settle();
        }
        waitReady(before);
        const auto list = mCore ? mCore->candidates(20) : mEngine->candidates(20);
        const int hi = mCore ? mCore->highlighted() : mEngine->highlighted();
        out.committed = hi >= 0 && size_t(hi) < list.size() ? list.at(hi).text : item.typed;
        for (const auto &c : list)
            if (c.text != item.typed) out.strip.push_back(c.text);
        return out;
    }

    Output commitTurn(const Item &item, bool send) override {
        Output out;
        if (!mCore) return out;
        sebtype::Engine *eng = mCore->engine(sebtype::Lang::English);
        if (eng) eng->clear();
        (void)mCore->takeCommit();
        if (!item.context.empty()) {
            const int before = readies();
            mCore->setContext(item.context + " ");
            waitReady(before);
        }
        const std::string &turn = item.target.empty() ? item.typed : item.target;
        std::string committedTurn;
        for (size_t i = 0; i < turn.size(); ++i) {
            const unsigned char ch = static_cast<unsigned char>(turn[i]);
            if (isWordChar(ch)) {
                const int x = (item.xs.size() == turn.size()) ? item.xs[i] : -1;
                const int y = (item.ys.size() == turn.size()) ? item.ys[i] : -1;
                mCore->key({uint32_t(ch), 0, false, x, y});
            } else {
                if (eng && eng->composing()) {
                    mCore->flush();
                    committedTurn += mCore->takeCommit();
                }
                const bool handled = mCore->key({uint32_t(ch), 0, false});
                const std::string c = mCore->takeCommit();
                committedTurn += c;
                // Unhandled non-word punctuation (e.g. '-') passes straight through to the host editor.
                if (!handled && c.empty() && ch >= 0x20) {
                    committedTurn.push_back(static_cast<char>(ch));
                }
            }
        }
        if (eng && eng->composing()) {
            mCore->flush();
            committedTurn += mCore->takeCommit();
        }
        if (send) {
            mCore->key({ReturnKey, 0, false});
            committedTurn += mCore->takeCommit();
            const int before = readies();
            mCore->setContext("", "", false);
            waitReady(before);
        }
        while (!committedTurn.empty() && (committedTurn.back() == ' ' || committedTurn.back() == '\n'))
            committedTurn.pop_back();
        // Return actual committed text verbatim (never substitute requested text on empty/failed commit).
        out.committed = committedTurn;
        return out;
    }

private:
    int readies() {
        std::lock_guard g(mMutex);
        return mReadies;
    }
    void waitReady(int after) {
        std::unique_lock l(mMutex);
        if (!mReady.wait_for(l, std::chrono::minutes(2), [&] { return mReadies > after; }))
            throw std::runtime_error("core stack: no READY after two minutes");
    }

    bool mSession = false;
    std::mutex mMutex;
    std::condition_variable mReady;
    int mReadies = 0;
    std::unique_ptr<sebtype::Engine> mEngine;
    std::unique_ptr<sebtype::Core> mCore;
};

}  // namespace

std::unique_ptr<Stack> makeStack(const std::vector<std::string> &args) {
    if (args.size() != 3 && args.size() != 4)
        throw std::runtime_error("core stack: LAYOUT DICT MODEL [session=0|1]");
    bool session = false;
    if (args.size() == 4) {
        if (args[3] == "session=1") session = true;
        else if (args[3] == "session=0") session = false;
        else throw std::runtime_error("core stack: unknown option " + args[3]);
    }
    return std::make_unique<CoreStack>(args[0], args[1], args[2], session);
}

}  // namespace harness
