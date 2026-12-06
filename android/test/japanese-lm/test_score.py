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


class ScoreTests(unittest.TestCase):
    def test_levenshtein_and_cer(self):
        self.assertEqual(score.levenshtein("日本語", "日本語"), 0)
        self.assertEqual(score.levenshtein("今日は晴れ", "今日は雨"), 2)
        self.assertEqual(score.levenshtein("今日は晴", "今日は雨"), 1)
        self.assertEqual(score.levenshtein("東京", ""), 2)
        self.assertEqual(score.levenshtein("", "大阪"), 2)

    def test_morphemes_right(self):
        # 4 of 5 morphemes match ("いい" replaced with "よい")
        self.assertEqual(
            score.morphemes_right(
                "今日はいい天気です",
                ["今日", "は", "いい", "天気", "です"],
                "今日はよい天気です",
            ),
            4,
        )
        # Exact match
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
                    ("明日は", "", "晴れ", ""),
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
            # 6 of 7 morphemes matched ("は" dropped in item 2)
            self.assertEqual(d1["sent-chat"]["morpheme_acc"], round(100 * 6 / 7, 1))
            self.assertEqual(d1["typo"]["top1_by_kind"], {"omit": 0.0, "slip": 100.0})
            self.assertEqual(d1["typo"]["page1"], 100.0)  # rank 4 < PAGE_SIZE (6)
            self.assertEqual(d1["rss_mb"], 60)  # max(51200, 61440, 40960) / 1024

            self.assertEqual(score.compare(s1, s2), 0)
            md = score.table(s1, s2)
            self.assertIn("Mozc (PC: romaji + Space)", md)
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

    def test_bar_pass_and_fail(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            s_path = root / "summary.json"
            base_metrics = {
                "sent-chat": {
                    "items": 10,
                    "top1": 80.0,
                    "top3": 90.0,
                    "page1": 95.0,
                    "cer": 2.0,
                },
                "predict-chat": {
                    "items": 10,
                    "top1": 50.0,
                    "top3": 70.0,
                    "page1": 80.0,
                    "cer": 10.0,
                },
                "next-chat": {
                    "items": 10,
                    "top1": 10.0,
                    "top3": 25.0,
                    "page1": 35.0,
                    "cer": 80.0,
                },
                "key_ms": [0.2, 0.5],
                "convert_ms": [0.4, 1.0],
                "next_ms": [0.3, 0.8],
                "rss_mb": 100,
            }
            # Against mozc-pc (0 slack): matching Mozc passes, 1 pt below fails
            good_mozc = json.loads(json.dumps(base_metrics))
            s_path.write_text(
                json.dumps(
                    {
                        "mozc-pc": base_metrics,
                        "mozc-touch": base_metrics,
                        "ja-core": good_mozc,
                    }
                ),
                encoding="utf-8",
            )
            self.assertTrue(score.bar(s_path, "ja-core", "mozc-pc"))

            below_mozc = json.loads(json.dumps(base_metrics))
            below_mozc["sent-chat"]["top1"] = 79.0  # 1 pt below Mozc -> FAIL (0 slack)
            s_path.write_text(
                json.dumps(
                    {
                        "mozc-pc": base_metrics,
                        "mozc-touch": base_metrics,
                        "ja-core": below_mozc,
                    }
                ),
                encoding="utf-8",
            )
            self.assertFalse(score.bar(s_path, "ja-core", "mozc-pc"))

            # Against ref (same engine, previous model): 1 pt below passes (2.0 pt slack)
            s_path.write_text(
                json.dumps({"ref": base_metrics, "ja-core": below_mozc}),
                encoding="utf-8",
            )
            self.assertTrue(score.bar(s_path, "ja-core", "ref"))

            bad_ref = json.loads(json.dumps(base_metrics))
            bad_ref["sent-chat"]["top1"] = 75.0  # 5 pts below ref -> FAIL
            s_path.write_text(
                json.dumps({"ref": base_metrics, "ja-core": bad_ref}),
                encoding="utf-8",
            )
            self.assertFalse(score.bar(s_path, "ja-core", "ref"))

            # When mozc-pc omits next_ms (None), bar() must still gate ja-core next_ms against mozc-touch.
            pc_no_next = json.loads(json.dumps(base_metrics))
            pc_no_next["next_ms"] = None
            slow_next = json.loads(json.dumps(base_metrics))
            slow_next["next_ms"] = [1.0, 2.0]  # > 0.8 * 1.25 = 1.0 -> FAIL
            s_path.write_text(
                json.dumps(
                    {
                        "mozc-pc": pc_no_next,
                        "mozc-touch": base_metrics,
                        "ja-core": slow_next,
                    }
                ),
                encoding="utf-8",
            )
            self.assertFalse(score.bar(s_path, "ja-core", "mozc-pc"))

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

    def test_bar_rejects_empty_or_self_comparison(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            s_path = root / "summary.json"
            base = {
                "sent-chat": {
                    "items": 10,
                    "top1": 80.0,
                    "top3": 90.0,
                    "page1": 95.0,
                    "cer": 2.0,
                },
                "key_ms": [0.2, 0.5],
                "convert_ms": [0.4, 1.0],
                "next_ms": None,
                "rss_mb": 32,
            }
            # Empty ja-core must fail (missing sets & latencies)
            s_path.write_text(
                json.dumps({"mozc-pc": base, "ja-core": {}}), encoding="utf-8"
            )
            self.assertFalse(score.bar(s_path, "ja-core", "mozc-pc"))
            # Default cand (ja-core) missing must fail, never self-compare
            s_path.write_text(json.dumps({"mozc-pc": base}), encoding="utf-8")
            self.assertFalse(score.bar(s_path))
            # Explicit self-comparison must fail
            self.assertFalse(score.bar(s_path, "mozc-pc", "mozc-pc"))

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


if __name__ == "__main__":
    unittest.main()
