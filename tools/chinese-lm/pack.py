"""Turns the corpus into training tokens, with pinyin examples in the text and word boundaries beside it.

  pack.py RUN_DIR SPLIT SEED [-SOURCE...]       SPLIT: train or dev; -SOURCE leaves a chat source out (a pilot)

Writes RUN_DIR/data/SPLIT.SEED.bin (uint16 token ids, each segment as <s> text </s>) and SPLIT.SEED.wb (one
byte per token: 1 when a word ends at that token, 0 when it doesn't, 2 when it doesn't count); a pilot's names
end in -without-SOURCE. The corpus files are mixed by passes over each: Wikipedia's BASE samples it, Wikinews
takes BASE's passes, and each SHARE source (chat, the extra Wikimedia corpora, and the synthetic colloquial
source) takes its SHARE of the training characters (#557's mix), but no more than MAX_PASSES over it. Each pass
draws its own examples.

A pinyin example sits in the text in front of a span of words: <T>, the letters typed for the span, <S>, the
span's characters, <E>, then the text goes on. About one span per EVERY characters starts one, at a word
boundary inside a run of Han characters. The span is 1-2 words (half), 3-5 words, or the rest of the clause,
at most MAX_SPAN characters and MAX_LETTERS letters, the loader's: core gives the model a whole long input
(#563). The letters typed are, for the span's syllables, read for its whole clause (common.syllables):
- 43 %: full pinyin;
- 24 %: full pinyin with a phone typo or a single pinyin confusion (common.typo, with the app's other fuzzy
  pairs; 10 % of them two);
- 3 %: whole-span fuzzy pinyin (common.fuzzy_span: flat/retroflex and/or front/back nasal confusions across
  eligible syllables, including compound confusions like shen -> seng, #620; falls back to full pinyin if none);
- 10 %: each syllable's first letter (spans of 2-6 characters), zh, ch and sh whole in a third of them (chsh);
- 15 %: full pinyin with the last syllable cut to its first letters (ranh → 然后);
- 5 %: some syllables, at random, cut to their first letter (nihaom → 你好吗).
Half of the examples type lve and nve as lue and nue (common.ue).
A fifth of the spans whose last word has two characters or more end inside it (CUT): the letters and the span
stop at the same character, and the rest of the word follows <E> as text. The span's last character then
teaches the <B> logit whether the text there ends a word (#502).
LOADER of the examples also come as a segment of their own, as the loader writes one (zh_lm.cpp
contextTokens()): <s>, the field's text before the span, its last CONTEXT characters (none in EMPTY of them),
and the example, with no earlier example in it. Each clause of a SHARE source line also comes typed alone, ALONE
times with letters of their own:
<s> and its example, as the loader writes one in an empty field.
train.py doesn't train the model to predict the typed letters, only the span after <S> and the <E> closing it.
Word boundaries are jieba's; they teach the <B> logit (tokenizer.py) for the next words after a commit.
"""

import hashlib
import multiprocessing as mp
import random
import shutil
import sys
from pathlib import Path

sys.path.insert(
    0, str(Path(__file__).resolve().parent)
)  # python -I leaves the script's folder out
import common
import jieba
import numpy as np
import sentencepiece as spm

