"""Makes the chat sets (#622): chat-sent, chat-abbr and chat-partial from KdConv's test dialogues.

  python3 -I make-chat.py KDCONV_DIR SETS_DIR   # KDCONV_DIR holds {film,music,travel}-test.json

KdConv (thu-coai, Zhou et al. 2020, Apache-2.0) at 653db76432de09a004ba708a68f8bbd5500e6bec: crowd workers'
dialogues about films, music and travel; its test split is
https://raw.githubusercontent.com/thu-coai/KdConv/<commit>/data/<topic>/test.json. Titles in 《》 are left
out, so the sets type chat rather than names. Seed 622; needs pypinyin and jieba.
"""

import json
import random
import re
import sys

import jieba
from pypinyin import Style, lazy_pinyin

jieba.setLogLevel(60)
HAN_RUN = re.compile(r"[一-鿿]+")
TITLE = re.compile(r"《[^》]*》")
N = 800


def syllables(text):
    p = lazy_pinyin(text, style=Style.NORMAL, errors=lambda x: ["?"] * len(x))
    return (
        p
        if len(p) == len(text) and all(x.isascii() and x.isalpha() for x in p)
        else None
    )


def unique(items, rng):
    rng.shuffle(items)
    seen, out = set(), []
    for text, sy in items:
        if text not in seen:
            seen.add(text)
            out.append((text, sy))
    if len(out) < N:
        raise SystemExit(f"only {len(out)} items for a set of {N}")
    return out[:N]


def main():
    src, sets = sys.argv[1:3]
    turns = [
        TITLE.sub("。", m["message"])
        for topic in ("film", "music", "travel")
        for d in json.load(open(f"{src}/{topic}-test.json", encoding="utf-8"))
        for m in d["messages"]
    ]
    clauses = [
        (c, sy)
        for t in turns
        for c in HAN_RUN.findall(t)
        if 2 <= len(c) <= 12 and (sy := syllables(c))
    ]
    words = [
        (w, sy)
        for t in turns
        for w in jieba.cut(t)
        if 2 <= len(w) <= 4 and HAN_RUN.fullmatch(w) and (sy := syllables(w))
    ]
    rng = random.Random(622)
    sent = unique(clauses, rng)
    # Words by occurrence, so common ones come up more; partial's from the other half of them.
    rng.shuffle(words)
    abbr = unique(words[: len(words) // 2], rng)
    part = unique(words[len(words) // 2 :], rng)
    for name, rows in (
        ("sent", [("".join(sy), t) for t, sy in sent]),
        ("abbr", [("".join(x[0] for x in sy), t) for t, sy in abbr]),
        ("partial", [("".join(sy[:-1]) + sy[-1][0], t) for t, sy in part]),
    ):
        with open(f"{sets}/chat-{name}.tsv", "w", encoding="utf-8") as f:
            f.writelines(f"{k}\t{t}\n" for k, t in rows)


main()
