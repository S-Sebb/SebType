"""Turns SebType's Japanese corpus into training tokens with kana-input examples and word boundaries.

  pack.py RUN_DIR SPLIT SEED [-SOURCE...]     SPLIT: train or dev

Writes RUN_DIR/data/SPLIT.SEED.bin (uint16 token ids, each segment as <s> text </s>) and
SPLIT.SEED.wb (uint8 per token: 1 at Sudachi SplitMode.B morpheme end, 0 inside a morpheme,
2 where boundary loss does not apply).

An example sits in front of a span of Japanese morphemes: <T>typed<S>span<E>, where TYPED is
canonical hiragana (+ optional trailing ASCII romaji letters):
- 55 %: clean canonical hiragana for the span;
- 20 %: noisy hiragana (simulated QWERTY/dakuten/swap/omit romaji typos run through the
        romaji->hiragana FSM, plus kana-level dakuten/small-kana/omission slips);
- 15 %: 2-5 mora prefix completion (for 1-2 morpheme spans >= 4 morae containing kanji/katakana);
- 10 %: full hiragana up to the last mora + 1-2 leading ASCII romaji letters (にほんg -> 日本語).

A fifth of spans whose last morpheme can be cleanly split (kana-only or trailing okurigana) end
mid-morpheme (CUT) so <B> learns true word endings at <E>. LOADER of examples also appear as
standalone loader-shaped segments (<s> [context] <T>typed<S>span<E>), and each clause of a
SHARE source appears typed alone ALONE times in an empty field.
"""

import multiprocessing as mp
import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import common
import numpy as np
import sentencepiece as spm

# Domain-balanced packing weights (rebalanced so modern conversational & news Japanese makes up
# ~9.75 % of raw characters and ~25 % of <T><S><E> conversion examples instead of collapsing under
# Wikipedia's 1.74B chars). Across 6 shards (5.96B tokens), modern chat/news sources stay within
# ~30-36 total passes (matching chinese-lm #557's non-overfitting sweet spot).
PASSES = {
    "wikipedia": 0.22,
    "aozora": 0.16,
    "wikisource": 0.60,
    "tatoeba": 6.0,
    "wikinews": 6.0,
    "wikibooks": 5.0,
    "aya": 6.0,
    "wikivoyage": 5.0,
    "oasst2": 6.0,
}
# Standalone empty-field clause examples per source (adds fresh <T> draws without repeating raw text).
ALONE_PER_SOURCE = {
    "tatoeba": 3,
    "wikinews": 3,
    "aya": 3,
    "oasst2": 3,
    "wikibooks": 2,
    "wikivoyage": 2,
    "aozora": 1,
    "wikisource": 1,
}
EVERY = 30
MAX_SPAN = 25
MAX_INPUT = 64  # ja_lm.h's MAX_INPUT
CONTEXT = 64  # ja_lm.cpp's CONTEXT_CHARS
CUT = 0.2
LOADER = 0.15
EMPTY = 0.5
ALONE = 2  # default for segment(..., alone=True) unit tests
WORKERS = 12

sp = piece = sudachi_tok = None
BOS = EOS = T = S = E = None


def init(run):
    global sp, piece, sudachi_tok, BOS, EOS, T, S, E
    import sudachipy

    sp = spm.SentencePieceProcessor(model_file=str(Path(run) / "data/tokenizer.model"))
    BOS, EOS = sp.bos_id(), sp.eos_id()
    T, S, E = (sp.piece_to_id(p) for p in ("<T>", "<S>", "<E>"))
    piece = {}
    sudachi_tok = sudachipy.Dictionary().tokenizer()


def ids(ch: str) -> list[int]:
    if ch not in piece:
        piece[ch] = sp.encode(ch)
    return piece[ch]


def tokenize_line(text: str) -> list[tuple[str, str | None, bool]]:
    """Return [(surface, hira_or_none, is_ja_clause_morpheme)] via SudachiPy SplitMode.B."""
    import sudachipy

    out = []
    for m in sudachi_tok.tokenize(text, sudachipy.SplitMode.B):
        surf = m.surface()
        if common.RE_JA_CLAUSE.fullmatch(surf):
            rd = common.morpheme_hira(m)
            out.append((surf, rd, rd is not None))
        else:
            out.append((surf, None, False))
    return out


