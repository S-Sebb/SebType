"""Makes the Chinese harness's corpus-backed sets (#259, 4-tier overhaul) from held-out, openly licensed text:
the test documents of the chat sources (tools/chinese-lm/common.py's split(): cleaned meetings, Tatoeba,
KdConv, and capped ≤10% HundredCV-Chat; oasst2 excluded as AI-lecture prose) and the 200 newest published
articles of Chinese Wikinews (news). The dev sets, for tuning, come the same way from the dev documents and
the 400 Wikinews articles before those. Training sees none of them (tools/chinese-lm/corpus.py leaves them
out; overlap.py checks).

  make_sets.py SRC_DIR READINGS OUT_DIR [--dev] [--exclude-corpus CORPUS_DIR]

SRC_DIR is a training run's data/src (tools/chinese-lm/fetch.sh), READINGS its data/readings.tsv
(common.py readings). Each set is a TSV of `context<TAB>keys<TAB>target<TAB>note`.
Seed 259; the same sources give the same sets.

| Set | Test / Dev | What is typed |
|---|---|---|
| sent-chat, sent-news | 500 (+fuzzy-OFF reported) / 400; dev 250 / 200 | 2-12 Han char clause in full pinyin |
| long-chat, long-news | 120 / 120; dev 60 / 60 | 13-25 Han char clause in full pinyin |
| long-typo-chat, long-typo-news | 100 / 100; dev 50 / 50 | long-* clauses with touch typos (slip/omit/double/swap) |
| fuzzy-on-chat, fuzzy-on-news | 250 (+fuzzy-ON reported) / 150; dev 125 / 75 | 3-12 char clauses with Southern flat-tongue + nasal fuzzy (fuzzyMask=903) |
| abbr-chat, abbr-news | 300 / 200; dev 150 / 100 | 2-4 char words abbreviated (incl. zh/ch/sh full-initial abbrs) |
| partial-chat, partial-news | 300 / 200; dev 150 / 100 | 2-4 char words partial (quota-balanced across sources) |
| typo | 500 (300 chat, 200 news); dev 250 | 2-8 char clauses with phone touch typos (no fuzzy-OFF contradiction) |
| next-chat, next-news | 1000 / 500; dev 500 / 250 | next-word prediction after cleaned context |
"""

import itertools
import random
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tools/chinese-lm"))
import common
import jieba
import overlap

jieba.setLogLevel(60)
CONTEXT = 64  # characters of the field's text kept before an item
REPORTED = [
    l.split("\t")
    for l in (Path(__file__).parent / "reported.tsv")
    .read_text(encoding="utf-8")
    .splitlines()
    if l.strip()
]

# Chat source quotas: oasst2 dropped (AI lectures/poetry); hundredcv hard-capped at <=10% per set.
QUOTA = {
    "meetings": 0.40,
    "tatoeba": 0.30,
    "kdconv": 0.20,
    "hundredcv": 0.10,
}
HUNDREDCV_MAX_SHARE = 0.10