jieba.setLogLevel(60)
BASE = {"wikipedia": 0.6, "wikinews": 3.0}
SHARE = {
    "meetings": 0.08,
    "hundredcv": 0.04,
    "tatoeba": 0.015,
    "kdconv": 0.01,
    "oasst2": 0.005,
    # Running text with idioms (#557's r10): Wikisource's vernacular, Wikiquote, Wikibooks, Wikivoyage.
    "wikisource": 0.04,
    "wikiquote": 0.005,
    "wikibooks": 0.005,
    "wikivoyage": 0.0025,
    common.SYNTHETIC: 0.02,
}
# A SHARE source (chat, extra Wikimedia corpora, synthetic) is read at most this often per pack, its share
# falling short: r8 reads its 6 packs about 1.5 times, so up to 36 times in all (r3-r7: 3 packs, 1.6 times).
# #557's r3, uncapped, read the meetings 47 times per run and Tatoeba 37: their dev loss rose from step 1500
# (3.8 to 7.1 nats per character for the meetings, above a model's that never read them), and with it the slips
# and news sets fell. At 1.5 (r4) the slips stayed 4 points below r2's on the dev sets; at 4 (r6) they passed
# r2's, the news sets within a point, and no source's dev loss rose; at 8 (r7a), nothing more.
MAX_PASSES = 4
EVERY = 30
MAX_SPAN = 25
MAX_LETTERS = 64  # zh_lm.h's
CONTEXT = 64  # zh_lm.cpp's CONTEXT_CHARS
LONG_CONTEXT_MIN = 64
LONG_CONTEXT_MAX = 256  # aligned with zh_lm.cpp active 256-token hysteresis window
LONG_CHUNK_MIN = 200
LONG_CHUNK_MAX = 320
CUT = 0.2
LOADER = 0.15
LONG_MAX_EXAMPLES = 2
# A share of the loader-shaped examples come with an empty field, the span alone (#557): the slips set's phrases
# are typed so, and without LCCC only the SHARE sources' clauses (ALONE) ever came so.
EMPTY = 0.5
LONG_EMPTY = 0.15
# Matching engines/sebtype-lm/cjk_context.h isTurnPunct()
CJK_TURN_PUNCT = frozenset("。！？!?….;；:：,，、")
# How often each clause of a SHARE source also comes typed alone, in an empty field, each time typed anew.
# Without them 3 % of the examples have no text before them, almost all Wikipedia's; LCCC's tens of millions of
# short turns gave r2 those of everyday phrases, and #557's r3 lost the slips set's (buaoyisi → 不要太, not
# 不好意思) typed so. Its r4, each line's first clause once, won back half of the dev slips it lost; these
# examples repeat no text, so don't make the text-only training overfit as more passes over the SHARE sources
# did (MAX_PASSES).
ALONE = 2
WORKERS = 12

sp = piece = None
BOS = EOS = T = S = E = None


def init(run):
    global sp, piece, BOS, EOS, T, S, E
    sp = spm.SentencePieceProcessor(model_file=str(Path(run) / "data/tokenizer.model"))
    BOS, EOS = sp.bos_id(), sp.eos_id()
    T, S, E = (sp.piece_to_id(p) for p in ("<T>", "<S>", "<E>"))
    piece = {}
    common.use_readings(Path(run) / "data/readings.tsv")


def ids(ch):
    if ch not in piece:
        piece[ch] = sp.encode(ch)
    return piece[ch]


def typed_for(rng, sy):
    r = rng.random()
    if r < 0.43:
        keys = "".join(sy)
    elif r < 0.67:
        keys, _ = common.typo(rng, sy, fuzzy_pairs=True)
        if rng.random() < 0.1:
            keys, _ = common.typo(
                rng, [keys], rng.choice(["slip", "omit", "double", "swap"])
            )
    elif r < 0.70:
        keys = common.fuzzy_span(rng, sy)
        if keys is None:
            keys = "".join(sy)
    elif r < 0.80 and 2 <= len(sy) <= 6:
        keys = common.abbreviated(sy, rng.random() < 1 / 3)
    elif r < 0.95:
        last = sy[-1][: rng.randint(1, max(1, len(sy[-1]) - 1))]
        keys = "".join(sy[:-1]) + last
    else:
        keys = "".join(x[0] if rng.random() < 0.3 else x for x in sy)
    return common.ue(keys) if rng.random() < 0.5 else keys


def text_tokens(toks, wb, text, ends=True):
    """TEXT's tokens and their word-end labels (ENDS: at its last character; else none count)."""
    for i, c in enumerate(text):
        p = ids(c)
        toks.extend(p)
        wb.extend([2] * (len(p) - 1) + [int(i == len(text) - 1) if ends else 2])


