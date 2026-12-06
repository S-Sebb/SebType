"""Unit tests for tools/japanese-lm: train.py labels/masks, common.py split/romaji/modern/Aozora
filters (+ make_sets.py parity), pack.py kana examples/cuts/loader records, corpus.py/overlap.py
zero-overlap checks, and corpus-counts.tsv round-trip parity with data/japanese/build.py.

  python tools/japanese-lm/test_train.py
"""

import gzip
import importlib.util
import json
import random
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import common
import corpus
import overlap
import pack
import torch
from train import between, labels

REPO = Path(__file__).resolve().parents[2]

# 1. train.py label masking
T, S, E = 1, 2, 3
L = 10  # typed kana / romaji token
J = 20  # Japanese text token
BOS = 4


def check_labels(x, expected):
    _, y = labels(torch.tensor([x]), T, S, BOS)
    got = [int(v != -100) for v in y[0]]
    assert got == expected, f"{x}: {got} != {expected}"


check_labels([J, T, L, L, S, J, E, J, T, L, S, J], [0, 0, 0, 0, 1, 1, 1, 0, 0, 0, 1])
check_labels([L, L, S, J, E, J, T, L, S, J], [0, 0, 1, 1, 1, 0, 0, 0, 1])
check_labels([BOS, J, E, BOS, J], [1, 1, 0, 1])
assert between(torch.tensor([[J, E, J, S, J, J, E]]), S, E).int().tolist() == [
    [1, 0, 0, 1, 1, 1, 0]
]
print("PASS labels")

# 2. common.py romaji <-> hiragana, RE_JA_CLAUSE alignment, Aozora copyright guard, make_sets.py parity
assert common.romaji_to_hira("nihongo") == "にほんご"
assert common.romaji_to_hira("kin'en") == "きんえん"
assert common.romaji_to_hira("kitte") == "きって"
assert common.romaji_to_hira("matcha") == "まっちゃ"
assert common.romaji_to_hira("su-pa-") == "すーぱー"
assert common.romaji_to_hira("si") == "し"
assert common.romaji_to_hira("tu") == "つ"
assert common.romaji_to_hira("lka") == "ゕ" and common.romaji_to_hira("xke") == "ゖ"
assert common.romaji_to_hira("nihong", flush_trailing_n=False) == "にほんg"
assert common.hira_to_romaji("にほんご") == "nihongo"
assert common.hira_to_romaji("きって") == "kitte"
assert common.RE_JA_CLAUSE.fullmatch("日本語㐀ー々あア")
assert not common.RE_JA_CLAUSE.fullmatch("〆")
assert common.is_modern_japanese("今日はとてもいい天気ですね。")
assert not common.is_modern_japanese("これぞまことなり。思ふことありけり。")
assert not common.is_modern_japanese("ゐなかにて暮らす。")

# Aozora Bunko copyright-flag guard
with tempfile.TemporaryDirectory() as d:
    aoz_dir = Path(d) / "aozora"
    aoz_dir.mkdir()
    with gzip.open(
        aoz_dir / "aozorabunko-dedupe-clean.jsonl.gz", "wt", encoding="utf-8"
    ) as f:
        for row in [
            {
                "meta": {
                    "作品ID": "1",
                    "文字遣い種別": "新字新仮名",
                    "作品著作権フラグ": "なし",
                    "人物著作権フラグ": "なし",
                },
                "text": "今日は晴れて気持ちがいい朝でした。",
            },
            {
                "meta": {
                    "作品ID": "2",
                    "文字遣い種別": "新字新仮名",
                    "作品著作権フラグ": "あり",
                    "人物著作権フラグ": "なし",
                },
                "text": "著作権ありの文章は除外されるべきです。",
            },
            {
                "meta": {
                    "作品ID": "3",
                    "文字遣い種別": "新字新仮名",
                    "作品著作権フラグ": "なし",
                    "人物著作権フラグ": "あり",
                },
                "text": "人物著作権ありも除外されるべきです。",
            },
            {
                "meta": {
                    "作品ID": "4",
                    "文字遣い種別": "旧字旧仮名",
                    "作品著作権フラグ": "なし",
                    "人物著作権フラグ": "なし",
                },
                "text": "旧仮名遣いの文章は除外されるべきです。",
            },
        ]:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")
    kept = list(common.load_aozora(Path(d)))
    assert len(kept) == 1 and kept[0][1] == ["今日は晴れて気持ちがいい朝でした。"], kept