# ASR disfluency, stutter, traditional 著 aspect particle, and known ground-truth typo filters for clean chat sets.
ASR_FILLER = re.compile(r"[呃嗯]")
ASR_STUTTER_1 = re.compile(r"([你我他她它这那就把给在去来活心放让有是的如除说和了])\1")
ASR_STUTTER_3 = re.compile(r"([一-龥])\1\1")
VALID_AAA = {
    "哈哈哈",
    "呵呵呵",
    "嘿嘿嘿",
    "行行行",
    "冲冲冲",
    "好好好",
    "对对对",
    "是是是",
}
ASR_STUTTER_2 = re.compile(r"([一-龥]{2})\1")
# Traditional aspect particle 著 (e.g. 坐著/拍著) that OpenCC t2s leaves untouched; allow legit 著名/著作/显著/etc.
TRAD_ZHU = re.compile(r"(?<![显名原土执编])著(?![名作述录称])")
VALID_ABAB = {
    "好的好的",
    "可以可以",
    "收到收到",
    "懂了懂了",
    "辛苦辛苦",
    "加油加油",
    "算了算了",
    "行吧行吧",
    "走吧走吧",
    "来吧来吧",
    "吃吧吃吧",
    "谢谢谢谢",
    "考虑考虑",
    "商量商量",
    "研究研究",
    "休息休息",
    "收拾收拾",
    "打听打听",
    "活动活动",
    "溜达溜达",
    "放松放松",
    "整理整理",
    "检查检查",
    "了解了解",
    "沟通沟通",
    "交流交流",
    "讨论讨论",
    "思考思考",
    "准备准备",
    "练习练习",
    "复习复习",
    "意思意思",
    "体验体验",
    "感受感受",
    "品尝品尝",
    "欣赏欣赏",
    "参观参观",
    "介绍介绍",
    "解释解释",
    "确认确认",
    "对比对比",
    "参考参考",
    "尝试尝试",
    "测试测试",
    "调整调整",
    "总结总结",
    "回顾回顾",
    "分析分析",
    "暖和暖和",
    "凉快凉快",
    "热闹热闹",
    "开心开心",
    "舒服舒服",
    "轻松轻松",
    "清醒清醒",
    "锻炼锻炼",
    "表现表现",
}
BAD_SOURCE_TYPOS = ("伯伯尔语", "差出来", "看的出来")

# Touch-only typo distribution (no fuzzy `confuse` under fuzzyMask=0).
TOUCH_TYPO_KINDS = ["slip", "omit", "double", "swap"]
TOUCH_TYPO_WEIGHTS = [50, 30, 10, 10]


def clean_chat_text(s):
    if not s:
        return None
    s = s.replace("甚么", "什么")
    if ASR_FILLER.search(s):
        return None
    if any(b in s for b in BAD_SOURCE_TYPOS):
        return None
    return s


def has_asr_stutter(s):
    if ASR_FILLER.search(s):
        return True
    if TRAD_ZHU.search(s):
        return True
    if ASR_STUTTER_1.search(s):
        return True
    for m in ASR_STUTTER_3.finditer(s):
        if m.group(0) not in VALID_AAA:
            return True
    for m in ASR_STUTTER_2.finditer(s):
        if m.group(0) not in VALID_ABAB:
            return True
    return False


def valid_chat_clause(ctx, c):
    if has_asr_stutter(c) or (ctx and has_asr_stutter(ctx)):
        return False
    # Empty-context 她/它 cannot be disambiguated from 他 without prior context.
    if not ctx and ("她" in c or "它" in c):
        return False
    return True


def texts(src, dev):
    """The held-out texts of each pool (chat by source), and the Wikinews articles they come from."""
    split = "dev" if dev else "test"
    chat = {s: [] for s in QUOTA}
    for source, s, _, turns in common.chat(src):
        if s == split and source in chat:
            for t in turns:
                ct = common.clean(t)
                ct = clean_chat_text(ct)
                if ct:
                    chat[source].append(ct)
    arts = common.news_split(src)[split]
    news = [t for _, _, ps in arts for t in map(common.clean, ps) if t]
    return {"chat": chat, "news": news}, [(i, title) for i, title, _ in arts]


def mix(lists, caps=None):
    """LISTS' items in turn, each source's share matching QUOTA while respecting optional per-source CAPS."""
    at = {s: 0 for s in lists}
    out = []
    while True:
        left = [
            s
            for s in lists
            if at[s] < len(lists[s])
            and (caps is None or s not in caps or at[s] < caps[s])
        ]
        if not left:
            return out
        s = min(left, key=lambda s: (at[s] / QUOTA[s], s))
        out.append((s, lists[s][at[s]]))
        at[s] += 1


