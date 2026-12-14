"""Unit tests for android/test/japanese-lm/score.py (#565)."""

import json
import tempfile
import unittest
from pathlib import Path

import score


def _write_run(
    run_dir: Path,
    sets_dir: Path,
    stack: str,
    set_rows: dict[str, list[tuple[str, str, str, str]]],
    out_rows: dict[str, list[tuple[int, str, str, str]]],
    key_lines: dict[str, list[str]],
) -> Path:
    run_dir.mkdir(parents=True, exist_ok=True)
    sets_dir.mkdir(parents=True, exist_ok=True)
    for name, items in set_rows.items():
        (sets_dir / f"{name}.tsv").write_text(
            "".join("\t".join(r) + "\n" for r in items), encoding="utf-8"
        )
        (run_dir / f"{stack}.{name}.tsv").write_text(
            "".join(f"{r[0]}\t{r[1]}\t{r[2]}\t{r[3]}\n" for r in out_rows[name]),
            encoding="utf-8",
        )
        (run_dir / f"{stack}.{name}.tsv.keys").write_text(
            "\n".join(key_lines[name]) + "\n", encoding="utf-8"
        )
    summary = score.summarise(run_dir, sets_dir)
    summary_path = run_dir / "summary.json"
    summary_path.write_text(
        json.dumps(summary, ensure_ascii=False, indent=1), encoding="utf-8"
    )
    return summary_path


def _full_stack(
    *,
    top1: float = 80.0,
    top3: float = 90.0,
    include_predict: bool = True,
    convert_ms: list[float] | None = None,
    next_ms: list[float] | None = None,
    key_ms: list[float] | None = None,
) -> dict:
    d: dict = {}
    for name in score.BAR_PC_SETS:
        d[name] = {
            "items": 100,
            "top1": top1,
            "top3": top3,
            "page1": min(100.0, top3 + 2.0),
            "cer": 5.0,
        }
    if include_predict:
        for name in score.BAR_PREDICT_SETS:
            d[name] = {
                "items": 100,
                "top1": 10.0,
                "top3": 20.0,
                "page1": 30.0,
                "cer": 50.0,
            }
    d["key_ms"] = [0.2, 0.5] if key_ms is None else key_ms
    d["convert_ms"] = convert_ms
    d["next_ms"] = next_ms
    d["rss_mb"] = 40
    return d


