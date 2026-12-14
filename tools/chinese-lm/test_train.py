"""train.py's labels: the typed letters stay out of the loss wherever the window starts (#502), and <s> is
never a target. pack.py's examples: a cut word keeps its whole word's reading, and a loader-shaped example
holds no earlier one, each chat clause comes typed alone too, and 白霜's readings override
pypinyin's (#557).

python tools/chinese-lm/test_train.py
"""

import random

import numpy as np
import pack
import torch
from train import between, labels

T, S, E = 1, 2, 3
L = 10  # a letter
H = 20  # a Han character
BOS = 4


def check(x, expected):
    _, y = labels(torch.tensor([x]), T, S, BOS)
    got = [int(v != -100) for v in y[0]]
    assert got == expected, f"{x}: {got} != {expected}"


# A window from the text before an example: the letters, <T> and <S> aren't targets.
check([H, T, L, L, S, H, E, H, T, L, S, H], [0, 0, 0, 0, 1, 1, 1, 0, 0, 0, 1])
# A window that starts among the letters: they and the next example's letters aren't targets either.
check([L, L, S, H, E, H, T, L, S, H], [0, 0, 1, 1, 1, 0, 0, 0, 1])
# <s> isn't a target: a segment's start can't be told from the one before.
check([BOS, H, E, BOS, H], [1, 1, 0, 1])
# The spans, also from a window that starts inside one.
assert between(torch.tensor([[H, E, H, S, H, H, E]]), S, E).int().tolist() == [
    [1, 0, 0, 1, 1, 1, 0]
]
print("PASS labels")


# pack.py with a stand-in tokenizer: a character is its own token, letters included.
class Pieces:
    def encode(self, ch):
        return [ord(ch)]


pack.sp, pack.piece = Pieces(), {}
pack.BOS, pack.EOS, pack.T, pack.S, pack.E = -1, -2, -3, -4, -5
text = "我们明天去重庆吃火锅"
cut_keys, typed, records = [], [], 0
for seed in range(3000):
    toks, wb, recs = [], [], []
    pack.segment(random.Random(seed), text, toks, wb, recs)
    assert len(toks) == len(wb)
    for i in [i for i, t in enumerate(toks) if t == pack.T]:
        s = toks.index(pack.S, i)
        keys = "".join(map(chr, toks[i + 1 : s]))
        span = "".join(chr(t) for t in toks[s + 1 :] if t > 0)[:1]
        if span == "重":
            typed.append(keys)
            # A cut span: <E> right after 重, 庆 as text after it.
            if toks[s + 2] == pack.E:
                cut_keys.append(keys)
    for rec, rb in recs:
        records += 1
        assert (
            rec[0] == pack.BOS and rec.count(pack.T) == 1 and rec.count(pack.BOS) == 1
        )
        assert len(rec) == len(rb)
assert cut_keys and records
assert not [k for k in typed if k.startswith("zhong")], "重 of 重庆 typed as zhong"
assert any(k.startswith("chong") for k in cut_keys), cut_keys[:5]
print(
    f"PASS pack: 重 of 重庆 is chong in {len(typed)} examples, {len(cut_keys)} cut; {records} loader examples"
)

# Each clause of a chat line also comes typed alone, ALONE times: <s>, the example, the whole clause (#557).
toks, wb, recs = [], [], []
pack.segment(random.Random(0), "好的，明天见", toks, wb, recs, alone=True)
alone = [r for r, _ in recs if r[1] == pack.T]
spans = sorted("".join(chr(t) for t in r[r.index(pack.S) + 1 : -1]) for r in alone)
assert spans == sorted(["好的", "明天见"] * pack.ALONE), spans
assert all(r[-1] == pack.E for r in alone), alone
print(
    f"PASS pack: 好的，明天见 typed alone {len(alone)} times, {' and '.join(sorted(set(spans)))}"
)

# 白霜's readings override pypinyin's (common.use_readings): 很长 is hen chang, not hen zhang, and 嗯 is en, not
# n (Rime has no n for it).
import tempfile
import zipfile
from pathlib import Path

import common
import corpus
from generate_colloquial import (
    CATEGORIES,
    TRANSIT_ANCHORS,
    TRANSIT_CITIES,
    category_quotas,
    merge_shards,
    parse_shard,
    request,
    sentences,
)

