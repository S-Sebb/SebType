"""Unit tests for tools/chinese-lm/tune.py's crates/sebtype-pinyin/src/chinese.rs simulator and tuner (#572)."""

import json
import tempfile
import unittest
from pathlib import Path

import tune


def make_rime(
    index: int,
    text: str,
    *,
    whole: bool = True,
    learned: bool = False,
    sentence: bool = False,
    scored: bool = True,
    cond: float = -5.0,
    plain: float = -5.0,
) -> tune.RimeCand:
    return tune.RimeCand(
        index=index,
        text=text,
        simplified=text,
        whole=whole,
        learned=learned,
        sentence=sentence,
        scored=scored,
        cond=cond,
        plain=plain,
    )


def make_gen(
    index: int,
    text: str,
    *,
    cond: float = -5.0,
    plain: float = -5.0,
    edits: int = 0,
    misread: bool = False,
) -> tune.GenCand:
    return tune.GenCand(
        index=index,
        text=text,
        simplified=text,
        cond=cond,
        plain=plain,
        edits=edits,
        leaves_out=edits > 2,
        misread=misread,
    )


def make_item(
    *,
    target: str = "测试",
    ranked: bool = True,
    alone: bool = False,
    word: bool = False,
    syllables: int = 2,
    letters: int = 5,
    page_size: int = 5,
    score_count: int = 4,
    beam: int = 3,
    max_gen_syllables: int = 0,
    rime: tuple[tune.RimeCand, ...] = (),
    generated: tuple[tune.GenCand, ...] = (),
    fix: tune.FixCand | None = None,
) -> tune.CoreItem:
    return tune.CoreItem(
        item=0,
        target=target,
        ranked=ranked,
        alone=alone,
        word=word,
        syllables=syllables,
        letters=letters,
        page_size=page_size,
        score_count=score_count,
        beam=beam,
        max_gen_syllables=max_gen_syllables,
        traditional=False,
        rime=rime,
        generated=generated,
        fix=fix,
    )