def example(toks, wb, keys, words, cut):
    """<T> KEYS <S> the WORDS <E>, the last word's last CUT characters after <E> as text."""
    toks.append(T)
    wb.append(2)
    for c in keys:
        toks.extend(ids(c))
        wb.extend([2] * len(ids(c)))
    toks.append(S)
    wb.append(2)
    for j, word in enumerate(words):
        for i, c in enumerate(word):
            if cut and j == len(words) - 1 and i == len(word) - cut:
                toks.append(E)
                wb.append(2)
            p = ids(c)
            toks.extend(p)
            wb.extend([2] * (len(p) - 1) + [int(i == len(word) - 1)])
    if not cut:
        toks.append(E)
        wb.append(2)


def span_at(words, w, at, n, clause_end, reading):
    """The span of up to N words from word W (character AT) that fits its clause, MAX_SPAN and MAX_LETTERS, and
    the word after it."""
    span, k = "", w
    while (
        k < len(words)
        and k < w + n
        and at + len(span) + len(words[k]) <= min(clause_end[at], at + MAX_SPAN)
        and None not in reading[at : at + len(span) + len(words[k])]
        and len("".join(reading[at : at + len(span) + len(words[k])])) <= MAX_LETTERS
    ):
        span += words[k]
        k += 1
    return span, k


def join_turns_cjk(turns: list[str]) -> str:
    """Join consecutive CJK turns/paragraphs matching PR 1 runtime (cjk_context.h: insert '。' if unpunctuated)."""
    out: list[str] = []
    for raw in turns:
        t = raw.strip()
        if not t:
            continue
        if out and out[-1][-1] not in CJK_TURN_PUNCT:
            out.append("。")
        out.append(t)
    return "".join(out)


def pack_long_chunks(
    turns: list[str],
    min_chars: int = LONG_CHUNK_MIN,
    max_chars: int = LONG_CHUNK_MAX,
) -> list[str]:
    """Group consecutive turns/paragraphs into contiguous 200-450 char chunks joined by '。'."""
    chunks: list[str] = []
    cur: list[str] = []
    cur_len = 0
    for raw in turns:
        t = raw.strip()
        if not t:
            continue
        sep = 1 if (cur and cur[-1][-1] not in CJK_TURN_PUNCT) else 0
        if cur and cur_len + sep + len(t) > max_chars:
            joined = join_turns_cjk(cur)
            if len(joined) >= min_chars:
                chunks.append(joined)
            cur = [t]
            cur_len = len(t)
        else:
            cur.append(t)
            cur_len += sep + len(t)
    if cur:
        joined = join_turns_cjk(cur)
        if len(joined) >= min_chars:
            chunks.append(joined)
    return chunks


