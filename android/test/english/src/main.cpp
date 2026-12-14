// english-harness SET.tsv OUT.tsv STACK_ARG...: types each item of a test set (make_sets.py) into one stack,
// letter by letter as the keyboard asks for suggestions on every key, and writes for each item what a space
// commits, the top 3 of the strip, the time each key took, and after how many keys the word was first among
// the top 3 (0: never).
#include <algorithm>
#include <chrono>
#include <cstdio>
#include <fstream>
#include <iostream>
#include <sstream>
#include <string_view>

#include "harness.h"

namespace {

std::vector<std::string> split(const std::string &s, char sep) {
    std::vector<std::string> out;
    std::string field;
    std::istringstream in(s);
    while (std::getline(in, field, sep)) out.push_back(field);
    if (!s.empty() && s.back() == sep) out.push_back("");
    return out;
}

std::vector<int> numbers(const std::string &s) {
    std::vector<int> out;
    if (s.empty()) return out;
    for (const std::string &n : split(s, ',')) out.push_back(std::stoi(n));
    return out;
}

std::string unescapeNewlines(std::string_view s) {
    std::string out;
    out.reserve(s.size());
    for (size_t i = 0; i < s.size(); ++i) {
        if (s[i] == '\\' && i + 1 < s.size() && s[i + 1] == 'n') {
            out.push_back('\n');
            ++i;
        } else {
            out.push_back(s[i]);
        }
    }
    return out;
}

struct SessionNote {
    std::string sessionId;
    std::string action = "verify";
    bool send = true;
};

SessionNote parseSessionNote(std::string_view note) {
    SessionNote sn;
    size_t pos = 0;
    while (pos <= note.size()) {
        const size_t sep = note.find(';', pos);
        const std::string_view tok = sep == std::string_view::npos ? note.substr(pos) : note.substr(pos, sep - pos);
        if (tok.starts_with("s=")) sn.sessionId = std::string(tok.substr(2));
        else if (tok.starts_with("send=")) sn.send = (tok.substr(5) != "0");
        else if (tok.starts_with("action=")) sn.action = std::string(tok.substr(7));
        if (sep == std::string_view::npos) break;
        pos = sep + 1;
    }
    return sn;
}

}  // namespace

int main(int argc, char **argv) {
    if (argc < 4) {
        std::cerr << "usage: english-harness SET.tsv OUT.tsv STACK_ARG...\n";
        return 2;
    }
    std::ifstream in(argv[1]);
    std::ofstream out(argv[2]);
    if (!in || !out) {
        std::cerr << "english-harness: can't open " << argv[1] << " or " << argv[2] << "\n";
        return 1;
    }
    auto stack = harness::makeStack(std::vector<std::string>(argv + 3, argv + argc));
    const bool sessionMode = stack->sessionMode();
    std::string prevSession;
    bool sessionFailed = false;
    int setupFailures = 0;

    std::string line;
    while (std::getline(in, line)) {
        if (line.empty()) continue;
        const auto f = split(line, '\t');
        harness::Item item{unescapeNewlines(f.at(0)), f.at(1), f.at(2), {}, {}, f.size() > 5 ? f[5] : ""};
        if (!item.typed.empty() && f.size() > 4 && !f[3].empty() && !f[4].empty()) {
            item.xs = numbers(f.at(3));
            item.ys = numbers(f.at(4));
        }

        SessionNote sn;
        if (sessionMode) {
            sn = parseSessionNote(item.note);
            if (!sn.sessionId.empty() && sn.sessionId != prevSession) {
                stack->forget();
                prevSession = sn.sessionId;
                sessionFailed = false;
            }
            if (sessionFailed && (sn.action == "verify_turn" || sn.action == "verify_entity" ||
                                  sn.action == "forget" || sn.action == "turn_commit" ||
                                  sn.action == "probe_cold")) {
                out << item.typed << '\t' << item.target << "\t__SETUP_FAIL__\t\t0\t0\n";
                continue;
            }
            if (sn.action == "forget") {
                stack->forget();
                if (item.typed.empty()) {
                    out << item.typed << '\t' << item.target << "\t\t\t0\t0\n";
                    continue;
                }
            }
            if (sn.action == "turn_commit") {
                const auto start = std::chrono::steady_clock::now();
                const harness::Output result = stack->commitTurn(item, sn.send);
                const long us = std::chrono::duration_cast<std::chrono::microseconds>(
                                    std::chrono::steady_clock::now() - start)
                                    .count();
                const std::string &expected = item.target.empty() ? item.typed : item.target;
                if (result.committed != expected) {
                    std::cerr << "english-harness: turn_commit mismatch in s=" << sn.sessionId
                              << " wanted=\"" << expected << "\" got=\"" << result.committed << "\"\n";
                    sessionFailed = true;
                    ++setupFailures;
                    stack->forget();
                }
                std::string top3;
                for (size_t i = 0; i < result.strip.size() && i < 3; i++) top3 += (i ? "," : "") + result.strip[i];
                out << item.typed << '\t' << item.target << '\t' << result.committed << '\t' << top3 << '\t' << us
                    << "\t0\n";
                continue;
            }
        }

        // Every key: the letters so far. A next-word item is one call with nothing typed.
        std::vector<long> micros;
        harness::Output result;
        size_t shownAfter = 0;
        if (!item.typed.empty()) stack->begin(item);
        for (size_t n = item.typed.empty() ? 0 : 1; n <= item.typed.size(); n++) {
            harness::Item prefix{item.context, item.typed.substr(0, n),
                                 item.target,
                                 item.xs.size() >= n ? std::vector<int>(item.xs.begin(), item.xs.begin() + n)
                                                     : std::vector<int>{},
                                 item.ys.size() >= n ? std::vector<int>(item.ys.begin(), item.ys.begin() + n)
                                                     : std::vector<int>{},
                                 item.note};
            const auto start = std::chrono::steady_clock::now();
            result = stack->run(prefix);
            micros.push_back(std::chrono::duration_cast<std::chrono::microseconds>(
                                 std::chrono::steady_clock::now() - start).count());
            const auto top = result.strip.begin() + std::min<size_t>(3, result.strip.size());
            if (!shownAfter && n > 0 && std::find(result.strip.begin(), top, item.target) != top) shownAfter = n;
        }
        if (sessionMode) {
            stack->endVerify();
            if (sn.action == "probe_cold") stack->forget();
        }

        std::string top3, times;
        for (size_t i = 0; i < result.strip.size() && i < 3; i++) top3 += (i ? "," : "") + result.strip[i];
        for (size_t i = 0; i < micros.size(); i++) times += (i ? "," : "") + std::to_string(micros[i]);
        out << item.typed << '\t' << item.target << '\t' << result.committed << '\t' << top3 << '\t' << times << '\t'
            << shownAfter << '\n';
    }
    if (setupFailures > 0) {
        std::cerr << "english-harness: ERROR: " << setupFailures << " turn_commit setup failure(s)\n";
    }
    return 0;
}