def choose_cut(rng, word: str, rd: str) -> int:
    """Return a clean mid-morpheme cut length (chars removed from end) or 0."""
    if len(word) < 2 or not rd:
        return 0
    if common.RE_KANA_ONLY.fullmatch(word) and len(rd) == len(word):
        return rng.randint(1, len(word) - 1)
    # Mixed kanji + hiragana okurigana: only cut trailing hiragana matching end of reading.
    max_k = 0
    while (
        max_k + 1 < len(word)
        and max_k + 1 < len(rd)
        and common.RE_HIRA_CHAR.fullmatch(word[-(max_k + 1)])
        and word[-(max_k + 1)] == rd[-(max_k + 1)]
    ):
        max_k += 1
    if max_k >= 1:
        return rng.randint(1, max_k)
    return 0


def typed_for(rng, hira: str, n_morphemes: int, span_text: str, cut: int) -> str:
    r = rng.random()
    if r < 0.55:
        keys = hira
    elif r < 0.75:
        keys = common.noisy_hira(rng, hira)
    elif (
        r < 0.90
        and not cut
        and 1 <= n_morphemes <= 2
        and (common.RE_KANJI.search(span_text) or common.RE_KATA_CHAR.search(span_text))
    ):
        keys = common.prefix_hira(rng, hira) or hira
    else:
        keys = common.partial_romaji_tail(rng, hira)
    return keys[:MAX_INPUT]


def text_tokens(toks: list[int], wb: list[int], text: str, ends: bool = True):
    """Append TEXT's tokens and word-end labels (ENDS: 1 on last char, else 2 on all)."""
    for i, c in enumerate(text):
        p = ids(c)
        toks.extend(p)
        wb.extend([2] * (len(p) - 1) + [int(i == len(text) - 1) if ends else 2])


def example(toks: list[int], wb: list[int], keys: str, words: list[str], cut: int):
    """Append <T> KEYS <S> WORDS <E>, placing the last word's trailing CUT chars after <E>."""
    toks.append(T)
    wb.append(2)
    for c in keys:
        p = ids(c)
        toks.extend(p)
        wb.extend([2] * len(p))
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


def span_at(morphemes, w: int, max_n: int):
    """Collect up to MAX_N contiguous readable Japanese morphemes fitting MAX_SPAN and MAX_INPUT."""
    words, hira_parts = [], []
    chars = rlen = 0
    k = w
    while k < len(morphemes) and k < w + max_n:
        surf, rd, is_ja = morphemes[k]
        if not is_ja or rd is None:
            break
        if chars + len(surf) > MAX_SPAN or rlen + len(rd) > MAX_INPUT:
            break
        words.append(surf)
        hira_parts.append(rd)
        chars += len(surf)
        rlen += len(rd)
        k += 1
    return words, hira_parts, k


def segment(
    rng,
    text: str,
    toks: list[int],
    wb: list[int],
    records: list,
    alone: int | bool = 0,
):
    morphemes = tokenize_line(text)
    toks.append(BOS)
    wb.append(2)
    n_alone = ALONE if alone is True else int(alone)
    if n_alone > 0:
        for w, (surf, rd, is_ja) in enumerate(morphemes):
            if is_ja and (w == 0 or not morphemes[w - 1][2]):
                words, hira_parts, _ = span_at(morphemes, w, len(morphemes))
                if words:
                    span_text = "".join(words)
                    hira = "".join(hira_parts)
                    for _ in range(n_alone):
                        rec, rb = [BOS], [2]
                        keys = typed_for(rng, hira, len(words), span_text, 0)
                        example(rec, rb, keys, words, 0)
                        records.append((rec, rb))

    at = 0
    w = 0
    while w < len(morphemes):
        surf, rd, is_ja = morphemes[w]
        if is_ja and rng.random() < len(surf) / EVERY:
            r = rng.random()
            n = (
                rng.randint(1, 2)
                if r < 0.5
                else rng.randint(3, 5)
                if r < 0.8
                else len(morphemes)
            )
            words, hira_parts, k = span_at(morphemes, w, n)
            if words:
                cut = 0
                if rng.random() < CUT:
                    cut = choose_cut(rng, words[-1], hira_parts[-1])
                hira = "".join(hira_parts)
                if cut:
                    hira = hira[:-cut]
                if hira:
                    span_text = "".join(words)
                    keys = typed_for(rng, hira, len(words), span_text, cut)
                    example(toks, wb, keys, words, cut)
                    if rng.random() < LOADER:
                        rec, rb = [BOS], [2]
                        if rng.random() >= EMPTY and at > 0:
                            text_tokens(
                                rec, rb, text[max(0, at - CONTEXT) : at], ends=False
                            )
                        example(rec, rb, keys, words, cut)
                        records.append((rec, rb))
                    at += len(span_text)
                    w = k
                    continue
        text_tokens(toks, wb, surf)
        at += len(surf)
        w += 1
    toks.append(EOS)
    wb.append(2)