def take_pooled(lists_or_flat, n, key, skip=(), caps=None, partial=False):
    """Take N unique items from either a per-source dict (quota-mixed with optional CAPS) or a flat list."""
    if isinstance(lists_or_flat, dict):
        at = {s: 0 for s in lists_or_flat}
        taken_src = {s: 0 for s in lists_or_flat}
        seen, out = set(), []
        while len(out) < n:
            left = [
                s
                for s in lists_or_flat
                if at[s] < len(lists_or_flat[s])
                and (caps is None or s not in caps or taken_src[s] < caps[s])
            ]
            if not left:
                break
            s = min(left, key=lambda s: (taken_src[s] / QUOTA[s], s))
            it = lists_or_flat[s][at[s]]
            at[s] += 1
            if skip and (it[0] + it[1]) in skip:
                continue
            k = key(it)
            if k in seen:
                continue
            seen.add(k)
            out.append(it)
            taken_src[s] += 1
        if len(out) < n and not partial:
            raise SystemExit(f"only {len(out)} items for a set of {n}")
        return out
    return unique(lists_or_flat, n, key, partial=partial, skip=skip)


def clause_items(rng, pool, lo, hi, is_chat=False):
    out = []
    for text in pool:
        for start, c in common.clauses(text):
            if lo <= len(c) <= hi:
                ctx = text[max(0, start - CONTEXT) : start]
                if is_chat and not valid_chat_clause(ctx, c):
                    continue
                sy = common.syllables(c)
                if sy:
                    out.append((ctx, c, sy))
    rng.shuffle(out)
    return out


def spread(items, lo, hi):
    """ITEMS (shuffled), a clause of each length from LO to HI in turn, so long ones aren't drowned out."""
    by = [[it for it in items if len(it[1]) == n] for n in range(lo, hi + 1)]
    return [it for row in itertools.zip_longest(*by) for it in row if it]


def word_items(rng, pool, is_chat=False):
    out = []
    for text in pool:
        at, reading = 0, common.reading(text)
        for w in jieba.cut(text):
            if 2 <= len(w) <= 4 and common.HAN_RUN.fullmatch(w):
                ctx = text[max(0, at - CONTEXT) : at]
                if is_chat and not valid_chat_clause(ctx, w):
                    at += len(w)
                    continue
                sy = reading[at : at + len(w)]
                if None not in sy:
                    out.append((ctx, w, sy))
            at += len(w)
    rng.shuffle(out)
    return out


def next_items(rng, pool, per_text, is_chat=False):
    out = []
    for text in pool:
        words, at, here = list(jieba.cut(text)), 0, []
        for w in words:
            if at >= 2 and len(w) <= 4 and common.HAN_RUN.fullmatch(w):
                ctx = text[max(0, at - CONTEXT) : at]
                if not is_chat or (not has_asr_stutter(ctx) and not has_asr_stutter(w)):
                    here.append((ctx, w))
            at += len(w)
        out += rng.sample(here, min(per_text, len(here)))
    rng.shuffle(out)
    return out


def with_touch_typo(rng, sy):
    """Touch-only typo (slip/omit/double/swap; 10 % two typos) — never injects fuzzy confusions under fuzzy=0."""
    kind = rng.choices(TOUCH_TYPO_KINDS, TOUCH_TYPO_WEIGHTS)[0]
    keys, kind = common.typo(rng, sy, kind)
    if rng.random() < 0.1:
        kind2 = rng.choices(TOUCH_TYPO_KINDS, TOUCH_TYPO_WEIGHTS)[0]
        keys, kind2 = common.typo(rng, [keys], kind2)
        kind += "+" + kind2
    return keys, kind