def segment(rng, text, toks, wb, records, alone=False, *, long_context=False):
    words = list(jieba.cut(text))
    toks.append(BOS)
    wb.append(2)
    reading = common.reading(text)
    # Where each Han run (clause) ends, to bound the spans.
    clause_end, end = [0] * len(text), len(text)
    for i in range(len(text) - 1, -1, -1):
        if not common.HAN.match(text[i]):
            end = i
        clause_end[i] = end
    if alone:
        clauses = []
        at = 0
        for w, word in enumerate(words):
            # A clause starts with its first Han word.
            if common.HAN.match(word[0]) and (
                at == 0 or not common.HAN.match(text[at - 1])
            ):
                span, k = span_at(words, w, at, len(words), clause_end, reading)
                if span:
                    clauses.append((w, at, span, k))
            at += len(word)
        if long_context:
            # Cap empty-field standalone clauses per long chunk so colloquial empty-field spans
            # stay well-represented without swamping 64..256-char long-context loader records.
            picked = rng.sample(clauses, 2) if len(clauses) > 2 else clauses
            for w, at, span, k in picked:
                rec, rb = [BOS], [2]
                example(
                    rec,
                    rb,
                    typed_for(rng, reading[at : at + len(span)]),
                    words[w:k],
                    0,
                )
                rec.append(EOS)
                rb.append(2)
                records.append((rec, rb))
        else:
            for w, at, span, k in clauses:
                for _ in range(ALONE):
                    rec, rb = [BOS], [2]
                    example(
                        rec,
                        rb,
                        typed_for(rng, reading[at : at + len(span)]),
                        words[w:k],
                        0,
                    )
                    records.append((rec, rb))
    if long_context:
        # 1. Clean text pass (<s> clean_text </s>) with full wb labels and ZERO <T>/<S>/<E> noise
        #    so nextWords(), <B> boundary prediction, and plain() see exact runtime clean context.
        for word in words:
            text_tokens(toks, wb, word)
        toks.append(EOS)
        wb.append(2)
        # 2. 100% clean loader-shaped span records (capped at LONG_MAX_EXAMPLES per chunk so
        #    prefix text repetition stays <= ~1x clean text):
        #    <s> [0 or up to 256 chars of CLEAN prior text, ZERO prior <T>/<S>/<E>] <T> typed <S> target <E> </s>
        candidates = []
        at, w = 0, 0
        while w < len(words):
            word = words[w]
            if common.HAN.match(word[0]) and rng.random() < len(word) / EVERY:
                r = rng.random()
                n = (
                    rng.randint(1, 2)
                    if r < 0.5
                    else rng.randint(3, 5)
                    if r < 0.8
                    else len(words)
                )
                span, k = span_at(words, w, at, n, clause_end, reading)
                cut = 0
                if k > w and len(words[k - 1]) > 1 and rng.random() < CUT:
                    cut = rng.randint(1, len(words[k - 1]) - 1)
                if span:
                    candidates.append((at, w, k, span, cut))
                    at += len(span)
                    w = k
                    continue
            at += len(word)
            w += 1
        if len(candidates) > LONG_MAX_EXAMPLES:
            candidates = rng.sample(candidates, LONG_MAX_EXAMPLES)
        for c_at, c_w, c_k, c_span, c_cut in candidates:
            keys = typed_for(rng, reading[c_at : c_at + len(c_span) - c_cut])
            rec, rb = [BOS], [2]
            if rng.random() >= LONG_EMPTY and c_at > 0:
                ctx_len = (
                    LONG_CONTEXT_MAX
                    if rng.random() < 0.75
                    else rng.randint(LONG_CONTEXT_MIN, LONG_CONTEXT_MAX)
                )
                text_tokens(rec, rb, text[max(0, c_at - ctx_len) : c_at], ends=False)
            example(rec, rb, keys, words[c_w:c_k], c_cut)
            rec.append(EOS)
            rb.append(2)
            records.append((rec, rb))
        return
    loader_prob = LOADER
    empty_prob = EMPTY
    at, w = 0, 0
    while w < len(words):
        word = words[w]
        if common.HAN.match(word[0]) and rng.random() < len(word) / EVERY:
            r = rng.random()
            n = (
                rng.randint(1, 2)
                if r < 0.5
                else rng.randint(3, 5)
                if r < 0.8
                else len(words)
            )
            span, k = span_at(words, w, at, n, clause_end, reading)
            # Some spans end inside their last word, so that the <B> logit at a span's end learns from the
            # text whether a word ends there: were every span whole words, the letters running out would say.
            cut = 0
            if k > w and len(words[k - 1]) > 1 and rng.random() < CUT:
                cut = rng.randint(1, len(words[k - 1]) - 1)
            if span:
                # The cut word's reading is the whole word's (重 of 重庆 is chong, #557).
                keys = typed_for(rng, reading[at : at + len(span) - cut])
                example(toks, wb, keys, words[w:k], cut)
                if rng.random() < loader_prob:
                    rec, rb = [BOS], [2]
                    # The context's word ends count once, in the text.
                    if rng.random() >= empty_prob and at > 0:
                        text_tokens(
                            rec, rb, text[max(0, at - CONTEXT) : at], ends=False
                        )
                    example(rec, rb, keys, words[w:k], cut)
                    records.append((rec, rb))
                at += len(span)
                w = k
                continue
        text_tokens(toks, wb, word)
        at += len(word)
        w += 1
    toks.append(EOS)
    wb.append(2)


def work(job):
    if len(job) == 4:
        lines, seed, chat, long_context = job
    else:
        lines, seed, chat = job
        long_context = False
    rng = random.Random(seed)
    toks, wb, records = [], [], []
    for line in lines:
        segment(
            rng,
            line.rstrip("\n"),
            toks,
            wb,
            records,
            chat,
            long_context=long_context,
        )
    for rec, rb in records:
        toks += rec
        wb += rb
    return np.array(toks, dtype=np.uint16), np.array(wb, dtype=np.uint8)