# Verify strict split/cleaning parity with android/test/japanese-lm/make_sets.py
_ms_spec = importlib.util.spec_from_file_location(
    "ja_make_sets", REPO / "android/test/japanese-lm/make_sets.py"
)
_ms = importlib.util.module_from_spec(_ms_spec)
_ms_spec.loader.exec_module(_ms)
for src_name, held_pair in _ms.HELD.items():
    assert common.HELD[src_name] == held_pair
    for key in ("1", "42", "テスト", "20261101"):
        assert common.split(src_name, key) == _ms.split(src_name, key)
for sample in (
    "今日は「いい天気」ですね！",
    "https://example.com",
    "abc 123",
    "東京駅に到着した。",
):
    assert common.clean_line(sample) == _ms.clean_line(sample)
    assert common.norm_dedup_key(sample) == _ms.norm_dedup_key(sample)
print("PASS common (incl. Aozora copyright guard & make_sets.py parity)")


# 3. pack.py with stand-in char tokenizer & real SudachiPy
class Pieces:
    def encode(self, ch):
        return [ord(ch)]


import sudachipy

pack.sp, pack.piece = Pieces(), {}
pack.sudachi_tok = sudachipy.Dictionary().tokenizer()
pack.BOS, pack.EOS, pack.T, pack.S, pack.E = -1, -2, -3, -4, -5

text = "私は毎日日本語を勉強しています。"
saw_clean = saw_noisy = saw_partial = saw_cut = saw_loader = 0
for seed in range(2000):
    toks, wb, recs = [], [], []
    pack.segment(random.Random(seed), text, toks, wb, recs)
    assert len(toks) == len(wb)
    assert toks[0] == pack.BOS and toks[-1] == pack.EOS
    for i in [i for i, tok in enumerate(toks) if tok == pack.T]:
        s = toks.index(pack.S, i)
        e = toks.index(pack.E, s)
        keys = "".join(map(chr, toks[i + 1 : s]))
        span = "".join(map(chr, toks[s + 1 : e]))
        assert keys and span
        if span == "日本語" and keys == "にほんご":
            saw_clean += 1
        elif span == "日本語" and keys.startswith("にほん") and keys[-1].isascii():
            saw_partial += 1
        elif span == "勉強" and keys != "べんきょう":
            saw_noisy += 1
        if wb[e - 1] == 0:
            saw_cut += 1
    for rec, rb in recs:
        saw_loader += 1
        assert len(rec) == len(rb)
        assert (
            rec[0] == pack.BOS and rec.count(pack.T) == 1 and rec.count(pack.BOS) == 1
        )

assert (
    saw_clean > 0
    and saw_noisy > 0
    and saw_partial > 0
    and saw_cut > 0
    and saw_loader > 0
), (
    saw_clean,
    saw_noisy,
    saw_partial,
    saw_cut,
    saw_loader,
)

toks, wb, recs = [], [], []
pack.segment(random.Random(0), "おはよう、また明日", toks, wb, recs, alone=True)
alone = [r for r, _ in recs if r[1] == pack.T]
spans = sorted("".join(chr(tok) for tok in r[r.index(pack.S) + 1 : -1]) for r in alone)
assert spans == sorted(["おはよう", "また明日"] * pack.ALONE), spans
assert all(r[-1] == pack.E for r in alone)
print(
    f"PASS pack: clean={saw_clean} noisy={saw_noisy} partial={saw_partial} cut={saw_cut} loader={saw_loader}"
)

# 4. corpus.py + overlap.py zero-leakage, mozc-words skip, non-scrubbing of 6-9 char words,
#    and corpus-counts.tsv round-trip with data/japanese/build.py load_corpus_counts()
_build_spec = importlib.util.spec_from_file_location(
    "ja_dict_build", REPO / "data/japanese/build.py"
)
_ja_build = importlib.util.module_from_spec(_build_spec)
_build_spec.loader.exec_module(_ja_build)