class TestTuneCore(unittest.TestCase):
    def test_parse_shipped_params_matches_chinese_rs(self):
        p = tune.parse_shipped_params()
        src = tune.CHINESE_RS.read_text(encoding="utf-8")
        self.assertIn(f"const RANK_WEIGHT: f32 = {p.rank_weight:g};", src)
        self.assertIn(f"const PLAIN_WEIGHT: f32 = {p.plain_weight:g};", src)
        self.assertIn(f"const OWN_PLAIN_WEIGHT: f32 = {p.own_plain_weight:g};", src)
        self.assertEqual(p.scored, 4)
        self.assertEqual(p.plain, 5)
        self.assertEqual(p.typos, 2)
        with tempfile.TemporaryDirectory() as tmp:
            bad = Path(tmp) / "incomplete.rs"
            bad.write_text("const SCORED: i32 = 4;\n", encoding="utf-8")
            with self.assertRaises(RuntimeError):
                tune.parse_shipped_params(bad)
            with self.assertRaises(FileNotFoundError):
                tune.parse_shipped_params(Path(tmp) / "missing.rs")

    def test_tree_max_caps_expanded_scored_batch(self):
        # 10 completely distinct 30-char candidates exceed zh_lm's TREE_MAX=240 after the 8th (8*30=240).
        # The 9th & 10th have higher cond in chunked dump, but must score -inf when simulating kScored=10.
        rime = tuple(
            make_rime(
                i,
                chr(0x4E00 + i) * 30,
                cond=-10.0 if i < 8 else -0.1,
                plain=-5.0,
            )
            for i in range(10)
        )
        it = make_item(score_count=4, rime=rime)
        out = tune.simulate_core(
            it, tune.CoreParams(scored=10, rank_weight=0.0, plain=0)
        )
        # Candidate 8 & 9 overflowed TREE_MAX=240 and got -inf, so candidate 0 wins instead.
        self.assertEqual(out[0], rime[0].text)

    def test_plain_reranks_only_top_kplain_with_own_weight(self):
        # 4 Rime candidates: initial order by cond - 0.5*log1p(i) puts A, B, C in top 3 and D 4th.
        # D has huge plain score (0.0) but must NOT be re-ranked when kPlain=3.
        # Among A, B, C, B has much better plain score and moves ahead of A; A (-5.0) still beats C (-5.45).
        it = make_item(
            rime=(
                make_rime(0, "甲", cond=-1.0, plain=-10.0),
                make_rime(1, "乙", cond=-1.2, plain=-1.0),
                make_rime(2, "丙", cond=-1.3, plain=-9.0),
                make_rime(3, "丁", cond=-5.0, plain=0.0),
            )
        )
        p = tune.CoreParams(
            scored=4,
            rank_weight=0.5,
            own_rank=4.0,
            plain=3,
            plain_weight=0.4,
            own_plain_weight=0.5,
        )
        out = tune.simulate_core(it, p)
        self.assertEqual(out[:4], ["乙", "甲", "丙", "丁"])

        # With kPlain=4, D IS included in plain re-ranking (-5.69 vs 甲 -5.0, so give D cond=-4.0 -> -4.69 > -5.0).
        it2 = make_item(
            rime=(
                make_rime(0, "甲", cond=-1.0, plain=-10.0),
                make_rime(1, "乙", cond=-1.2, plain=-1.0),
                make_rime(2, "丙", cond=-1.3, plain=-9.0),
                make_rime(3, "丁", cond=-4.0, plain=0.0),
            )
        )
        out4 = tune.simulate_core(
            it2, tune.CoreParams(scored=4, rank_weight=0.5, plain=4, plain_weight=0.4)
        )
        self.assertEqual(out4[0], "乙")
        self.assertLess(out4.index("丁"), out4.index("甲"))

        # Verify own_plain_weight applies to generated candidates while plain_weight applies to Rime's.
        it_own = make_item(
            rime=(make_rime(0, "词一", cond=-2.0, plain=-6.0),),
            generated=(make_gen(0, "词二", cond=-1.0, plain=-6.0),),
        )
        # With own_plain_weight=0.5 vs plain_weight=0.4:
        # 词一 = -2.0 + 0.4*(-6) = -4.4; 词二 = -1.0 - 0.5*log1p(4) + 0.5*(-6) = -4.805 -> 词一 wins.
        self.assertEqual(tune.simulate_core(it_own, p)[0], "词一")
        # With own_plain_weight=0.3: 词二 = -1.0 - 0.805 - 1.8 = -3.605 -> 词二 wins.
        p_low_own = tune.CoreParams(
            scored=4,
            rank_weight=0.5,
            own_rank=4.0,
            plain=3,
            plain_weight=0.4,
            own_plain_weight=0.3,
        )
        self.assertEqual(tune.simulate_core(it_own, p_low_own)[0], "词二")

    def test_alone_uses_alone_weights_not_context_weights(self):
        # Rime[0]="按住" cond=-3.0, own="安卓" cond=-1.0 (same plain=-4.0).
        # With context: ownPenalty = 0.5*log1p(4) = 0.805 -> own (-1.805) beats Rime[0] (-3.0).
        # Alone: aloneOwnPenalty = 3.0 -> own (-4.0) loses to Rime[0] (-3.0).
        rime = (make_rime(0, "按住", cond=-3.0, plain=-4.0),)
        gen = (make_gen(0, "安卓", cond=-1.0, plain=-4.0),)
        p = tune.CoreParams(
            rank_weight=0.5,
            own_rank=4.0,
            alone_rank_weight=2.0,
            alone_own_penalty=3.0,
            plain=3,
            plain_weight=0.4,
            own_plain_weight=0.4,
        )
        with_ctx = make_item(alone=False, rime=rime, generated=gen)
        alone = make_item(alone=True, rime=rime, generated=gen)
        self.assertEqual(tune.simulate_core(with_ctx, p)[0], "安卓")
        self.assertEqual(tune.simulate_core(alone, p)[0], "按住")

    def test_misread_placed_after_last_whole_in_two_pages(self):
        # page_size=2 -> misread_after=4; rime[0..2] whole, rime[3] partial (not whole), rime[4] whole.
        # Last whole in first 4 is index 2 ("丙"). Misread "当" (not in Rime) must appear right after "丙".
        it = make_item(
            word=True,
            page_size=2,
            rime=(
                make_rime(0, "但", whole=True, cond=-3.0, plain=-3.0),
                make_rime(1, "单", whole=True, cond=-3.5, plain=-3.5),
                make_rime(2, "丙", whole=True, cond=-4.0, plain=-4.0),
                make_rime(3, "partial", whole=False, scored=False),
                make_rime(4, "淡", whole=True, scored=False),
            ),
            generated=(make_gen(0, "当", cond=-0.1, plain=-0.1, misread=True),),
        )
        p = tune.CoreParams(scored=4, plain=3)
        out = tune.simulate_core(it, p)
        self.assertEqual(out, ["但", "单", "丙", "当", "partial", "淡"])

    def test_misread_present_in_rime_stays_in_model_tail(self):
        # If Rime also lists the misread candidate (e.g. fuzzy pinyin on), list() does not defer it past 2 pages.
        it = make_item(
            word=True,
            page_size=2,
            rime=(
                make_rime(0, "但", whole=True, cond=-3.0, plain=-3.0),
                make_rime(1, "单", whole=True, cond=-3.5, plain=-3.5),
                make_rime(2, "丙", whole=True, cond=-4.0, plain=-4.0),
                make_rime(3, "丁", whole=True, scored=False),
                make_rime(4, "当", whole=True, scored=False),
            ),
            generated=(make_gen(0, "当", cond=-0.1, plain=-0.1, misread=True),),
        )
        p = tune.CoreParams(scored=2, plain=3)
        out = tune.simulate_core(it, p)
        # Model order: ["但", "单", "当"(misread)]; since "当" is in rime_visible, it stays right after "单".
        self.assertEqual(out, ["但", "单", "当", "丙", "丁"])

    def test_leaves_out_and_max_gen_syllables_filtered(self):
        it = make_item(
            syllables=14,
            rime=(make_rime(0, "原句", cond=-5.0, plain=-5.0),),
            generated=(
                make_gen(0, "短", cond=-0.5, plain=-0.5, edits=3),
                make_gen(1, "好句", cond=-1.0, plain=-1.0, edits=1),
            ),
        )
        p = tune.CoreParams(typos=2, max_gen_syllables=0)
        out = tune.simulate_core(it, p)
        self.assertEqual(out, ["好句", "原句"])
        self.assertNotIn("短", out)

        # With max_gen_syllables=12, all generated candidates are skipped for 14-syllable input.
        out_skip = tune.simulate_core(
            it, tune.CoreParams(typos=2, max_gen_syllables=12)
        )
        self.assertEqual(out_skip, ["原句"])

    def test_fix_lead_and_floor_and_alone_penalty(self):
        # Alone item: Rime[0] score = -2.0 + 0.4*(-3.0) = -3.2.
        # fix uses kRankWeight*log1p(kOwnRank) (NOT aloneOwnPenalty):
        # lp = cond - 0.5*log1p(4) + 0.4*(-3.0) = cond - 2.0047.
        # For cond = -1.5 -> lp = -3.5047 > first - 0.5 (-3.7) -> inserted at index 0!
        fx_lead = tune.FixCand(
            "越来越小",
            "越来越小",
            edits=1,
            leaves_out=False,
            scored=True,
            cond=-1.5,
            plain=-3.0,
        )
        it = make_item(
            alone=True,
            page_size=5,
            rime=(
                make_rime(0, "越来玉小", cond=-2.0, plain=-3.0),
                make_rime(1, "甲", cond=-4.0, plain=-4.0),
                make_rime(2, "乙", cond=-5.0, plain=-5.0),
                make_rime(3, "丙", cond=-6.0, plain=-6.0),
                make_rime(4, "丁", cond=-7.0, plain=-7.0),
            ),
            fix=fx_lead,
        )
        p = tune.CoreParams(
            rank_weight=0.5, own_rank=4.0, plain_weight=0.4, fix_lead=0.5, fix_floor=4.0
        )
        self.assertEqual(tune.simulate_core(it, p)[0], "越来越小")

        # For cond = -3.0 -> lp = -5.0047: trails -3.2 by 1.8 (between 0.5 and 4.0) -> placed at page_size-1 (4).
        fx_floor = tune.FixCand(
            "越来越小",
            "越来越小",
            edits=1,
            leaves_out=False,
            scored=True,
            cond=-3.0,
            plain=-3.0,
        )
        it_floor = make_item(alone=True, page_size=5, rime=it.rime, fix=fx_floor)
        out_floor = tune.simulate_core(it_floor, p)
        self.assertEqual(out_floor[4], "越来越小")

        # fix with edits > kTypos is ignored.
        fx_bad = tune.FixCand(
            "越来越小",
            "越来越小",
            edits=3,
            leaves_out=True,
            scored=False,
            cond=0.0,
            plain=0.0,
        )
        it_bad = make_item(alone=True, page_size=5, rime=it.rime, fix=fx_bad)
        self.assertNotIn("越来越小", tune.simulate_core(it_bad, p))

    def test_learned_first_pinned_above_model_and_fix(self):
        fx = tune.FixCand(
            "我们",
            "我们",
            edits=0,
            leaves_out=False,
            scored=True,
            cond=-0.1,
            plain=-0.1,
        )
        it = make_item(
            rime=(
                make_rime(0, "我没", learned=True, cond=-8.0, plain=-8.0),
                make_rime(1, "外面", cond=-2.0, plain=-2.0),
            ),
            generated=(make_gen(0, "完美", cond=-0.5, plain=-0.5),),
            fix=fx,
        )
        out = tune.simulate_core(it, tune.CoreParams())
        self.assertEqual(out[0], "我没")

    def test_unranked_item_returns_base_rime_order(self):
        it = make_item(
            ranked=False,
            letters=70,
            rime=(
                make_rime(0, "超长第一", scored=False),
                make_rime(1, "超长第二", scored=False),
            ),
            generated=(make_gen(0, "模型", cond=-0.1, plain=-0.1),),
        )
        self.assertEqual(
            tune.simulate_core(it, tune.CoreParams()), ["超长第一", "超长第二"]
        )

    def test_smaller_kscored_allows_generated_matching_dropped_rime_cand(self):
        # Rime[2] is "目标" (scored in dump up to 4). Generated[0] is also "目标".
        # With kScored=2, Rime[2] is not scored, so Generated[0] is NOT deduped and can win!
        it = make_item(
            rime=(
                make_rime(0, "甲", cond=-3.0, plain=-3.0),
                make_rime(1, "乙", cond=-4.0, plain=-4.0),
                make_rime(2, "目标", cond=-0.5, plain=-0.5),
            ),
            generated=(make_gen(0, "目标", cond=-0.5, plain=-0.5),),
        )
        out_sc2 = tune.simulate_core(
            it, tune.CoreParams(scored=2, rank_weight=0.5, own_rank=4.0)
        )
        self.assertEqual(out_sc2[0], "目标")

    def test_jsonl_load_parity_and_tuning(self):
        with tempfile.TemporaryDirectory() as tmp:
            dev_dir = Path(tmp) / "dev"
            dump_dir = Path(tmp) / "out"
            dev_dir.mkdir()
            dump_dir.mkdir()

            # Create 2 synthetic dev items where higher plain_weight fixes top-1.
            items = [
                make_item(
                    target="好句",
                    rime=(
                        make_rime(0, "错句", cond=-1.0, plain=-12.0),
                        make_rime(1, "好句", cond=-1.4, plain=-1.0),
                    ),
                ),
                make_item(
                    target="正确",
                    rime=(
                        make_rime(0, "错误", cond=-1.0, plain=-10.0),
                        make_rime(1, "正确", cond=-1.3, plain=-1.0),
                    ),
                ),
            ]
            # Shipped constants used for generating fake actual TSV output:
            shipped = tune.parse_shipped_params()
            dev_lines = []
            tsv_lines = []
            dump_lines = []
            for idx, it in enumerate(items):
                cands = tune.simulate_core(it, shipped)
                r = tune.target_rank(cands, it.target)
                dev_lines.append(f"上下文\tceshi\t{it.target}\tword")
                tsv_lines.append(f"{r}\tceshi\t{it.target}\t{'|'.join(cands[:3])}")
                dump_lines.append(
                    json.dumps(
                        {
                            "item": idx,
                            "ranked": True,
                            "alone": False,
                            "word": False,
                            "syllables": 2,
                            "letters": 5,
                            "page_size": 5,
                            "score_count": shipped.scored,
                            "beam": 3,
                            "max_gen_syllables": 0,
                            "traditional": False,
                            "rime": [
                                {
                                    "index": c.index,
                                    "text": c.text,
                                    "whole": True,
                                    "learned": False,
                                    "sentence": False,
                                    "scored": True,
                                    "cond": c.cond,
                                    "plain": c.plain,
                                }
                                for c in it.rime
                            ],
                            "generated": [],
                            "fix": None,
                        },
                        ensure_ascii=False,
                    )
                )
            (dev_dir / "dev-sent-chat.tsv").write_text(
                "\n".join(dev_lines) + "\n", encoding="utf-8"
            )
            (dump_dir / "core.dev-sent-chat.tsv").write_text(
                "\n".join(tsv_lines) + "\n", encoding="utf-8"
            )
            (dump_dir / "core.dev-sent-chat.tsv.dump").write_text(
                "\n".join(dump_lines) + "\n", encoding="utf-8"
            )

            sets = tune.load_core_dump(dev_dir, dump_dir)
            total, t1, t3, rk, mm = tune.verify_parity(sets, shipped)
            self.assertEqual((total, t1, t3, rk, mm), (2, 2, 2, 2, []))

            # Now test tune_core improves top-1 from 0% to 100% when starting from zero plain weight.
            zero_plain = tune.CoreParams(
                plain_weight=0.0, own_plain_weight=0.0, rank_weight=2.0
            )
            sh_t1, _, _ = tune.evaluate_core(sets, zero_plain)
            self.assertEqual(sh_t1, 0.0)
            best_p, best_t1, _, _ = tune.tune_core(sets, zero_plain)
            self.assertEqual(best_t1, 100.0)
            self.assertGreater(best_p.plain_weight, 0.0)

            # End-to-end CLI with --json (regression test for slots=True CoreParams serialization).
            out_json = Path(tmp) / "summary.json"
            rc = tune.main(
                [
                    "--core",
                    "--strict-parity",
                    "--tune-all",
                    "--json",
                    str(out_json),
                    str(dev_dir),
                    str(dump_dir),
                ]
            )
            self.assertEqual(rc, 0)
            data = json.loads(out_json.read_text(encoding="utf-8"))
            self.assertIn("shipped", data)
            dump_rec = data["dumps"][str(dump_dir)]
            self.assertEqual(dump_rec["parity"]["top1_matches"], 2)
            self.assertIn("best_same_latency", dump_rec)
            self.assertIn("best_unconstrained", dump_rec)

            # Missing paired core.*.tsv must fail rather than silently skipping parity.
            (dump_dir / "core.dev-sent-chat.tsv").unlink()
            with self.assertRaises(FileNotFoundError):
                tune.load_core_dump(dev_dir, dump_dir)

    def test_short_guard_rejects_shorter_top1_on_long_sets(self):
        # On dev-long-chat, raising own_plain_weight makes item 0 pick a shorter generated text ("短"),
        # increasing short% from 0% to 50% while raising plain_weight fixes item 1 (top-1 0% -> 50%).
        long_items = [
            make_item(
                target="完整长句子目标",
                rime=(make_rime(0, "完整长句子错词", cond=-1.0, plain=-10.0),),
                generated=(make_gen(0, "短", cond=-1.2, plain=-1.0, edits=0),),
            ),
            make_item(
                target="正确长句子目标",
                rime=(
                    make_rime(0, "错误长句子一体", cond=-1.0, plain=-10.0),
                    make_rime(1, "正确长句子目标", cond=-1.5, plain=-1.0),
                ),
            ),
        ]
        sets = {"dev-long-chat": long_items}
        shipped = tune.CoreParams(
            rank_weight=0.5, own_rank=4.0, plain_weight=0.0, own_plain_weight=0.0
        )
        _, _, sh_per = tune.evaluate_core(sets, shipped)
        self.assertEqual(sh_per["dev-long-chat"]["short"], 0.0)

        p_guarded, _, _, per_guarded = tune.tune_core(
            sets, shipped, max_short_increase=0.5, min_top3_delta=0.0
        )
        self.assertEqual(per_guarded["dev-long-chat"]["short"], 0.0)
        self.assertEqual(per_guarded["dev-long-chat"]["top1"], 50.0)
        self.assertGreater(p_guarded.plain_weight, 0.0)
        self.assertLessEqual(p_guarded.own_plain_weight, 0.1)

        # When Rime[1] itself is short, ANY plain_weight boost raises short% from 0% -> 50% and must be rejected.
        long_items_rime_short = [
            make_item(
                target="完整长句子目标",
                rime=(
                    make_rime(0, "完整长句子错词", cond=-1.0, plain=-10.0),
                    make_rime(1, "短", cond=-1.1, plain=-1.0),
                ),
            ),
            make_item(
                target="正确长句子目标",
                rime=(
                    make_rime(0, "错误长句子一体", cond=-1.0, plain=-10.0),
                    make_rime(1, "正确长句子目标", cond=-1.5, plain=-1.0),
                ),
            ),
        ]
        sets2 = {"dev-long-chat": long_items_rime_short}
        _, t1_guarded, _, per2 = tune.tune_core(
            sets2, shipped, max_short_increase=0.5, min_top3_delta=0.0
        )
        self.assertEqual(per2["dev-long-chat"]["short"], 0.0)
        self.assertEqual(t1_guarded, 0.0)

        _, t1_unguarded, _, per2_un = tune.tune_core(
            sets2, shipped, max_short_increase=None, min_top3_delta=None
        )
        self.assertEqual(t1_unguarded, 50.0)
        self.assertEqual(per2_un["dev-long-chat"]["short"], 50.0)

    def test_min_top3_delta_guard_prevents_top3_regression(self):
        # Items 0 & 1 need rank_weight > 1.44 for Rime[0] to overtake Rime[1].
        # Item 2's target (Rime[3]) falls out of top-3 as soon as rank_weight > 0.70.
        # With min_top3_delta=0.0, top-3 regression is blocked; with min_top3_delta=None, top-1 gain is taken.
        shipped = tune.CoreParams(
            rank_weight=0.0, own_rank=4.0, plain_weight=0.0, own_plain_weight=0.0
        )
        items_trade = [
            make_item(
                target="甲",
                rime=(
                    make_rime(0, "甲", cond=-3.0, plain=-2.0),
                    make_rime(1, "错一", cond=-2.0, plain=-2.0),
                ),
            ),
            make_item(
                target="甲二",
                rime=(
                    make_rime(0, "甲二", cond=-3.0, plain=-2.0),
                    make_rime(1, "错二", cond=-2.0, plain=-2.0),
                ),
            ),
            make_item(
                target="丁",
                rime=(
                    make_rime(0, "一", cond=-2.0, plain=-2.0),
                    make_rime(1, "二", cond=-2.0, plain=-2.0),
                    make_rime(2, "三", cond=-2.0, plain=-2.0),
                    make_rime(3, "丁", cond=-1.8, plain=-2.0),
                ),
            ),
        ]
        sets_trade = {"dev-sent-chat": items_trade}
        sh_t1, sh_t3, _ = tune.evaluate_core(sets_trade, shipped)
        self.assertAlmostEqual(sh_t1, 100.0 / 3, places=4)
        self.assertEqual(sh_t3, 100.0)

        _, t1_keep_t3, t3_keep, _ = tune.tune_core(
            sets_trade, shipped, max_short_increase=None, min_top3_delta=0.0
        )
        self.assertEqual(t3_keep, 100.0)
        self.assertAlmostEqual(t1_keep_t3, 100.0 / 3, places=4)

        _, t1_allow_drop, t3_drop, _ = tune.tune_core(
            sets_trade, shipped, max_short_increase=None, min_top3_delta=None
        )
        self.assertGreater(t1_allow_drop, t1_keep_t3)
        self.assertLess(t3_drop, 100.0)

    def test_infeasible_restart_escapes_to_feasible_optimum(self):
        # Infeasible start (plain_weight=1.0, own_plain_weight=1.0) gets higher top-1 (66.7%) than
        # any feasible point (33.3%) while violating short-guard (short=33.3% > 0.5%).
        # run_from(infeasible_start) must escape to the feasible optimum (33.3% top-1, 0% short)
        # instead of staying trapped by its infeasible 66.7% score.
        long_items = [
            make_item(
                target="完整长句子目标",
                rime=(make_rime(0, "完整长句子错词", cond=-1.0, plain=-10.0),),
                generated=(make_gen(0, "短", cond=-1.2, plain=-1.0, edits=0),),
            ),
            make_item(
                target="正确长句子目标",
                rime=(
                    make_rime(0, "错误长句子一体", cond=-1.0, plain=-10.0),
                    make_rime(1, "正确长句子目标", cond=-1.5, plain=-1.0),
                ),
            ),
            make_item(
                target="模型长句子目标",
                rime=(make_rime(0, "普通长句子错词", cond=-1.0, plain=-10.0),),
                generated=(
                    make_gen(0, "模型长句子目标", cond=-1.2, plain=-1.0, edits=0),
                ),
            ),
        ]
        sets = {"dev-long-chat": long_items}
        shipped = tune.CoreParams(
            rank_weight=0.5, own_rank=4.0, plain_weight=0.0, own_plain_weight=0.0
        )
        infeasible_start = tune.CoreParams(
            rank_weight=0.5, own_rank=4.0, plain_weight=1.0, own_plain_weight=1.0
        )
        inf_t1, _, inf_per = tune.evaluate_core(sets, infeasible_start)
        self.assertGreater(inf_t1, 60.0)
        self.assertGreater(inf_per["dev-long-chat"]["short"], 30.0)

        best_p, best_t1, _, best_per = tune.tune_core(
            sets,
            shipped,
            max_short_increase=0.5,
            min_top3_delta=0.0,
            starts=[infeasible_start],
        )
        self.assertEqual(best_per["dev-long-chat"]["short"], 0.0)
        self.assertAlmostEqual(best_t1, 100.0 / 3, places=4)
        self.assertGreater(best_p.plain_weight, 0.0)
        self.assertLessEqual(best_p.own_plain_weight, 0.1)


if __name__ == "__main__":
    unittest.main()