class ScoreTests(unittest.TestCase):
    def test_levenshtein_and_cer(self):
        self.assertEqual(score.levenshtein("日本語", "日本語"), 0)
        self.assertEqual(score.levenshtein("今日は晴れ", "今日は雨"), 2)
        self.assertEqual(score.levenshtein("今日は晴", "今日は雨"), 1)
        self.assertEqual(score.levenshtein("東京", ""), 2)
        self.assertEqual(score.levenshtein("", "大阪"), 2)

    def test_morphemes_right(self):
        self.assertEqual(
            score.morphemes_right(
                "今日はいい天気です",
                ["今日", "は", "いい", "天気", "です"],
                "今日はよい天気です",
            ),
            4,
        )
        self.assertEqual(
            score.morphemes_right(
                "私は学生です", ["私", "は", "学生", "です"], "私は学生です"
            ),
            4,
        )
        # Insertion inside a morpheme ("振舞っ" vs "振る舞っ") must NOT count as matched
        self.assertEqual(
            score.morphemes_right("振舞った", ["振舞っ", "た"], "振る舞った"),
            1,
        )

    def test_summarise_and_compare_and_table(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            sets_dir = root / "sets"
            set_rows = {
                "sent-chat": [
                    ("", "kyouhaiitenki", "今日はいい天気", "今日 は いい 天気"),
                    ("", "watashihagakusei", "私は学生", "私 は 学生"),
                ],
                "typo": [
                    ("", "nihonho", "日本語", "slip"),
                    ("", "toukyo", "東京", "omit"),
                ],
                "next-chat": [
                    ("明日は", "", "晴れ", "ha|は"),
                    ("昨日は", "", "雨", "ha|は"),
                ],
            }
            out_rows = {
                "sent-chat": [
                    (
                        0,
                        "kyouhaiitenki",
                        "今日はいい天気",
                        "今日はいい天気|今日は良い天気",
                    ),
                    (1, "watashihagakusei", "私は学生", "私学生|私は学生"),
                ],
                "typo": [
                    (0, "nihonho", "日本語", "日本語"),
                    (4, "toukyo", "東京", "当教|冬京|東郷"),
                ],
                "next-chat": [
                    (2, "", "晴れ", "雨|曇り|晴れ"),
                    (-2, "", "雨", ""),  # setup mismatch excluded from denominator
                ],
            }
            keys1 = {
                "sent-chat": ["key 100", "key 200", "convert 500", "rss_kb 51200"],
                "typo": ["key 150", "convert 600", "rss_kb 61440"],
                "next-chat": ["next 300", "rss_kb 40960"],
            }
            keys2 = {
                "sent-chat": ["key 110", "key 210", "convert 520", "rss_kb 51200"],
                "typo": ["key 160", "convert 620", "rss_kb 61440"],
                "next-chat": ["next 310", "rss_kb 40960"],
            }

            s1 = _write_run(root / "r1", sets_dir, "mozc-pc", set_rows, out_rows, keys1)
            s2 = _write_run(root / "r2", sets_dir, "mozc-pc", set_rows, out_rows, keys2)

            d1 = json.loads(s1.read_text(encoding="utf-8"))["mozc-pc"]
            self.assertEqual(d1["sent-chat"]["top1"], 50.0)
            self.assertEqual(d1["sent-chat"]["top3"], 100.0)
            self.assertEqual(d1["sent-chat"]["page1"], 100.0)
            self.assertEqual(d1["sent-chat"]["short"], 50.0)
            self.assertEqual(d1["sent-chat"]["morpheme_acc"], round(100 * 6 / 7, 1))
            self.assertEqual(d1["typo"]["top1_by_kind"], {"omit": 0.0, "slip": 100.0})
            self.assertEqual(d1["typo"]["page1"], 100.0)
            self.assertEqual(d1["next-chat"]["items"], 2)
            self.assertEqual(d1["next-chat"]["skipped"], 1)
            self.assertEqual(d1["next-chat"]["top3"], 100.0)  # 1 of 1 scored
            self.assertEqual(d1["rss_mb"], 60)

            self.assertEqual(score.compare(s1, s2), 0)
            md = score.table(s1, s2)
            self.assertIn("Mozc (PC: romaji + Space)", md)
            self.assertIn("1 skipped", md)
            self.assertIn("Peak RSS (VmHWM)", md)

            # Mutating one row must fail --compare
            p2 = root / "r2" / "mozc-pc.typo.tsv"
            p2.write_text(
                p2.read_text(encoding="utf-8").replace("日本語", "ニホンゴ"),
                encoding="utf-8",
            )
            self.assertEqual(score.compare(s1, s2), 1)

    def test_compare_rejects_latency_regression(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            sets_dir = root / "sets"
            set_rows = {"sent-chat": [("", "a", "あ", "あ")]}
            out_rows = {"sent-chat": [(0, "a", "あ", "あ")]}
            s1 = _write_run(
                root / "r1",
                sets_dir,
                "mozc-pc",
                set_rows,
                out_rows,
                {"sent-chat": ["key 1000", "rss_kb 1024"]},
            )
            s2 = _write_run(
                root / "r2",
                sets_dir,
                "mozc-pc",
                set_rows,
                out_rows,
                {"sent-chat": ["key 2000", "rss_kb 1024"]},
            )
            self.assertEqual(score.compare(s1, s2), 1)

    def test_bar_mozc_not_overridden_by_ref(self):
        """(a) Candidate within 2pt of ref but below mozc-pc must FAIL; matching both passes."""
        with tempfile.TemporaryDirectory() as td:
            s_path = Path(td) / "summary.json"
            mozc_pc = _full_stack(
                top1=80.0, include_predict=False, convert_ms=[0.4, 1.0], next_ms=None
            )
            mozc_touch = _full_stack(
                top1=80.0,
                include_predict=True,
                convert_ms=None,
                next_ms=[0.3, 0.8],
                key_ms=[0.5, 1.5],
            )
            ref = _full_stack(
                top1=81.0,
                include_predict=True,
                convert_ms=[0.4, 1.0],
                next_ms=[0.3, 0.8],
            )
            # Candidate is within 2pt of ref (79.5 >= 79.0) but below mozc-pc (79.5 < 80.0) -> FAIL
            cand_below_mozc = _full_stack(
                top1=80.0,
                include_predict=True,
                convert_ms=[0.4, 1.0],
                next_ms=[0.3, 0.8],
            )
            cand_below_mozc["sent-chat"]["top1"] = 79.5
            s_path.write_text(
                json.dumps(
                    {
                        "mozc-pc": mozc_pc,
                        "mozc-touch": mozc_touch,
                        "ref": ref,
                        "ja-core": cand_below_mozc,
                    }
                ),
                encoding="utf-8",
            )
            self.assertFalse(score.bar(s_path))

            # Candidate within 2pt of ref on predict-chat (8.5 >= 8.0) but below mozc-touch (8.5 < 10.0) -> FAIL
            cand_below_touch = _full_stack(
                top1=80.0,
                include_predict=True,
                convert_ms=[0.4, 1.0],
                next_ms=[0.3, 0.8],
            )
            cand_below_touch["predict-chat"]["top1"] = 8.5
            s_path.write_text(
                json.dumps(
                    {
                        "mozc-pc": mozc_pc,
                        "mozc-touch": mozc_touch,
                        "ref": ref,
                        "ja-core": cand_below_touch,
                    }
                ),
                encoding="utf-8",
            )
            self.assertFalse(score.bar(s_path))

            # Candidate matching mozc-pc/mozc-touch (80.0 / 10.0) and within 2pt of ref (81.0) -> PASS
            cand_good = _full_stack(
                top1=80.0,
                include_predict=True,
                convert_ms=[0.4, 1.0],
                next_ms=[0.3, 0.8],
            )
            s_path.write_text(
                json.dumps(
                    {
                        "mozc-pc": mozc_pc,
                        "mozc-touch": mozc_touch,
                        "ref": ref,
                        "ja-core": cand_good,
                    }
                ),
                encoding="utf-8",
            )
            self.assertTrue(score.bar(s_path))

            # Candidate beats Mozc (80.0) but drops >2pt below ref (83.0 -> 80.0) -> FAIL
            ref_strong = _full_stack(
                top1=83.0,
                include_predict=True,
                convert_ms=[0.4, 1.0],
                next_ms=[0.3, 0.8],
            )
            s_path.write_text(
                json.dumps(
                    {
                        "mozc-pc": mozc_pc,
                        "mozc-touch": mozc_touch,
                        "ref": ref_strong,
                        "ja-core": cand_good,
                    }
                ),
                encoding="utf-8",
            )
            self.assertFalse(score.bar(s_path))

    def test_bar_rejects_missing_sets_or_timings(self):
        """(b) Missing sets (e.g. only sent-chat) or missing required timings must FAIL."""
        with tempfile.TemporaryDirectory() as td:
            s_path = Path(td) / "summary.json"
            mozc_pc = _full_stack(include_predict=False, convert_ms=[0.4, 1.0])
            mozc_touch = _full_stack(
                include_predict=True, convert_ms=None, next_ms=[0.3, 0.8]
            )

            # Only sent-chat, no timings -> FAIL
            partial = {
                "sent-chat": {
                    "items": 100,
                    "top1": 90.0,
                    "top3": 95.0,
                    "page1": 98.0,
                    "cer": 2.0,
                },
                "key_ms": None,
                "convert_ms": None,
                "next_ms": None,
                "rss_mb": 30,
            }
            s_path.write_text(
                json.dumps({"mozc-pc": partial, "ja-core": partial}), encoding="utf-8"
            )
            self.assertFalse(score.bar(s_path))

            # Complete sets on PC, but missing convert_ms -> FAIL
            pc_no_conv = _full_stack(include_predict=False, convert_ms=None)
            s_path.write_text(
                json.dumps({"mozc-pc": mozc_pc, "ja-core": pc_no_conv}),
                encoding="utf-8",
            )
            self.assertFalse(score.bar(s_path, "ja-core", "mozc-pc"))

            # Complete combined sets, but missing next_ms -> FAIL
            comb_no_next = _full_stack(
                include_predict=True, convert_ms=[0.4, 1.0], next_ms=None
            )
            s_path.write_text(
                json.dumps(
                    {
                        "mozc-pc": mozc_pc,
                        "mozc-touch": mozc_touch,
                        "ja-core": comb_no_next,
                    }
                ),
                encoding="utf-8",
            )
            self.assertFalse(score.bar(s_path))

            # Missing candidate or explicit self-comparison -> FAIL
            s_path.write_text(json.dumps({"mozc-pc": mozc_pc}), encoding="utf-8")
            self.assertFalse(score.bar(s_path))
            self.assertFalse(score.bar(s_path, "mozc-pc", "mozc-pc"))

    def test_bar_touch_only_candidate_passes_without_pc_convert_ms(self):
        """(c) Touch-only candidate without PC convert_ms passes when all touch checks pass."""
        with tempfile.TemporaryDirectory() as td:
            s_path = Path(td) / "summary.json"
            mozc_pc = _full_stack(
                top1=80.0,
                include_predict=False,
                convert_ms=[0.4, 1.0],
                next_ms=None,
                key_ms=[0.2, 0.5],
            )
            mozc_touch = _full_stack(
                top1=80.0,
                include_predict=True,
                convert_ms=None,
                next_ms=[0.3, 0.8],
                key_ms=[1.0, 7.0],
            )
            # Touch-only candidate: convert_ms is None, key_ms matches mozc-touch (6.0 <= 7.0 * 1.25)
            touch_cand = _full_stack(
                top1=80.0,
                include_predict=True,
                convert_ms=None,
                next_ms=[0.3, 0.8],
                key_ms=[1.0, 6.0],
            )
            s_path.write_text(
                json.dumps(
                    {
                        "mozc-pc": mozc_pc,
                        "mozc-touch": mozc_touch,
                        "ja-core": touch_cand,
                    }
                ),
                encoding="utf-8",
            )
            self.assertTrue(score.bar(s_path))

            # If touch candidate exceeds touch next_ms -> FAIL
            touch_slow = json.loads(json.dumps(touch_cand))
            touch_slow["next_ms"] = [1.0, 2.0]
            s_path.write_text(
                json.dumps(
                    {
                        "mozc-pc": mozc_pc,
                        "mozc-touch": mozc_touch,
                        "ja-core": touch_slow,
                    }
                ),
                encoding="utf-8",
            )
            self.assertFalse(score.bar(s_path))

    def test_unmeasured_latency_is_none_and_renders_dash(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            sets_dir = root / "sets"
            set_rows = {"sent-chat": [("", "a", "あ", "あ")]}
            out_rows = {"sent-chat": [(0, "a", "あ", "あ")]}
            s1 = _write_run(
                root / "r1",
                sets_dir,
                "mozc-touch",
                set_rows,
                out_rows,
                {"sent-chat": ["key 500", "rss_kb 2048"]},
            )
            d1 = json.loads(s1.read_text(encoding="utf-8"))["mozc-touch"]
            self.assertIsNone(d1["convert_ms"])
            self.assertIsNone(d1["next_ms"])
            self.assertEqual(score.compare(s1, s1), 0)
            md = score.table(s1, s1)
            self.assertIn("| Space convert, ms p50 / p95 (run 2 in brackets) | — |", md)
            self.assertIn(
                "| Zero-query next-word, ms p50 / p95 (run 2 in brackets) | — |", md
            )

    def test_compare_rejects_raw_byte_line_ending_diff(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            sets_dir = root / "sets"
            set_rows = {"sent-chat": [("", "a", "あ", "あ")]}
            out_rows = {"sent-chat": [(0, "a", "あ", "あ")]}
            s1 = _write_run(
                root / "r1",
                sets_dir,
                "mozc-pc",
                set_rows,
                out_rows,
                {"sent-chat": ["key 100", "rss_kb 1024"]},
            )
            s2 = _write_run(
                root / "r2",
                sets_dir,
                "mozc-pc",
                set_rows,
                out_rows,
                {"sent-chat": ["key 100", "rss_kb 1024"]},
            )
            p2 = root / "r2" / "mozc-pc.sent-chat.tsv"
            p2.write_bytes(p2.read_bytes().replace(b"\n", b"\r\n"))
            self.assertEqual(score.compare(s1, s2), 1)

    def test_bar_archived_mozc_baseline_file(self):
        """Committed baselines/mozc.json gates ja-pc and ja-touch via --baseline without live Mozc."""
        import subprocess
        import sys

        baseline = Path(__file__).resolve().parent / "baselines" / "mozc.json"
        self.assertTrue(baseline.is_file(), "archived baselines/mozc.json must exist")
        archived = json.loads(baseline.read_text(encoding="utf-8"))
        self.assertIn("mozc-pc", archived)
        self.assertIn("mozc-touch", archived)

        with tempfile.TemporaryDirectory() as td:
            s_path = Path(td) / "summary.json"
            # Candidate matching archived mozc-pc / mozc-touch exactly passes; regressing 1 set fails.
            ja_pc = json.loads(json.dumps(archived["mozc-pc"]))
            ja_touch = json.loads(json.dumps(archived["mozc-touch"]))
            s_path.write_text(
                json.dumps({"ja-pc": ja_pc, "ja-touch": ja_touch}), encoding="utf-8"
            )
            self.assertFalse(score.bar(s_path, "ja-pc", "mozc-pc"))
            self.assertTrue(score.bar(s_path, "ja-pc", "mozc-pc", baseline=baseline))
            self.assertTrue(
                score.bar(s_path, "ja-touch", "mozc-touch", baseline=baseline)
            )
            # CLI --bar --baseline works end-to-end
            res = subprocess.run(
                [
                    sys.executable,
                    "-I",
                    str(Path(__file__).resolve().parent / "score.py"),
                    "--bar",
                    "--baseline",
                    str(baseline),
                    str(s_path),
                    "ja-pc",
                    "mozc-pc",
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

            # Drop ja-pc sent-chat top1 by 0.5pt -> must FAIL against archived mozc-pc
            ja_pc["sent-chat"]["top1"] = round(ja_pc["sent-chat"]["top1"] - 0.5, 1)
            s_path.write_text(json.dumps({"ja-pc": ja_pc}), encoding="utf-8")
            self.assertFalse(score.bar(s_path, "ja-pc", "mozc-pc", baseline=baseline))

    def test_bar_requires_extra_ref_sets_and_multiturn_cold_baseline(self):
        """If ref supplies ctx-long-span or ctx-multiturn, cand must supply them too; cold forget_clean works."""
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            sets_dir = root / "sets"
            set_rows = {
                "ctx-multiturn": [
                    ("", "kue-sa-", "クエーサー", "s=001;action=turn_commit;send=0"),
                    (
                        "",
                        "kibannwokue-sa-he",
                        "基盤をクエーサーへ",
                        "s=001;action=turn_commit",
                    ),
                    ("監視は", "kue-sa-", "クエーサー", "s=001;action=verify_entity"),
                    ("", "kue-sa-", "クエーサー", "s=001;action=forget"),
                ]
            }
            out_rows = {
                "ctx-multiturn": [
                    (2, "kue-sa-", "クエーサー", "食え|食えさ|クエーサー"),
                    (
                        0,
                        "kibannwokue-sa-he",
                        "基盤をクエーサーへ",
                        "基盤をクエーサーへ",
                    ),
                    (0, "kue-sa-", "クエーサー", "クエーサー"),
                    (2, "kue-sa-", "クエーサー", "食え|食えさ|クエーサー"),
                ]
            }
            s1 = _write_run(
                root / "r1",
                sets_dir,
                "ja-pc",
                set_rows,
                out_rows,
                {"ctx-multiturn": ["key 100", "convert 200", "rss_kb 1024"]},
            )
            mm = json.loads(s1.read_text(encoding="utf-8"))["ja-pc"]["ctx-multiturn"][
                "multiturn_metrics"
            ]
            self.assertEqual(mm["setup_failures"], 0)
            self.assertEqual(mm["entity_cold_top1"], 0.0)
            self.assertEqual(mm["entity_cold_non1_n"], 1)
            self.assertEqual(mm["entity_learned_top1"], 100.0)
            self.assertEqual(mm["forget_clean"], 100.0)
            self.assertEqual(mm["forget_changed_on_learn_n"], 1)
            self.assertEqual(mm["forget_reverted_pct"], 100.0)

            # Bar gate: if ref has ctx-long-span and ja-core omits it, bar MUST fail
            s_path = root / "summary.json"
            ref = _full_stack(top1=80.0, include_predict=False, convert_ms=[0.4, 1.0])
            ref["ctx-long-span"] = {"items": 360, "top1": 75.0, "top3": 85.0}
            cand = _full_stack(top1=80.0, include_predict=False, convert_ms=[0.4, 1.0])
            s_path.write_text(
                json.dumps({"ref": ref, "ja-core": cand}), encoding="utf-8"
            )
            self.assertFalse(score.bar(s_path, "ja-core", "ref"))
            cand["ctx-long-span"] = {"items": 360, "top1": 74.0, "top3": 84.0}
            s_path.write_text(
                json.dumps({"ref": ref, "ja-core": cand}), encoding="utf-8"
            )
            self.assertTrue(score.bar(s_path, "ja-core", "ref"))

    def test_ctx_disambig_by_tag_and_table(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            sets_dir = root / "sets"
            set_rows = {
                "ctx-disambig": [
                    ("川を渡る\\nその", "hashi", "橋", "tag=homophone;pair=はし"),
                    ("食事で使う\\nその", "hashi", "箸", "tag=homophone;pair=はし"),
                    (
                        "大阪出張で乗る\\nその",
                        "shinn",
                        "新幹線",
                        "tag=prefix;pair=しん",
                    ),
                ],
            }
            out_rows = {
                "ctx-disambig": [
                    (0, "hashi", "橋", "橋|箸|端"),
                    (1, "hashi", "箸", "橋|箸|端"),
                    (0, "shinn", "新幹線", "新幹線|診察|申請"),
                ],
            }
            s1 = _write_run(
                root / "r1",
                sets_dir,
                "ja-touch",
                set_rows,
                out_rows,
                {"ctx-disambig": ["key 100", "rss_kb 1024"]},
            )
            d1 = json.loads(s1.read_text(encoding="utf-8"))["ja-touch"]["ctx-disambig"]
            self.assertEqual(d1["by_tag"]["homophone"]["n"], 2)
            self.assertEqual(d1["by_tag"]["homophone"]["top1"], 50.0)
            self.assertEqual(d1["by_tag"]["prefix"]["n"], 1)
            self.assertEqual(d1["by_tag"]["prefix"]["top1"], 100.0)
            self.assertEqual(d1["key_ms"], [0.1, 0.1])
            md = score.table(s1, s1)
            self.assertIn("Context disambiguation", md)
            self.assertIn("`ctx-disambig` [homophone]", md)

            # New ctx-disambig / next-ctx-multiturn latencies stay per-set and do not
            # perturb archived top-level key_ms / next_ms populations.
            set_rows_mix = {
                "sent-chat": [("昨日", "hashi", "橋", "")],
                "ctx-disambig": set_rows["ctx-disambig"],
                "next-ctx-multiturn": [("昨日\\n駅", "", "出発", "ni|に")],
            }
            out_rows_mix = {
                "sent-chat": [(0, "hashi", "橋", "橋")],
                "ctx-disambig": out_rows["ctx-disambig"],
                "next-ctx-multiturn": [(0, "", "出発", "出発")],
            }
            s2 = _write_run(
                root / "r2",
                sets_dir,
                "ja-touch",
                set_rows_mix,
                out_rows_mix,
                {
                    "sent-chat": ["key 100", "rss_kb 1024"],
                    "ctx-disambig": ["key 9000", "rss_kb 1024"],
                    "next-ctx-multiturn": ["next 8000", "rss_kb 1024"],
                },
            )
            st2 = json.loads(s2.read_text(encoding="utf-8"))["ja-touch"]
            self.assertEqual(st2["key_ms"], [0.1, 0.1])
            self.assertIsNone(st2["next_ms"])
            self.assertEqual(st2["ctx-disambig"]["key_ms"], [9.0, 9.0])
            self.assertEqual(st2["next-ctx-multiturn"]["next_ms"], [8.0, 8.0])


if __name__ == "__main__":
    unittest.main()
