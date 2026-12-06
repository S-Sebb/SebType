"""Unit tests for tools/japanese-lm: train.py labels/masks, common.py split/romaji/modern filter,
pack.py kana examples/cuts/loader records, and corpus.py/overlap.py zero-overlap checks.

  python tools/japanese-lm/test_train.py
"""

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

# 2. common.py romaji <-> hiragana & modern Japanese filter & split determinism
assert common.romaji_to_hira("nihongo") == "にほんご"
assert common.romaji_to_hira("kin'en") == "きんえん"
assert common.romaji_to_hira("kitte") == "きって"
assert common.romaji_to_hira("matcha") == "まっちゃ"
assert common.romaji_to_hira("su-pa-") == "すーぱー"
assert common.romaji_to_hira("si") == "し"
assert common.romaji_to_hira("tu") == "つ"
assert common.romaji_to_hira("nihong", flush_trailing_n=False) == "にほんg"
assert common.hira_to_romaji("にほんご") == "nihongo"
assert common.hira_to_romaji("きって") == "kitte"
assert common.is_modern_japanese("今日はとてもいい天気ですね。")
assert not common.is_modern_japanese("これぞまことなり。思ふことありけり。")
assert not common.is_modern_japanese("ゐなかにて暮らす。")
assert common.split("tatoeba", "テスト") == common.split("tatoeba", "テスト")
assert common.HELD["tatoeba"] == (500, 500)
assert common.HELD["wikipedia"] == (100, 100)

# Verify strict split/cleaning parity with android/test/japanese-lm/make_sets.py (zero drift).
import importlib.util

_ms_path = Path(__file__).resolve().parents[2] / "android/test/japanese-lm/make_sets.py"
_spec = importlib.util.spec_from_file_location("ja_make_sets", _ms_path)
_ms = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_ms)
for src_name, held_pair in _ms.HELD.items():
    assert common.HELD[src_name] == held_pair, (
        src_name,
        common.HELD[src_name],
        held_pair,
    )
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
print("PASS common (incl. make_sets.py parity)")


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

# ALONE mode emits standalone examples for each Japanese clause
toks, wb, recs = [], [], []
pack.segment(random.Random(0), "おはよう、また明日", toks, wb, recs, alone=True)
alone = [r for r, _ in recs if r[1] == pack.T]
spans = sorted("".join(chr(tok) for tok in r[r.index(pack.S) + 1 : -1]) for r in alone)
assert spans == sorted(["おはよう", "また明日"] * pack.ALONE), spans
assert all(r[-1] == pack.E for r in alone)
print(
    f"PASS pack: clean={saw_clean} noisy={saw_noisy} partial={saw_partial} cut={saw_cut} loader={saw_loader}"
)

# 4. corpus.py + overlap.py zero-leakage test
with tempfile.TemporaryDirectory() as d:
    run = Path(d)
    (run / "dev").mkdir()
    (run / "dev/dev-sent-chat.tsv").write_text(
        "昨日友達と\tkafe\tカフェで話した\tカフェ で 話し た\n", encoding="utf-8"
    )
    corpus_dir = run / "data/corpus"
    corpus_dir.mkdir(parents=True)
    corpus.init(run)
    # Leaking raw substring & leaking normalized target should both be filtered
    assert corpus.leaks("昨日友達とカフェで話したよ")
    assert corpus.leaks("駅前の「カフェで話した」記憶がある")
    assert not corpus.leaks("明日は図書館で本を読む予定です。")

    (corpus_dir / "clean.txt").write_text(
        "明日は図書館で本を読む予定です。\n新しいスマートフォンを買いました。\n",
        encoding="utf-8",
    )
    items, norm_items, tails = overlap.harness([run / "dev"])
    rl, nl, _, _, _ = overlap.scan_corpus(corpus_dir, items, norm_items, tails)
    assert rl == 0 and nl == 0, (rl, nl)

    # Inject a normalized clause leak and a raw 10-gram leak, and confirm overlap.py catches both
    (corpus_dir / "clean.txt").write_text(
        "駅前の「カフェで話した」記憶がある。\n昨日友達とカフェで話したよ。\n",
        encoding="utf-8",
    )
    rl, nl, _, _, _ = overlap.scan_corpus(corpus_dir, items, norm_items, tails)
    assert rl > 0 and nl > 0, (rl, nl)

    # Verify held-out dedup excludes a paragraph duplicated between train and test even if train appears first.
    dup_para = "これはテスト記事と訓練記事の両方に現れる重複段落です。"
    held_keys = {corpus.dedup_key(dup_para)}
    w = corpus.Writer(corpus_dir, held_keys)
    w.write(
        "dedup_test",
        [
            ("train", [dup_para, "これは訓練記事だけの独自の段落です。"]),
            ("test", [dup_para]),
        ],
    )
    written = (corpus_dir / "dedup_test.txt").read_text(encoding="utf-8").splitlines()
    assert written == ["これは訓練記事だけの独自の段落です。"], written
print("PASS corpus & overlap")