def work(job):
    lines, seed, n_alone = job
    rng = random.Random(seed)
    toks, wb, records = [], [], []
    for line in lines:
        segment(rng, line.rstrip("\n"), toks, wb, records, n_alone)
    for rec, rb in records:
        toks.extend(rec)
        wb.extend(rb)
    return np.array(toks, dtype=np.uint16), np.array(wb, dtype=np.uint8)


def passes(corpus: Path, split_name: str, without: list[str]) -> dict[str, float]:
    active = [
        n
        for n in common.SOURCES
        if n in PASSES
        and n not in without
        and (
            corpus / (f"{n}.txt" if split_name == "train" else f"{n}.dev.txt")
        ).is_file()
        and (corpus / (f"{n}.txt" if split_name == "train" else f"{n}.dev.txt"))
        .stat()
        .st_size
        > 0
    ]
    if split_name == "dev":
        return {n: 1.0 for n in active}
    chars = {
        n: sum(len(l) - 1 for l in open(corpus / f"{n}.txt", encoding="utf-8"))
        for n in active
    }
    out = {n: float(PASSES[n]) for n in active}
    grand = sum(p * chars[n] for n, p in out.items())
    for n, p in out.items():
        print(
            f"{n}: {chars[n] / 1e6:.2f}M chars, {p:.2f} passes, {100 * p * chars[n] / max(1, grand):.2f} %",
            flush=True,
        )
    return out


def jobs(corpus: Path, split_name: str, seed: int, without: list[str]):
    rng = random.Random(seed)
    n = 0
    for name, p in passes(corpus, split_name, without).items():
        path = corpus / (f"{name}.txt" if split_name == "train" else f"{name}.dev.txt")
        lines = open(path, encoding="utf-8").readlines()
        if not lines:
            continue
        n_alone = ALONE_PER_SOURCE.get(name, 0) if split_name == "train" else 0
        for k in range(int(p) + (p % 1 > 0)):
            part = (
                lines if k < int(p) else rng.sample(lines, round(len(lines) * (p % 1)))
            )
            part = part[:]
            rng.shuffle(part)
            for i in range(0, len(part), 20000):
                n += 1
                yield part[i : i + 20000], seed * 1_000_003 + n, n_alone


def main(run, split_name, seed, *without):
    run, seed = Path(run), int(seed)
    without = [w.lstrip("-") for w in without]
    out = run / "data"
    name = f"{split_name}.{seed}" + "".join(f"-without-{w}" for w in without)
    jl = list(jobs(out / "corpus", split_name, seed, without))
    random.Random(seed).shuffle(jl)
    with (
        open(out / f"{name}.bin", "wb") as ft,
        open(out / f"{name}.wb", "wb") as fw,
        mp.Pool(WORKERS, init, (run,)) as pool,
    ):
        total = 0
        for k, (t, w) in enumerate(pool.imap(work, jl, chunksize=1)):
            assert len(t) == len(w)
            ft.write(t.tobytes())
            fw.write(w.tobytes())
            total += len(t)
            if k % 50 == 0:
                print(f"PROGRESS {k}/{len(jl)} tokens {total / 1e9:.3f}B", flush=True)
    print(f"{name}: {total / 1e9:.3f}B tokens", flush=True)


if __name__ == "__main__":
    main(*sys.argv[1:])