before = common.reading("嗯这条路很长")
with tempfile.TemporaryDirectory() as d:
    # A stand-in for rime-frost-schemas.zip: its word lists, with their header.
    with zipfile.ZipFile(f"{d}/frost.zip", "w") as z:
        for name in common.FROST_DICTS:
            z.writestr(
                f"cn_dicts/{name}.dict.yaml",
                "---\nname: x\n...\n" + "嗯\ten\t10\n很长\then chang\t5\n",
            )
    common.make_readings(f"{d}/frost.zip", f"{d}/readings.tsv")
    common.use_readings(f"{d}/readings.tsv")
after = common.reading("嗯这条路很长")
assert after[0] == "en" and after[-2:] == ["hen", "chang"], after
print(
    f"PASS readings: 嗯这条路很长 read {' '.join(before)} by pypinyin, {' '.join(after)} with 白霜's"
)

# fuzzy_span (#620): multi-syllable and compound (shen -> seng) confusions without touching -ong/-iong or
# non-eligible spans, and wired into pack.typed_for().
assert common.fuzzy_span(random.Random(0), ["ni", "hao", "ma"]) is None
zhong_out = {common.fuzzy_span(random.Random(s), ["zhong", "guo"]) for s in range(200)}
assert not any(
    k and ("zhon" in k or "zon" in k and "zong" not in k) for k in zhong_out
), zhong_out
assert "zongguo" in zhong_out, zhong_out

sz_sy = ["wo", "zai", "shen", "zhen"]
sz_fuzzy = [common.fuzzy_span(random.Random(s), sz_sy) for s in range(1000)]
assert "wozaisengzen" in sz_fuzzy and "wozaisengzeng" in sz_fuzzy, set(sz_fuzzy[:20])
station_sy = ["wo", "zai", "shen", "zhen", "huo", "che", "zhan"]
station_typed = [pack.typed_for(random.Random(s), station_sy) for s in range(20000)]
assert "wozaisengzenghuocezang" in station_typed, (
    "pack.typed_for must produce compound multi-syllable fuzzy spans"
)
sz_typed = [pack.typed_for(random.Random(s), sz_sy) for s in range(20000)]
assert "wozaisengzen" in sz_typed and "wozaisengzeng" in sz_typed
# Valid-syllable filtering: nasal/hypercorrection never produces nonexistent syllables like tiang, din, yuang, shong.
for bad_sy, forbidden in (
    (["tian", "qi"], "tiang"),
    (["yi", "ding"], "din"),
    (["yuan", "yin"], "yuang"),
    (["fa", "song"], "shong"),
):
    for s in range(500):
        got = common.fuzzy_span(random.Random(s), bad_sy)
        assert got is None or forbidden not in got, (bad_sy, got)
print(
    f"PASS fuzzy_span: wozaisengzen {sz_typed.count('wozaisengzen')}/20000, "
    f"wozaisengzenghuocezang {station_typed.count('wozaisengzenghuocezang')}/20000"
)

# generate_colloquial helpers (#638): sharding, category quotas, comma prompt, think stripping, prefix-6 cap.
assert parse_shard(None) == (0, 1)
assert parse_shard("0/2") == (0, 2) and parse_shard("1/2") == (1, 2)
for bad in ("2/2", "-1/2", "0/0", "abc"):
    try:
        parse_shard(bad)
    except ValueError:
        pass
    else:
        raise AssertionError(f"parse_shard should reject {bad!r}")

full_q = category_quotas(100000)
assert sum(full_q.values()) == 100000 and set(full_q) == set(CATEGORIES)
assert "chat" not in CATEGORIES and "transit-location" in CATEGORIES
shards3 = [category_quotas(100000, shard_index=i, num_shards=3) for i in range(3)]
assert {c: sum(q[c] for q in shards3) for c in CATEGORIES} == full_q
q0 = category_quotas(76000, shard_index=0, num_shards=2)
q1 = category_quotas(76000, shard_index=1, num_shards=2)
assert {c: q0[c] + q1[c] for c in CATEGORIES} == category_quotas(76000)

# Never seed reported.tsv targets verbatim in transit-location seeds.
reported_path = (
    Path(__file__).resolve().parents[2] / "android/test/chinese-lm/reported.tsv"
)
reported_targets = [
    row.split("\t")[1]
    for row in reported_path.read_text(encoding="utf-8").splitlines()
    if row.strip()
]
for seed_word in (*TRANSIT_ANCHORS, *TRANSIT_CITIES):
    assert not any(seed_word in t for t in reported_targets), (
        f"seed {seed_word!r} overlaps reported.tsv"
    )
assert "火车站" not in TRANSIT_ANCHORS, (
    "core_test.cpp target phrase anchor must stay out"
)