def fuzzy_southern(rng, sy):
    """Apply realistic Southern flat-tongue + nasal fuzzy spellings strictly within fuzzyMask=903
    (Z_ZH|C_CH|S_SH|AN_ANG|EN_ENG|IN_ING). Returns (keys, n_mutated, kinds_str)."""
    out = []
    n_flat = 0
    n_nasal = 0
    for s in sy:
        cur = s
        # Flat-tongue: zh/ch/sh -> z/c/s (primary Southern pattern), plus occasional reverse z/c/s -> zh/ch/sh
        if cur[:2] in ("zh", "ch", "sh"):
            cur = cur[0] + cur[2:]
            n_flat += 1
        elif cur[:1] in ("z", "c", "s") and rng.random() < 0.15:
            cur = cur[0] + "h" + cur[1:]
            n_flat += 1
        # Front/back nasal within AN_ANG | EN_ENG | IN_ING (not ian/iang or uan/uang which are outside 903!)
        if cur.endswith(("ang", "eng", "ing")) and not cur.endswith(("iang", "uang")):
            cur = cur[:-1]
            n_nasal += 1
        elif (
            cur.endswith(("an", "en", "in"))
            and not cur.endswith(("ian", "uan"))
            and rng.random() < 0.25
        ):
            cur = cur + "g"
            n_nasal += 1
        out.append(cur)
    kinds = []
    if n_flat:
        kinds.append(f"{n_flat} flat")
    if n_nasal:
        kinds.append(f"{n_nasal} nasal")
    return "".join(out), n_flat + n_nasal, "+".join(kinds)


def unique(items, n, key, partial=False, skip=()):
    seen, out = set(), []
    for it in items:
        if skip and (it[0] + it[1]) in skip:
            continue
        k = key(it)
        if k not in seen:
            seen.add(k)
            out.append(it)
        if len(out) == n:
            return out
    if partial:
        return out
    raise SystemExit(f"only {len(out)} items for a set of {n}")


def find_overlaps(corpus_dir, out_dir):
    items, _ = overlap.harness([out_dir])
    _, hit_items, _ = overlap.scan_corpus(corpus_dir, items)
    return {items[k][1] for k in hit_items}


def write(path, rows):
    path.write_text("".join("\t".join(r) + "\n" for r in rows), encoding="utf-8")


def cap_dict(n):
    return {"hundredcv": max(1, int(n * HUNDREDCV_MAX_SHARE))}