def passes(corpus, split, without):
    """Passes over each corpus file: BASE's, and for each chat source its SHARE of all the characters, at most
    MAX_PASSES."""
    share = {
        n: s
        for n, s in SHARE.items()
        if n != common.SYNTHETIC or (corpus / f"{n}.txt").is_file()
    }
    if split == "dev":
        return {n: 1 for n in [*BASE, *share] if n != common.SYNTHETIC}
    chars = {
        n: sum(len(l) - 1 for l in open(corpus / f"{n}.txt", encoding="utf-8"))
        for n in [*BASE, *share]
    }
    share = {n: s for n, s in share.items() if n not in without}
    total = sum(BASE[n] * chars[n] for n in BASE) / (1 - sum(share.values()))
    out = dict(BASE) | {
        n: min(MAX_PASSES, s * total / chars[n]) for n, s in share.items()
    }
    total = sum(p * chars[n] for n, p in out.items())
    for n, p in out.items():
        print(
            f"{n}: {chars[n] / 1e6:.1f}M characters, {p:.2f} passes, {100 * p * chars[n] / total:.1f} %"
        )
    return out


def jobs(corpus, split, seed, without):
    rng = random.Random(seed)
    n = 0
    for name, p in passes(corpus, split, without).items():
        lines = open(
            corpus / (f"{name}.txt" if split == "train" else f"{name}.dev.txt"),
            encoding="utf-8",
        ).readlines()
        # Whole passes, then a sample of the lines for the fraction left.
        for k in range(int(p) + (p % 1 > 0)):
            part = (
                lines if k < int(p) else rng.sample(lines, round(len(lines) * (p % 1)))
            )
            part = part[:]
            rng.shuffle(part)
            for i in range(0, len(part), 20000):
                n += 1
                yield part[i : i + 20000], seed * 1_000_003 + n, name in SHARE