rng = random.Random(638)
for cat in CATEGORIES:
    prompt, anchors = request(
        cat, ["一举两得", "画蛇添足", "半途而废", "实事求是"], rng
    )
    assert "用中文逗号断句，不要用空格" in prompt
    if cat in ("idiom", "split-verb", "transit-location"):
        assert len(anchors) == 4
    else:
        assert anchors == ()

prompt_reply = "<think>先想一下</think>\n1. 周末我想去河边散个步。\n明天记得带雨伞\nhttps://example.com"
assert list(sentences("split-verb", ("散个步",), prompt_reply)) == [
    "周末我想去河边散个步"
]
assert list(sentences("yi-jiu", (), "我一到站就告诉你\n我现在想告诉你")) == [
    "我一到站就告诉你"
]
assert list(
    sentences(
        "transit-location",
        ("高铁站", "杭州"),
        "刚到高铁站出站口，你到哪了\n今天天气不错",
    )
) == ["刚到高铁站出站口，你到哪了"]

with tempfile.TemporaryDirectory() as d:
    run = Path(d)
    (run / "s0.tsv").write_text(
        "yi-jiu\t一到周末我就想在家睡懒觉\n"
        "yi-jiu\t一到周末我就想去公园散步\n"
        "yi-jiu\t一到周末我就想喝杯热奶茶\n"
        "idiom\t週末我想去河邊散個步\n",
        encoding="utf-8",
    )
    (run / "s1.tsv").write_text(
        "yi-jiu\t一到周末我就想在家睡懒觉\n"
        "yi-jiu\t一到周末我就想看场好电影\n"
        "idiom\t周末我想去河边散个步\n",
        encoding="utf-8",
    )
    merged = merge_shards(
        run / "merged.tsv", [run / "s0.tsv", run / "s1.tsv"], max_prefix6=2, seed=638
    )
    # 3 distinct lines share prefix "一到周末我就", capped to 2; traditional/simplified duplicate collapsed to 1.
    assert len(merged) == 3, merged
    assert sum(1 for _, t in merged if t.startswith("一到周末我就")) == 2

    # Small batches (--batch-size 4 < len(CATEGORIES)) must rotate across all categories without starvation.
    from generate_colloquial import next_batch_categories

    seen_prompts = {c: 0 for c in CATEGORIES}
    cur = 0
    for _ in range(5):
        batch_cats, cur = next_batch_categories(list(CATEGORIES), 4, cur)
        for c in batch_cats:
            seen_prompts[c] += 1
    assert all(v == 4 for v in seen_prompts.values()), seen_prompts

    (run / "dev").mkdir()
    (run / "dev/dev-fixture.tsv").write_text(
        "一会儿\tkey\t等你回电话\t\n", encoding="utf-8"
    )
    (run / "data/src").mkdir(parents=True)
    data = run / "data/corpus"
    data.mkdir()
    (run / "data/src" / f"{common.SYNTHETIC}.tsv").write_text(
        "split-verb\t週末我想去河邊散個步\nsplit-verb\t周末我想去河边散个步\ntransit-location\t一会儿等你回电话\n",
        encoding="utf-8",
    )
    corpus.write_synthetic(run, corpus.Writer(data, set()))
    assert (data / f"{common.SYNTHETIC}.txt").read_text(
        encoding="utf-8"
    ) == "周末我想去河边散个步\n"
    assert common.SYNTHETIC not in pack.passes(data, "dev", [])
print(
    "PASS synthetic chat: requested pattern, sharding, prefix-6 cap, normalized deduplication, held-out text excluded"
)

import average
import torch
from safetensors.torch import load_file, save_file

with tempfile.TemporaryDirectory() as d:
    base = Path(d)
    for name, val in (("c1", 1.0), ("c2", 3.0)):
        cdir = base / name
        cdir.mkdir()
        (cdir / "config.json").write_text('{"n":1}\n', encoding="utf-8")
        save_file(
            {"w": torch.tensor([val, val + 2.0], dtype=torch.bfloat16)},
            str(cdir / "model.safetensors"),
        )
    out = base / "avg"
    assert average.average_checkpoints(out, [base / "c1", base / "c2"]) == 1
    got = load_file(str(out / "model.safetensors"))["w"]
    assert got.dtype == torch.bfloat16 and got.tolist() == [2.0, 4.0], got
    assert (out / "config.json").exists()
    bad_shape = base / "bad_shape"
    bad_shape.mkdir()
    save_file(
        {"w": torch.tensor([1.0], dtype=torch.bfloat16)},
        str(bad_shape / "model.safetensors"),
    )
    bad_key = base / "bad_key"
    bad_key.mkdir()
    save_file(
        {"other": torch.tensor([1.0, 2.0], dtype=torch.bfloat16)},
        str(bad_key / "model.safetensors"),
    )
    for bad in (bad_shape, bad_key):
        try:
            average.average_checkpoints(base / "bad_out", [base / "c1", bad])
        except ValueError:
            pass
        else:
            raise AssertionError(f"average_checkpoints should reject {bad.name}")