def build(pools, arts, out, dev, skip):
    rng = random.Random(2590 if dev else 259)
    typo_rng = random.Random(2591 if dev else 2592)
    fz_rng = random.Random(9030 if dev else 903)
    prefix = "dev-" if dev else ""
    scale = 0.5 if dev else 1
    write(out / f"{prefix}wikinews-articles.tsv", [(str(i), t) for i, t in arts])

    reported_off = [
        r for r in REPORTED if not (len(r) > 3 and r[3].startswith("fuzzy="))
    ]
    reported_fz = [r for r in REPORTED if len(r) > 3 and r[3].startswith("fuzzy=")]

    typos = []
    for src, n_sent, n_typo, n_abbr, n_part, n_next, n_fuzzy, per_text in (
        ("chat", 500, 300, 300, 300, 1000, 250, 2),
        ("news", 400, 200, 200, 200, 500, 150, 8),
    ):
        is_chat = src == "chat"
        n_sent_s = int(n_sent * scale)
        n_typo_s = int(n_typo * scale)
        n_abbr_s = int(n_abbr * scale)
        n_part_s = int(n_part * scale)
        n_next_s = int(n_next * scale)
        n_fuzzy_s = int(n_fuzzy * scale)

        if isinstance(pools[src], dict):
            clause_lists = {
                s: clause_items(rng, p, 2, 12, is_chat=is_chat)
                for s, p in pools[src].items()
            }
            sent = take_pooled(
                clause_lists,
                n_sent_s,
                lambda x: x[1],
                skip=skip,
                caps=cap_dict(n_sent_s),
            )
            sent_targets = {x[1] for x in sent}
            # Disjoint short clauses for typo (reverse order) and 3-12 char clauses for fuzzy-on-*
            short_rev = {
                s: [x for x in lst[::-1] if len(x[1]) <= 8 and x[1] not in sent_targets]
                for s, lst in clause_lists.items()
            }
            typo_items = take_pooled(
                short_rev, n_typo_s, lambda x: x[1], skip=skip, caps=cap_dict(n_typo_s)
            )
            typo_targets = {x[1] for x in typo_items}
            fuzzy_pool = {
                s: [
                    x
                    for x in lst
                    if 3 <= len(x[1]) <= 12
                    and x[1] not in sent_targets
                    and x[1] not in typo_targets
                ]
                for s, lst in clause_lists.items()
            }
            word_lists = {
                s: word_items(rng, p, is_chat=is_chat) for s, p in pools[src].items()
            }
            word_first = {s: lst[: len(lst) // 2] for s, lst in word_lists.items()}
            word_second = {s: lst[len(lst) // 2 :] for s, lst in word_lists.items()}
            next_lists = {
                s: next_items(rng, p, per_text, is_chat=is_chat)
                for s, p in pools[src].items()
            }
        else:
            clauses = clause_items(rng, pools[src], 2, 12, is_chat=False)
            sent = unique(clauses, n_sent_s, lambda x: x[1], skip=skip)
            sent_targets = {x[1] for x in sent}
            short_rev = [
                x for x in clauses[::-1] if len(x[1]) <= 8 and x[1] not in sent_targets
            ]
            typo_items = unique(short_rev, n_typo_s, lambda x: x[1], skip=skip)
            typo_targets = {x[1] for x in typo_items}
            fuzzy_pool = [
                x
                for x in clauses
                if 3 <= len(x[1]) <= 12
                and x[1] not in sent_targets
                and x[1] not in typo_targets
            ]
            words = word_items(rng, pools[src], is_chat=False)
            word_first = words[: len(words) // 2]
            word_second = words[len(words) // 2 :]
            next_lists = next_items(rng, pools[src], per_text, is_chat=False)

        # sent-* (fuzzy OFF)
        write(
            out / f"{prefix}sent-{src}.tsv",
            [(c, "".join(sy), t, " ".join(jieba.cut(t))) for c, t, sy in sent]
            + [
                (
                    r[0],
                    r[2] if len(r) > 2 and r[2] else "".join(common.reading(r[1])),
                    r[1],
                    " ".join(jieba.cut(r[1])),
                )
                for r in (reported_off if is_chat and not dev else [])
            ],
        )

        # abbr-* (83% standard first-letter + 17% zh/ch/sh full-initial, absorbing variants:chsh)
        n_chsh = int(round(n_abbr_s * 0.17))
        n_std = n_abbr_s - n_chsh
        abbr_std = take_pooled(
            word_first,
            n_std,
            lambda x: x[1],
            skip=skip,
            caps=cap_dict(n_std) if is_chat else None,
        )
        std_targets = {x[1] for x in abbr_std}
        if isinstance(word_first, dict):
            chsh_pool = {
                s: [
                    x
                    for x in lst
                    if x[1] not in std_targets
                    and any(y[:2] in ("zh", "ch", "sh") for y in x[2])
                ]
                for s, lst in word_first.items()
            }
        else:
            chsh_pool = [
                x
                for x in word_first
                if x[1] not in std_targets
                and any(y[:2] in ("zh", "ch", "sh") for y in x[2])
            ]
        abbr_chsh = take_pooled(
            chsh_pool,
            n_chsh,
            lambda x: x[1],
            skip=skip,
            caps=cap_dict(n_chsh) if is_chat else None,
        )
        write(
            out / f"{prefix}abbr-{src}.tsv",
            [(c, common.abbreviated(sy), t, "abbr") for c, t, sy in abbr_std]
            + [(c, common.abbreviated(sy, True), t, "chsh") for c, t, sy in abbr_chsh],
        )

        # partial-* (fixed quota balance: second half of EACH source's word list!)
        part = take_pooled(
            word_second,
            n_part_s,
            lambda x: x[1],
            skip=skip,
            caps=cap_dict(n_part_s) if is_chat else None,
        )
        write(
            out / f"{prefix}partial-{src}.tsv",
            [(c, common.partial(sy), t, "") for c, t, sy in part],
        )

        # typo (phone touch typos only; no fuzzy confusions)
        for c, t, sy in typo_items:
            keys, kind = with_touch_typo(typo_rng, sy)
            if keys != "".join(sy):
                typos.append((c, keys, t, kind))

        # next-* (cleaned contexts)
        nxt = take_pooled(
            next_lists,
            n_next_s,
            lambda x: x,
            skip=skip,
            caps=cap_dict(n_next_s) if is_chat else None,
        )
        write(out / f"{prefix}next-{src}.tsv", [(c, "", w, "") for c, w in nxt])

        # fuzzy-on-* (realistic 3-12 char clauses with Southern flat-tongue + nasal fuzzyMask=903)
        def make_fz_candidates(lst):
            out_fz = []
            for c, t, sy in lst:
                keys, n_mut, note = fuzzy_southern(fz_rng, sy)
                min_mut = 1 if len(t) <= 5 else 2
                if n_mut >= min_mut and keys != "".join(sy):
                    out_fz.append((c, t, keys, note))
            return out_fz

        if isinstance(fuzzy_pool, dict):
            fz_lists = {s: make_fz_candidates(lst) for s, lst in fuzzy_pool.items()}
            fz_picked = take_pooled(
                fz_lists,
                n_fuzzy_s,
                lambda x: x[1],
                skip=skip,
                caps=cap_dict(n_fuzzy_s),
                partial=True,
            )
        else:
            fz_picked = unique(
                make_fz_candidates(fuzzy_pool),
                n_fuzzy_s,
                lambda x: x[1],
                skip=skip,
                partial=True,
            )
        write(
            out / f"{prefix}fuzzy-on-{src}.tsv",
            [(c, keys, t, note) for c, t, keys, note in fz_picked]
            + [
                (
                    r[0],
                    r[2],
                    r[1],
                    r[3],
                )
                for r in (reported_fz if is_chat and not dev else [])
            ],
        )

    write(out / f"{prefix}typo.tsv", typos)

    # Long clauses (right-sized: 120 test / 60 dev; long-typo 100 test / 50 dev)
    rng = random.Random(5630 if dev else 563)
    slips = random.Random(5631 if dev else 5632)
    for src in ("chat", "news"):
        is_chat = src == "chat"
        n_long = int(120 * scale)
        n_ltypo = int(100 * scale)
        if isinstance(pools[src], dict):
            long_lists = {
                s: spread(clause_items(rng, p, 13, 25, is_chat=is_chat), 13, 25)
                for s, p in pools[src].items()
            }
            long = take_pooled(
                long_lists,
                n_long,
                lambda x: x[1],
                skip=skip,
                caps=cap_dict(n_long),
            )
        else:
            long = unique(
                spread(clause_items(rng, pools[src], 13, 25, is_chat=False), 13, 25),
                n_long,
                lambda x: x[1],
                skip=skip,
            )
        write(
            out / f"{prefix}long-{src}.tsv",
            [(c, "".join(sy), t, " ".join(jieba.cut(t))) for c, t, sy in long],
        )
        ltypo_rows = []
        for c, t, sy in long:
            keys, kind = with_touch_typo(slips, sy)
            if keys != "".join(sy):
                ltypo_rows.append((c, keys, t, kind))
            if len(ltypo_rows) == n_ltypo:
                break
        write(out / f"{prefix}long-typo-{src}.tsv", ltypo_rows)


def main():
    src, readings, out = sys.argv[1:4]
    rest = sys.argv[4:]
    dev = "--dev" in rest
    exclude = None
    if "--exclude-corpus" in rest:
        exclude = rest[rest.index("--exclude-corpus") + 1]
    common.use_readings(readings)
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    pools, arts = texts(src, dev)
    skip = set()
    for round_no in range(1, 20):
        build(pools, arts, out, dev, skip)
        if not exclude:
            break
        hits = find_overlaps(exclude, out)
        print(
            f"exclude-corpus round {round_no}: {len(hits)} overlapping items",
            flush=True,
        )
        if not hits:
            break
        skip |= hits
    else:
        raise SystemExit("exclude-corpus did not converge")


if __name__ == "__main__":
    main()