def long_context_jobs(run: Path, split: str, seed: int, without: list[str]):
    """Build contiguous multi-turn dialogue and multi-paragraph (200-450 char) jobs for --long-context FT."""
    import corpus as corpus_mod

    rng = random.Random(seed)
    src = run / "data/src"
    corpus_dir = run / "data/corpus"
    corpus_mod.init(run)

    # 1. Contiguous multi-turn dialogues from src/ (respecting exact split & scrubbing against ALL eval sets)
    dialogue_sources = sorted(
        {"meetings", "hundredcv", "kdconv", "oasst2"} - set(without)
    )
    dialogue_set = set(dialogue_sources)
    by_source: dict[str, list[str]] = {s: [] for s in dialogue_sources}
    if src.is_dir():
        for source, sp_name, _, turns in common.chat(src):
            if source not in dialogue_set or sp_name != split:
                continue
            cleaned = []
            for t in turns:
                c = common.clean(t)
                if c and len(c) >= 4 and (split != "train" or not corpus_mod.leaks(c)):
                    cleaned.append(c)
            for chunk in pack_long_chunks(cleaned):
                if split != "train" or not corpus_mod.leaks(chunk):
                    by_source[source].append(chunk)

        # 2. Multi-paragraph Wikinews articles from exact split
        if (
            "wikinews" not in without
            and (src / "zhwikinews-20261101.xml.bz2").is_file()
        ):
            news = common.news_split(src)
            wn_chunks: list[str] = []
            for _, _, ps in news[split]:
                cleaned = [
                    c
                    for p in ps
                    if (c := common.clean(p))
                    and len(c) >= 10
                    and (split != "train" or not corpus_mod.leaks(c))
                ]
                for chunk in pack_long_chunks(cleaned):
                    if split != "train" or not corpus_mod.leaks(chunk):
                        wn_chunks.append(chunk)
            by_source["wikinews"] = wn_chunks

    # 3. Multi-paragraph chunks from corpus/*.txt (already split-clean & deduped; re-scrubbed against new eval sets)
    for name in ("wikipedia", "wikisource", "wikibooks", "wikivoyage", "wikiquote"):
        if name in without:
            continue
        p = corpus_dir / (f"{name}.txt" if split == "train" else f"{name}.dev.txt")
        if not p.is_file() or p.stat().st_size == 0:
            continue
        paras = []
        with open(p, encoding="utf-8") as fh:
            for line in fh:
                s = line.rstrip("\n")
                if s and (split != "train" or not corpus_mod.leaks(s)):
                    paras.append(s)
        chunks = [
            ch
            for ch in pack_long_chunks(paras)
            if split != "train" or not corpus_mod.leaks(ch)
        ]
        by_source[name] = chunks

    # 4. Colloquial single-utterance sources (tatoeba + synthetic-colloquial) kept as clean utterances
    #    so casual chat and typo balance never regress during --long-context continual FT.
    for name in ("tatoeba", common.SYNTHETIC):
        if name in without:
            continue
        if name == common.SYNTHETIC and split == "dev":
            continue
        p = corpus_dir / (f"{name}.txt" if split == "train" else f"{name}.dev.txt")
        if not p.is_file() or p.stat().st_size == 0:
            continue
        colloq = []
        with open(p, encoding="utf-8") as fh:
            for line in fh:
                s = line.rstrip("\n")
                if s and (split != "train" or not corpus_mod.leaks(s)):
                    colloq.append(s)
        by_source[name] = colloq

    # Weight chat/colloquial dialogues for multi-turn continual FT while capping encyclopedic/classical prose
    ft_passes = {
        "meetings": 4.0,
        "hundredcv": 4.0,
        "kdconv": 4.0,
        "oasst2": 3.0,
        "tatoeba": 4.0,
        common.SYNTHETIC: 4.0,
        "wikinews": 4.0,
        "wikisource": 0.15,
        "wikibooks": 1.0,
        "wikivoyage": 1.0,
        "wikiquote": 1.0,
        "wikipedia": 0.20,
    }
    n = 0
    for name in sorted(by_source):
        lines = by_source[name]
        if not lines:
            continue
        p = 1.0 if split == "dev" else ft_passes.get(name, 1.0)
        use_alone = name in SHARE and split == "train"
        print(
            f"[long-context] {name}: {len(lines)} chunks ({sum(len(l) for l in lines) / 1e6:.2f}M chars), {p:.2f} passes",
            flush=True,
        )
        for k in range(int(p) + (p % 1 > 0)):
            part = (
                lines if k < int(p) else rng.sample(lines, round(len(lines) * (p % 1)))
            )
            part = part[:]
            rng.shuffle(part)
            for i in range(0, len(part), 10000):
                n += 1
                yield part[i : i + 10000], seed * 1_000_003 + n, use_alone, True


def resolve_pack_output(
    run: Path,
    name: str,
    *,
    long_context: bool,
    out_dir: Path | None = None,
    overwrite: bool = False,
) -> Path:
    """Resolve output directory and guard against overwriting existing shards in --long-context mode."""
    target_dir = (
        Path(out_dir)
        if out_dir is not None
        else (run / "data-long" if long_context else run / "data")
    )
    target_dir.mkdir(parents=True, exist_ok=True)
    if long_context and not overwrite:
        for ext in (".bin", ".wb"):
            existing = target_dir / f"{name}{ext}"
            if existing.exists():
                raise FileExistsError(
                    f"Refusing to overwrite existing {existing} in --long-context mode "
                    f"(pass --overwrite or a different --out-dir)"
                )
    base_data = (run / "data").resolve()
    if target_dir.resolve() != base_data:
        src_tok = run / "data" / "tokenizer.model"
        dst_tok = target_dir / "tokenizer.model"
        if src_tok.is_file():
            if dst_tok.exists():
                if (
                    hashlib.sha256(dst_tok.read_bytes()).hexdigest()
                    != hashlib.sha256(src_tok.read_bytes()).hexdigest()
                ):
                    raise ValueError(
                        f"Tokenizer mismatch between {src_tok} and existing {dst_tok}"
                    )
            else:
                shutil.copy2(src_tok, dst_tok)
    return target_dir