print(
    "PASS average: unweighted safetensors checkpoint averaging preserves dtype and metadata"
)

# --long-context packing: turn joining with '。', 200-450 char chunks, loader context > 64 chars
joined_zh = pack.join_turns_cjk(["今天天气不错", "我们去公园吧！", "好的没问题"])
assert joined_zh == "今天天气不错。我们去公园吧！好的没问题", joined_zh
long_chunks = pack.pack_long_chunks(["今天去超市买了苹果和香蕉"] * 30)
assert long_chunks and all(
    pack.LONG_CHUNK_MIN <= len(c) <= pack.LONG_CHUNK_MAX for c in long_chunks
)
long_text = long_chunks[0]
loader_ctx_lens = []
for sd in range(100):
    t_lc, wb_lc, recs_lc = [], [], []
    pack.segment(
        random.Random(sd),
        long_text,
        t_lc,
        wb_lc,
        recs_lc,
        alone=True,
        long_context=True,
    )
    assert len(t_lc) == len(wb_lc)
    # Clean text pass has ZERO <T>/<S>/<E> pollution
    assert pack.T not in t_lc and pack.S not in t_lc and pack.E not in t_lc, (
        "clean text pass in --long-context must contain zero <T>/<S>/<E> tags"
    )
    assert t_lc[0] == pack.BOS and t_lc[-1] == pack.EOS
    # Loader records capped to <= LONG_MAX_EXAMPLES (+ <= 2 alone empty-field records)
    assert len(recs_lc) <= pack.LONG_MAX_EXAMPLES + 2, len(recs_lc)
    for rec, rb in recs_lc:
        assert len(rec) == len(rb) and rec[0] == pack.BOS and rec[-1] == pack.EOS
        assert (
            rec.count(pack.T) == 1 and rec.count(pack.S) == 1 and rec.count(pack.E) == 1
        )
        t_pos = rec.index(pack.T)
        # ZERO prior <T>/<S>/<E> tags in the prefix before <T>
        prefix = rec[1:t_pos]
        assert pack.T not in prefix and pack.S not in prefix and pack.E not in prefix
        loader_ctx_lens.append(t_pos - 1)
assert any(l == 0 for l in loader_ctx_lens), (
    "expected empty-field alone/LONG_EMPTY records"
)
assert any(l > pack.CONTEXT for l in loader_ctx_lens), loader_ctx_lens[:20]
assert max(loader_ctx_lens) <= pack.LONG_CONTEXT_MAX
# Also verify alone=False caps strictly at LONG_MAX_EXAMPLES and token mix counter sums to total
t_na, wb_na, recs_na = [], [], []
pack.segment(
    random.Random(0), long_text, t_na, wb_na, recs_na, alone=False, long_context=True
)
assert len(recs_na) <= pack.LONG_MAX_EXAMPLES, len(recs_na)
buf_na = np.array(t_na + [tok for r, _ in recs_na for tok in r], dtype=np.int64)
c_tok, p_tok, s_tok = pack.count_long_context_tokens(buf_na, pack.BOS, pack.T, pack.EOS)
assert c_tok == len(t_na) and c_tok + p_tok + s_tok == len(buf_na), (
    c_tok,
    p_tok,
    s_tok,
    len(buf_na),
)
with tempfile.TemporaryDirectory() as td:
    r = Path(td)
    (r / "data").mkdir()
    (r / "data" / "tokenizer.model").write_bytes(b"zh-spm-v1")
    out_l = pack.resolve_pack_output(r, "train.0", long_context=True)
    assert out_l == r / "data-long"
    assert (out_l / "tokenizer.model").read_bytes() == b"zh-spm-v1"
    (out_l / "tokenizer.model").write_bytes(b"zh-spm-mismatch")
    try:
        pack.resolve_pack_output(r, "train.1", long_context=True)
        raise AssertionError("expected ValueError on ZH tokenizer mismatch")
    except ValueError as e:
        assert "Tokenizer mismatch" in str(e)
print(
    f"PASS pack --long-context: max loader ctx={max(loader_ctx_lens)} chars (> {pack.CONTEXT})"
)