with tempfile.TemporaryDirectory() as d:
    run = Path(d)
    (run / "dev").mkdir()
    (run / "dev/dev-sent-chat.tsv").write_text(
        "昨日友達と\tkafe\tカフェで話した\tカフェ で 話し た\n"
        "\tshinsetsu\tご親切にありがとうございます\tご 親切 に ありがとう ござい ます\n",
        encoding="utf-8",
    )
    (run / "dev/dev-katakana-loanword.tsv").write_text(
        "\tkonpyu-ta-\tコンピューター\tkatakana\n", encoding="utf-8"
    )
    (run / "dev/mozc-words.tsv").write_text(
        "\tohayougozaimasu\tおはようございます\tmozc-words\n"
        "\tyoroshikuonegaishimasu\tよろしくお願いします\tmozc-words\n",
        encoding="utf-8",
    )
    corpus_dir = run / "data/corpus"
    corpus_dir.mkdir(parents=True)
    corpus.init(run)

    # Leaking >=10-char raw substring, normalized clause leak, and longer clause containing greeting are caught
    assert corpus.leaks("昨日友達とカフェで話したよ")
    assert corpus.leaks("駅前の「カフェで話した」記憶がある")
    assert corpus.leaks("「ご親切にありがとうございます」と伝えた。")
    # 6-9 char standalone lexical word & standalone greetings are NOT scrubbed!
    assert not corpus.leaks("新しいコンピューターを買いました。")
    assert not corpus.leaks("おはようございます、よろしくお願いします。")
    assert not corpus.leaks("いつも本当にありがとうございます。")

    (corpus_dir / "tatoeba.txt").write_text(
        "明日は図書館で本を読む予定です。\n新しいコンピューターを買いました。\n"
        "新しいコンピューターを買いました。\n新しいコンピューターを買いました。\n"
        "おはようございます、いつも本当にありがとうございます。\n",
        encoding="utf-8",
    )
    items, norm_items, tails, _ = overlap.harness([run / "dev"])
    rl, nl, hl, _, _, _, _ = overlap.scan_corpus(
        corpus_dir, items, norm_items, tails, sources=("tatoeba",)
    )
    assert rl == 0 and nl == 0 and hl == 0, (rl, nl, hl)

    # Round-trip corpus.export_counts() -> data/japanese/build.py load_corpus_counts()
    counts_path = run / "corpus-counts.tsv"
    corpus.export_counts(
        corpus_dir, counts_path, min_uni=1, min_bi=2, sources=("tatoeba",)
    )
    uni_pair, uni_surf, bi_surf = _ja_build.load_corpus_counts(counts_path)
    assert uni_pair.get(("あたらしい", "新しい"), 0) == 3, uni_pair
    assert uni_pair.get(("こんぴゅーたー", "コンピューター"), 0) == 3, uni_pair
    assert uni_surf.get("コンピューター", 0) == 3, uni_surf
    assert bi_surf.get(("新しい", "コンピューター"), 0) == 3, bi_surf

    # Inject a normalized clause leak and a raw 10-gram leak, and confirm overlap.py catches both
    (corpus_dir / "tatoeba.txt").write_text(
        "駅前の「カフェで話した」記憶がある。\n昨日友達とカフェで話したよ。\n",
        encoding="utf-8",
    )
    rl, nl, hl, _, _, _, _ = overlap.scan_corpus(
        corpus_dir, items, norm_items, tails, sources=("tatoeba",)
    )
    assert rl > 0 and nl > 0, (rl, nl)

    # Verify held-out test dedup excludes duplicated paragraphs from BOTH train AND dev
    dup_test = "これはテスト記事と訓練と開発の全てに現れる重複段落です。"
    dup_dev = "これは開発記事と訓練記事の両方に現れる重複段落です。"
    w = corpus.Writer(
        corpus_dir,
        held_dev={corpus.dedup_key(dup_dev)},
        held_test={corpus.dedup_key(dup_test)},
    )
    w.write(
        "dedup_test",
        [
            ("train", [dup_test, dup_dev, "これは訓練記事だけの独自の段落です。"]),
            ("dev", [dup_test, dup_dev, "これは開発記事だけの独自の段落です。"]),
            ("test", [dup_test]),
        ],
    )
    train_written = (
        (corpus_dir / "dedup_test.txt").read_text(encoding="utf-8").splitlines()
    )
    dev_written = (
        (corpus_dir / "dedup_test.dev.txt").read_text(encoding="utf-8").splitlines()
    )
    assert train_written == ["これは訓練記事だけの独自の段落です。"], train_written
    assert dev_written == [dup_dev, "これは開発記事だけの独自の段落です。"], dev_written

    # Verify dedup_dev removes tuples matching committed sets/ including mozc-words.tsv
    (run / "dev/dev-proper-nouns.tsv").write_text(
        "\tkyouto\t京都\t地名\n\tshizuoka\t静岡\t地名\n", encoding="utf-8"
    )
    removed = overlap.dedup_dev(run)
    assert removed >= 1
    remaining = (
        (run / "dev/dev-proper-nouns.tsv").read_text(encoding="utf-8").splitlines()
    )
    assert remaining == ["\tshizuoka\t静岡\t地名"], remaining
print("PASS corpus, overlap & build.py corpus-counts round-trip")