def count_long_context_tokens(
    arr: np.ndarray, bos_id: int, t_id: int, eos_id: int
) -> tuple[int, int, int]:
    """Return (clean_text_tokens, loader_prefix_tokens, loader_span_tokens) for a --long-context buffer."""
    total = len(arr)
    if total == 0:
        return 0, 0, 0
    bos_pos = np.flatnonzero(arr == bos_id)
    eos_pos = np.flatnonzero(arr == eos_id)
    t_pos = np.flatnonzero(arr == t_id)
    if len(t_pos) == 0 or len(bos_pos) == 0 or len(bos_pos) != len(eos_pos):
        return total, 0, 0
    rec_idx = np.searchsorted(bos_pos, t_pos, side="right") - 1
    valid = (rec_idx >= 0) & (t_pos < eos_pos[rec_idx])
    rec_idx = rec_idx[valid]
    t_pos = t_pos[valid]
    prefix_toks = int(np.sum(t_pos - bos_pos[rec_idx] - 1))
    span_toks = int(np.sum(eos_pos[rec_idx] - t_pos + 2))
    clean_toks = max(0, total - prefix_toks - span_toks)
    return clean_toks, prefix_toks, span_toks


def main(run, split, seed, *args):
    run, seed = Path(run), int(seed)
    long_context = False
    overwrite = False
    out_dir_arg: Path | None = None
    without = []
    i = 0
    while i < len(args):
        a = args[i]
        if a in ("--long-context", "--continual-ft"):
            long_context = True
        elif a == "--overwrite":
            overwrite = True
        elif a == "--out-dir":
            if i + 1 >= len(args):
                raise ValueError("--out-dir requires a path")
            out_dir_arg = Path(args[i + 1])
            i += 1
        elif a.startswith("--out-dir="):
            out_dir_arg = Path(a.split("=", 1)[1])
        else:
            without.append(a.lstrip("-"))
        i += 1
    name = f"{split}.{seed}" + "".join(f"-without-{w}" for w in without)
    out = resolve_pack_output(
        run,
        name,
        long_context=long_context,
        out_dir=out_dir_arg,
        overwrite=overwrite,
    )
    if long_context:
        jl = list(long_context_jobs(run, split, seed, without))
    else:
        jl = list(jobs(run / "data/corpus", split, seed, without))
    random.Random(seed).shuffle(jl)  # the sources mixed through the file
    sp_ids = None
    if long_context:
        sp_main = spm.SentencePieceProcessor(
            model_file=str(run / "data/tokenizer.model")
        )
        sp_ids = (sp_main.bos_id(), sp_main.piece_to_id("<T>"), sp_main.eos_id())
    with (
        open(out / f"{name}.bin", "wb") as ft,
        open(out / f"{name}.wb", "wb") as fw,
        mp.Pool(WORKERS, init, (run,)) as pool,
    ):
        total = 0
        clean_toks = prefix_toks = span_toks = 0
        for k, (t, w) in enumerate(pool.imap(work, jl, chunksize=1)):
            assert len(t) == len(w)
            ft.write(t.tobytes())
            fw.write(w.tobytes())
            total += len(t)
            if sp_ids is not None:
                c_n, p_n, s_n = count_long_context_tokens(t, *sp_ids)
                clean_toks += c_n
                prefix_toks += p_n
                span_toks += s_n
            if k % 50 == 0:
                print(f"PROGRESS {k}/{len(jl)} tokens {total / 1e9:.3f}B", flush=True)
    print(f"{name}: {total / 1e9:.3f}B tokens", flush=True)
    if sp_ids is not None and total > 0:
        print(
            f"[long-context] token mix: clean_text={clean_toks / 1e6:.2f}M ({100 * clean_toks / total:.1f}%), "
            f"loader_prefix={prefix_toks / 1e6:.2f}M ({100 * prefix_toks / total:.1f}%), "
            f"loader_span={span_toks / 1e6:.2f}M ({100 * span_toks / total:.1f}%)",
            flush=True,
        )


if __name__ == "__main__":
    main(*sys.argv[1:])
