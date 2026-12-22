"""Tunes Chinese LM ranking weights on the dev sets only (make_sets.py --dev), never on the test sets.

Core mode (--core, #572 — simulates crates/sebtype-pinyin/src/chinese.rs's rank(), fix() and list()):
  python3 tools/chinese-lm/tune.py --core DEV_DIR DUMP_DIR... [options]

Each DUMP_DIR holds bench.sh --dev's core stack output with coreDump=1 (core.dev-*.tsv and
core.dev-*.tsv.dump, JSONL with conditional + plain scores, base-engine candidates,
alone/word/misread/edits/learned flags, and optional fix candidate). Before tuning, tune.py verifies exact
parity between its simulator at the shipped constants in crates/sebtype-pinyin/src/chinese.rs and the actual
core.dev-*.tsv harness output across all typed dev sets.

Legacy model-stack mode (simulates zhbench's model stack from model.dev-*.tsv.dump):
  python3 tools/chinese-lm/tune.py DEV_DIR DUMP_DIR...
"""

from __future__ import annotations

import argparse
import itertools
import json
import math
import re
import sys
from collections import defaultdict
from dataclasses import asdict, dataclass, replace
from pathlib import Path

CHINESE_RS = (
    Path(__file__).resolve().parents[2] / "crates/sebtype-pinyin/src/chinese.rs"
)
CHINESE_CPP = CHINESE_RS  # backward-compatible alias for callers/tests


@dataclass(frozen=True, slots=True)
class RimeCand:
    index: int
    text: str
    simplified: str
    whole: bool
    learned: bool
    sentence: bool
    scored: bool
    cond: float
    plain: float


@dataclass(frozen=True, slots=True)
class GenCand:
    index: int
    text: str
    simplified: str
    cond: float
    plain: float
    edits: int
    leaves_out: bool
    misread: bool


@dataclass(frozen=True, slots=True)
class FixCand:
    text: str
    simplified: str
    edits: int
    leaves_out: bool
    scored: bool
    cond: float
    plain: float


@dataclass(frozen=True, slots=True)
class CoreItem:
    item: int
    target: str
    ranked: bool
    alone: bool
    word: bool
    syllables: int
    letters: int
    page_size: int
    score_count: int
    beam: int
    max_gen_syllables: int
    traditional: bool
    rime: tuple[RimeCand, ...]
    generated: tuple[GenCand, ...]
    fix: FixCand | None
    actual_rank: int | None = None
    actual_top: str | None = None


@dataclass(frozen=True, slots=True)
class CoreParams:
    scored: int = 4
    rank_weight: float = 0.5
    own_rank: float = 4.0
    alone_rank_weight: float = 2.0
    alone_own_penalty: float = 3.0
    plain: int = 3
    plain_weight: float = 0.5
    own_plain_weight: float = 0.55
    typos: int = 2
    fix_lead: float = 0.5
    fix_floor: float = 4.0
    max_gen_syllables: int = 0
    demote_misread: bool = True

    def format_short(self) -> str:
        parts = [
            f"kScored={self.scored}",
            f"kRankWeight={self.rank_weight:g}",
            f"kOwnRank={self.own_rank:g}",
            f"kAloneRankWeight={self.alone_rank_weight:g}",
            f"kAloneOwnPenalty={self.alone_own_penalty:g}",
            f"kPlain={self.plain}",
            f"kPlainWeight={self.plain_weight:g}",
            f"kOwnPlainWeight={self.own_plain_weight:g}",
            f"kFixLead={self.fix_lead:g}",
            f"kFixFloor={self.fix_floor:g}",
        ]
        if self.max_gen_syllables:
            parts.append(f"maxGenSyllables={self.max_gen_syllables}")
        return " ".join(parts)


_REQUIRED_CONSTS = (
    ("SCORED", "kScored"),
    ("RANK_WEIGHT", "kRankWeight"),
    ("OWN_RANK", "kOwnRank"),
    ("ALONE_RANK_WEIGHT", "kAloneRankWeight"),
    ("ALONE_OWN_PENALTY", "kAloneOwnPenalty"),
    ("PLAIN_TOP", "kPlain"),
    ("PLAIN_WEIGHT", "kPlainWeight"),
    ("OWN_PLAIN_WEIGHT", "kOwnPlainWeight"),
    ("TYPOS", "kTypos"),
    ("FIX_FLOOR", "kFixFloor"),
)


def parse_shipped_params(src_path: Path = CHINESE_RS) -> CoreParams:
    """Reads the shipped ranking constants directly from crates/sebtype-pinyin/src/chinese.rs
    (also accepts legacy C++ chinese.cpp files for backward compatibility)."""
    if not src_path.exists():
        raise FileNotFoundError(f"Cannot read shipped constants: {src_path} not found")
    src = src_path.read_text(encoding="utf-8")
    vals: dict[str, float] = {}
    for line in src.splitlines():
        rm = re.match(
            r"\s*(?:pub\s+)?const\s+([A-Z][A-Z0-9_]*)\s*:\s*(?:i32|f32|usize)\s*=\s*([-+]?\d+(?:\.\d+)?)\s*;",
            line,
        )
        if rm:
            vals[rm.group(1)] = float(rm.group(2))
            continue
        m = re.match(r"\s*constexpr\s+(?:int|float|size_t)\s+(.+);", line)
        if not m:
            continue
        for assign in m.group(1).split(","):
            am = re.match(
                r"\s*(k[A-Za-z0-9_]+)\s*=\s*([-+]?\d+(?:\.\d+)?)[fFuU]?\s*$", assign
            )
            if am:
                vals[am.group(1)] = float(am.group(2))

    def get_const(rs_name: str, cpp_name: str) -> float | None:
        if rs_name in vals:
            return vals[rs_name]
        return vals.get(cpp_name)

    missing = [rs for rs, cpp in _REQUIRED_CONSTS if get_const(rs, cpp) is None]
    if missing:
        raise RuntimeError(
            f"Failed to parse ranking constants from {src_path}: missing {', '.join(missing)}"
        )
    fix_lead = get_const("FIX_LEAD", "kFixLead")
    return CoreParams(
        scored=int(get_const("SCORED", "kScored")),
        rank_weight=float(get_const("RANK_WEIGHT", "kRankWeight")),
        own_rank=float(get_const("OWN_RANK", "kOwnRank")),
        alone_rank_weight=float(get_const("ALONE_RANK_WEIGHT", "kAloneRankWeight")),
        alone_own_penalty=float(get_const("ALONE_OWN_PENALTY", "kAloneOwnPenalty")),
        plain=int(get_const("PLAIN_TOP", "kPlain")),
        plain_weight=float(get_const("PLAIN_WEIGHT", "kPlainWeight")),
        own_plain_weight=float(get_const("OWN_PLAIN_WEIGHT", "kOwnPlainWeight")),
        typos=int(get_const("TYPOS", "kTypos")),
        fix_lead=float(fix_lead) if fix_lead is not None else CoreParams().fix_lead,
        fix_floor=float(get_const("FIX_FLOOR", "kFixFloor")),
    )


def _as_float(v: object) -> float:
    return float(v)  # handles JSON numbers and "-inf" / "inf" / "nan"


MANIFEST_PATH = (
    Path(__file__).resolve().parents[2] / "android/test/chinese-lm/sets/manifest.tsv"
)


def _load_manifest_files() -> dict[str, str]:
    if not MANIFEST_PATH.is_file():
        return {}
    lines = MANIFEST_PATH.read_text(encoding="utf-8").splitlines()
    if not lines:
        return {}
    hdr = lines[0].split("\t")
    ni, fi = hdr.index("name"), hdr.index("file")
    out: dict[str, str] = {}
    for line in lines[1:]:
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) > max(ni, fi):
            out[parts[ni]] = parts[fi]
    return out


def resolve_dev_set_file(dev_path: Path, name: str) -> Path:
    """Resolve a dev run name (including manifest alias sets like dev-compounds-in-phrase-fz) to its TSV."""
    direct = dev_path / f"{name}.tsv"
    if direct.exists():
        return direct
    is_dev = name.startswith("dev-")
    base = name.removeprefix("dev-")
    mapped = _load_manifest_files().get(base)
    if mapped:
        candidate = dev_path / (f"dev-{mapped}" if is_dev else mapped)
        if candidate.exists():
            return candidate
    return direct


def load_core_dump(
    dev_dir: Path | str,
    dump_dir: Path | str,
    stack: str = "core",
    *,
    require_actual: bool = True,
) -> dict[str, list[CoreItem]]:
    """Loads core.*.tsv.dump JSONL files paired with dev TSV targets and actual harness outputs."""
    dev_path, dump_path = Path(dev_dir), Path(dump_dir)
    sets: dict[str, list[CoreItem]] = {}
    dump_files = sorted(dump_path.glob(f"{stack}.dev-*.tsv.dump"))
    if not dump_files:
        dump_files = sorted(dump_path.glob(f"{stack}.*.tsv.dump"))
    for f in dump_files:
        name = f.name[len(stack) + 1 : -len(".tsv.dump")]
        if name.startswith(("dev-next", "next-")):
            continue
        dev_file = resolve_dev_set_file(dev_path, name)
        if not dev_file.exists():
            raise FileNotFoundError(f"Missing dev set file {dev_file} for dump {f}")
        targets = [
            line.split("\t")[2]
            for line in dev_file.read_text(encoding="utf-8").splitlines()
            if len(line.split("\t")) >= 3
        ]
        tsv_file = dump_path / f"{stack}.{name}.tsv"
        actual_rows: list[tuple[int, str]] | None = None
        if tsv_file.exists():
            raw_rows = [
                line.split("\t")
                for line in tsv_file.read_text(encoding="utf-8").splitlines()
            ]
            if len(raw_rows) != len(targets):
                raise ValueError(
                    f"{tsv_file}: {len(raw_rows)} rows != {len(targets)} dev items"
                )
            actual_rows = [(int(r[0]), r[3] if len(r) > 3 else "") for r in raw_rows]
        elif require_actual:
            raise FileNotFoundError(
                f"Missing paired harness output {tsv_file} required for parity verification"
            )

        by_item: dict[int, dict] = {}
        for line in f.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            obj = json.loads(line)
            by_item[int(obj["item"])] = obj
        if len(by_item) != len(targets):
            raise ValueError(
                f"{f}: {len(by_item)} dumped items != {len(targets)} dev items"
            )

        items: list[CoreItem] = []
        for idx, target in enumerate(targets):
            obj = by_item[idx]
            rime = tuple(
                RimeCand(
                    index=int(r["index"]),
                    text=r["text"],
                    simplified=r.get("simplified", r["text"]),
                    whole=bool(r["whole"]),
                    learned=bool(r.get("learned", False)),
                    sentence=bool(r.get("sentence", False)),
                    scored=bool(r["scored"]),
                    cond=_as_float(r["cond"]) if r["scored"] else 0.0,
                    plain=_as_float(r["plain"]) if r["scored"] else 0.0,
                )
                for r in obj.get("rime", ())
            )
            generated = tuple(
                GenCand(
                    index=int(g["index"]),
                    text=g["text"],
                    simplified=g.get("simplified", g["text"]),
                    cond=_as_float(g["cond"]),
                    plain=_as_float(g["plain"]),
                    edits=int(g["edits"]),
                    leaves_out=bool(g.get("leaves_out", int(g["edits"]) > 2)),
                    misread=bool(g["misread"]),
                )
                for g in obj.get("generated", ())
            )
            fx_raw = obj.get("fix")
            fx = (
                FixCand(
                    text=fx_raw["text"],
                    simplified=fx_raw.get("simplified", fx_raw["text"]),
                    edits=int(fx_raw["edits"]),
                    leaves_out=bool(fx_raw.get("leaves_out", int(fx_raw["edits"]) > 2)),
                    scored=bool(fx_raw["scored"]),
                    cond=_as_float(fx_raw["cond"]) if fx_raw["scored"] else 0.0,
                    plain=_as_float(fx_raw["plain"]) if fx_raw["scored"] else 0.0,
                )
                if fx_raw is not None
                else None
            )
            actual_rank = actual_rows[idx][0] if actual_rows is not None else None
            actual_top = actual_rows[idx][1] if actual_rows is not None else None
            items.append(
                CoreItem(
                    item=idx,
                    target=target,
                    ranked=bool(obj["ranked"]),
                    alone=bool(obj["alone"]),
                    word=bool(obj["word"]),
                    syllables=int(obj["syllables"]),
                    letters=int(obj["letters"]),
                    page_size=int(obj["page_size"]),
                    score_count=int(obj.get("score_count", 4)),
                    beam=int(obj.get("beam", 3)),
                    max_gen_syllables=int(obj.get("max_gen_syllables", 0)),
                    traditional=bool(obj.get("traditional", False)),
                    rime=rime,
                    generated=generated,
                    fix=fx,
                    actual_rank=actual_rank,
                    actual_top=actual_top,
                )
            )
        sets[name] = items
    if not sets:
        raise FileNotFoundError(f"No {stack}.*.tsv.dump files found in {dump_path}")
    return sets


# Precomputed log1p(0..64) for fast simulation.
_LOG1P = tuple(math.log1p(float(i)) for i in range(65))
# Matches engines/sebtype-lm/zh_lm.cpp's TREE_MAX: texts that overflow the combined prefix tree score -inf.
_ZH_LM_TREE_MAX = 240


def _tree_fits(texts: list[str]) -> list[bool]:
    """Approximates zh_lm::Model::decodeExample()'s TREE_MAX=240 prefix-tree budget (1 piece per Han char).

    Note: this is an approximation for expanded batches (kScored > score_count or kPlain > 3) because
    zh_lm::Model::score() also adds previous-key mGuesses into the tree and splits OOV / non-Han characters
    into multi-byte UTF-8 tokens. Any winning kScored > score_count or kPlain > 3 setting should be confirmed
    with a dedicated zhbench coreDump=1 run at that batch size.
    """
    nodes: set[str] = set()
    fits: list[bool] = []
    for t in texts:
        if not t:
            fits.append(True)
            continue
        added = 0
        for n in range(1, len(t) + 1):
            if t[:n] not in nodes:
                added += 1
        if len(nodes) + added > _ZH_LM_TREE_MAX:
            fits.append(False)
            continue
        for n in range(1, len(t) + 1):
            nodes.add(t[:n])
        fits.append(True)
    return fits


def simulate_core(
    item: CoreItem, params: CoreParams, max_candidates: int = 13
) -> list[str]:
    """Exact Python replay of crates/sebtype-pinyin/src/chinese.rs's rank() + fix() + list(max_candidates)."""
    misread_after = 2 * item.page_size
    rime_limit = max(max_candidates, misread_after)
    rime_visible = item.rime[:rime_limit]

    if not item.ranked:
        return [r.text for r in rime_visible]

    # --- rank() ---
    rank_weight = params.alone_rank_weight if item.alone else params.rank_weight
    own_penalty = (
        params.alone_own_penalty
        if item.alone
        else params.rank_weight * math.log1p(params.own_rank)
    )

    # Each entry: [text, simplified, rime_index, misread, plain]
    ranked_items: list[list] = []
    scores: list[float] = []
    seen_simplified: set[str] = set()

    scored_limit = params.scored
    selected_rime = [
        r for r in item.rime if r.index < scored_limit and r.whole and r.scored
    ]
    # Extra dump candidates (> item.score_count) are scored in chunks of 4; enforce zh_lm's TREE_MAX=240
    # budget when simulating a larger batch than rank() captured.
    score_fits = (
        _tree_fits([r.simplified for r in selected_rime])
        if scored_limit > item.score_count and len(selected_rime) > 4
        else None
    )
    for idx_r, r in enumerate(selected_rime):
        ranked_items.append([r.text, r.simplified, r.index, False, r.plain])
        log_r = _LOG1P[r.index] if r.index < len(_LOG1P) else math.log1p(float(r.index))
        cond = r.cond if (score_fits is None or score_fits[idx_r]) else -math.inf
        scores.append(cond - rank_weight * log_r)
        seen_simplified.add(r.simplified)

    skip_gen = (
        params.max_gen_syllables > 0 and item.syllables > params.max_gen_syllables
    )
    if not skip_gen:
        typos = params.typos
        demote = params.demote_misread
        for g in item.generated:
            if g.simplified in seen_simplified or g.edits > typos:
                continue
            seen_simplified.add(g.simplified)
            ranked_items.append(
                [g.text, g.simplified, -1, g.misread if demote else False, g.plain]
            )
            scores.append(g.cond - own_penalty)

    n = len(ranked_items)
    order = list(range(n))
    order.sort(
        key=lambda idx: -scores[idx]
    )  # Timsort is stable (matches std::stable_sort)

    head = min(n, params.plain)
    if head > 0:
        pw = params.plain_weight
        opw = params.own_plain_weight
        plain_fits = (
            _tree_fits([ranked_items[order[j]][1] for j in range(head)])
            if head > 3
            else None
        )
        for j in range(head):
            idx = order[j]
            it = ranked_items[idx]
            pl = it[4] if (plain_fits is None or plain_fits[j]) else -math.inf
            scores[idx] += (opw if it[2] < 0 else pw) * pl
        top_slice = order[:head]
        top_slice.sort(key=lambda idx: -scores[idx])
        order[:head] = top_slice

    # std::ranges::stable_partition(order, !misread)
    non_misread = [idx for idx in order if not ranked_items[idx][3]]
    misread_ord = [idx for idx in order if ranked_items[idx][3]]
    order = non_misread + misread_ord

    model_items = [
        ranked_items[idx][:4] for idx in order
    ]  # [text, simplified, rime_idx, misread]
    first_score = scores[order[0]] if order else None

    # --- fix() ---
    fx = item.fix
    if (
        fx is not None
        and first_score is not None
        and fx.edits <= params.typos
        and fx.scored
    ):
        lp = (
            fx.cond
            - params.rank_weight * math.log1p(params.own_rank)
            + params.plain_weight * fx.plain
        )
        at: int | None = None
        if lp > first_score - params.fix_lead:
            at = 0
        elif lp > first_score - params.fix_floor:
            at = max(item.page_size, 1) - 1
        if at is not None:
            same_idx = None
            for k, it in enumerate(model_items):
                if it[1] == fx.simplified:
                    same_idx = k
                    break
            if same_idx is not None:
                if same_idx > at:
                    moved = model_items.pop(same_idx)
                    moved[3] = False  # Rime's reading
                    model_items.insert(min(at, len(model_items)), moved)
            else:
                model_items.insert(
                    min(at, len(model_items)), [fx.text, fx.simplified, -1, False]
                )

    # --- list(max_candidates) ---
    rime_texts = {r.text for r in rime_visible}
    out_items: list[list] = []
    misread_items: list[list] = []
    for it in model_items:
        if it[3] and it[0] not in rime_texts:
            misread_items.append(it)
        else:
            out_items.append(it)

    after = -1
    if misread_items:
        for i in range(min(len(rime_visible), misread_after)):
            if rime_visible[i].whole:
                after = i

    if after < 0 and misread_items:
        out_items.extend(misread_items)
        misread_items.clear()

    present_rime = {it[2] for it in out_items if it[2] >= 0}
    for i, r in enumerate(rime_visible):
        if i not in present_rime:
            same = None
            for it in out_items:
                if it[2] < 0 and it[0] == r.text:
                    same = it
                    break
            if same is not None:
                same[2] = i
                present_rime.add(i)
            else:
                out_items.append([r.text, r.simplified, i, False])
                present_rime.add(i)
        if i == after and misread_items:
            out_items.extend(misread_items)
            misread_items.clear()

    if rime_visible and rime_visible[0].learned:
        for k, it in enumerate(out_items):
            if it[2] == 0:
                if k > 0:
                    out_items.insert(0, out_items.pop(k))
                break

    return [it[0] for it in out_items]


def target_rank(cands: list[str], target: str) -> int:
    for i, c in enumerate(cands[:10]):
        if c == target:
            return i
    return -1


def verify_parity(
    sets: dict[str, list[CoreItem]], shipped: CoreParams
) -> tuple[int, int, int, int, list[tuple[str, int, str, str, int, int]]]:
    """Verifies simulate_core() at SHIPPED constants matches actual core.*.tsv outputs.

    Returns (total, top1_matches, top3_matches, rank_matches, mismatches) where mismatches holds
    (set_name, item_idx, sim_top, actual_top, sim_rank, actual_rank) for any differing item.
    """
    total = top1_ok = top3_ok = rank_ok = 0
    mismatches: list[tuple[str, int, str, str, int, int]] = []
    for name, items in sets.items():
        for it in items:
            if it.actual_rank is None or it.actual_top is None:
                continue
            total += 1
            p = replace(
                shipped,
                scored=it.score_count,
                max_gen_syllables=it.max_gen_syllables,
            )
            cands = simulate_core(it, p)
            sim_top = "|".join(cands[:3])
            sim_top1 = cands[0] if cands else ""
            act_cands = it.actual_top.split("|") if it.actual_top else []
            act_top1 = act_cands[0] if act_cands else ""
            act_top3 = "|".join(act_cands[:3])
            sim_rank = target_rank(cands, it.target)
            if sim_top1 == act_top1:
                top1_ok += 1
            if sim_top == act_top3:
                top3_ok += 1
            if sim_rank == it.actual_rank:
                rank_ok += 1
            if (
                sim_top1 != act_top1
                or sim_top != act_top3
                or sim_rank != it.actual_rank
            ):
                mismatches.append(
                    (name, it.item, sim_top, act_top3, sim_rank, it.actual_rank)
                )
    return total, top1_ok, top3_ok, rank_ok, mismatches


def evaluate_core(
    sets: dict[str, list[CoreItem]], params: CoreParams
) -> tuple[float, float, dict[str, dict[str, float]]]:
    """Evaluates PARAMS across all typed dev sets. Returns (mean_top1, mean_top3, per_set_metrics)."""
    per: dict[str, dict[str, float]] = {}
    for name, items in sets.items():
        n = len(items)
        t1 = t3 = p1 = short = 0
        is_long = name.removeprefix("dev-").startswith("long-")
        for it in items:
            cands = simulate_core(it, params)
            r = target_rank(cands, it.target)
            if r == 0:
                t1 += 1
            if 0 <= r < 3:
                t3 += 1
            if 0 <= r < 5:
                p1 += 1
            if is_long:
                top1 = cands[0] if cands else ""
                if len(top1) < len(it.target):
                    short += 1
        m = {
            "top1": 100.0 * t1 / n if n else 0.0,
            "top3": 100.0 * t3 / n if n else 0.0,
            "page1": 100.0 * p1 / n if n else 0.0,
        }
        if is_long:
            m["short"] = 100.0 * short / n if n else 0.0
        per[name] = m
    mean_top1 = sum(m["top1"] for m in per.values()) / len(per)
    mean_top3 = sum(m["top3"] for m in per.values()) / len(per)
    return mean_top1, mean_top3, per


def max_scored_in_dump(sets: dict[str, list[CoreItem]]) -> int:
    hi = 0
    for items in sets.values():
        for it in items:
            for r in it.rime:
                if r.scored and r.index + 1 > hi:
                    hi = r.index + 1
    return hi


def _fast_eval_subset(
    sets: dict[str, list[CoreItem]],
    base_counts: dict[str, tuple[int, int]],
    subset_by_set: dict[str, list[CoreItem]],
    params: CoreParams,
) -> tuple[float, float]:
    """Fast mean (top1, top3) when only SUBSET_BY_SET items can change from BASE_COUNTS."""
    t1_sum = 0.0
    t3_sum = 0.0
    for name, items in sets.items():
        n = len(items)
        b1, b3 = base_counts[name]
        for it in subset_by_set[name]:
            cands = simulate_core(it, params)
            r = target_rank(cands, it.target)
            if r == 0:
                b1 += 1
            if 0 <= r < 3:
                b3 += 1
        t1_sum += 100.0 * b1 / n
        t3_sum += 100.0 * b3 / n
    k = len(sets)
    return t1_sum / k, t3_sum / k


def _counts_excluding(
    sets: dict[str, list[CoreItem]],
    params: CoreParams,
    exclude_pred,
) -> tuple[dict[str, tuple[int, int]], dict[str, list[CoreItem]]]:
    base_counts: dict[str, tuple[int, int]] = {}
    subset: dict[str, list[CoreItem]] = {}
    for name, items in sets.items():
        b1 = b3 = 0
        sub: list[CoreItem] = []
        for it in items:
            if exclude_pred(it):
                sub.append(it)
            else:
                cands = simulate_core(it, params)
                r = target_rank(cands, it.target)
                if r == 0:
                    b1 += 1
                if 0 <= r < 3:
                    b3 += 1
        base_counts[name] = (b1, b3)
        subset[name] = sub
    return base_counts, subset


def _distance_to(p: CoreParams, ref: CoreParams) -> float:
    return (
        abs(p.scored - ref.scored)
        + abs(p.rank_weight - ref.rank_weight)
        + 0.25 * abs(p.own_rank - ref.own_rank)
        + abs(p.alone_rank_weight - ref.alone_rank_weight)
        + abs(p.alone_own_penalty - ref.alone_own_penalty)
        + abs(p.plain - ref.plain)
        + abs(p.plain_weight - ref.plain_weight)
        + abs(p.own_plain_weight - ref.own_plain_weight)
        + abs(p.fix_lead - ref.fix_lead)
    )


def _rank_key(
    mean_t1: float, mean_t3: float, p: CoreParams, ref: CoreParams
) -> tuple[float, float, float]:
    # Prefer higher mean_top1, break ties by mean_top3, then closeness to shipped constants.
    return (round(mean_t1, 6), round(mean_t3, 6), -_distance_to(p, ref))


def tune_core(
    sets: dict[str, list[CoreItem]],
    shipped: CoreParams,
    *,
    tune_scored: bool = False,
    tune_plain_n: bool = False,
    tune_fix: bool = False,
    max_bar_drop: float | None = None,
    max_short_increase: float | None = 0.5,
    min_top3_delta: float | None = 0.0,
    starts: list[CoreParams] | None = None,
) -> tuple[CoreParams, float, float, dict[str, dict[str, float]]]:
    """Multi-start block coordinate search over crates/sebtype-pinyin/src/chinese.rs's ranking weights on dev sets."""
    _, shipped_t3, shipped_per = evaluate_core(sets, shipped)
    max_dump_scored = max_scored_in_dump(sets)

    def passes_guard(p: CoreParams) -> bool:
        if (
            max_bar_drop is None
            and max_short_increase is None
            and min_top3_delta is None
        ):
            return True
        _, mean_t3, per = evaluate_core(sets, p)
        if min_top3_delta is not None and mean_t3 < shipped_t3 + min_top3_delta - 1e-9:
            return False
        for name, m in per.items():
            if max_bar_drop is not None:
                if m["top1"] < shipped_per[name]["top1"] - max_bar_drop - 1e-9:
                    return False
                if m["top3"] < shipped_per[name]["top3"] - max_bar_drop - 1e-9:
                    return False
            if (
                max_short_increase is not None
                and "short" in m
                and m["short"] > shipped_per[name]["short"] + max_short_increase + 1e-9
            ):
                return False
        return True

    def score_full(p: CoreParams) -> tuple[float, float]:
        t1, t3, _ = evaluate_core(sets, p)
        return t1, t3

    rank_weights = (0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0)
    own_ranks = (0.0, 0.5, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0)
    plain_weights = (0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.75, 0.9, 1.0, 1.25, 1.5)
    alone_rank_weights = (0.0, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0)
    alone_own_penalties = (0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0)
    fix_leads = (-1.0, -0.5, 0.0, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0)
    scored_grid = tuple(
        s for s in (1, 2, 3, 4, 6, 8, 10) if s <= max(max_dump_scored, shipped.scored)
    )
    plain_grid = (0, 1, 2, 3, 4, 5, 6)

    if starts is None:
        starts = [
            shipped,
            replace(
                shipped,
                rank_weight=0.75,
                own_rank=8.0,
                plain_weight=0.75,
                own_plain_weight=0.75,
                alone_rank_weight=1.0,
                alone_own_penalty=2.0,
            ),
            replace(
                shipped,
                rank_weight=1.0,
                own_rank=4.0,
                plain_weight=0.0,
                own_plain_weight=0.0,
                alone_rank_weight=1.0,
                alone_own_penalty=2.0,
            ),
        ]

    global_best_p = shipped
    global_best_key = _rank_key(*score_full(shipped), shipped, shipped)

    def run_from(start: CoreParams) -> CoreParams:
        cur = start
        cur_t1, cur_t3 = score_full(cur)
        # An infeasible restart must start at -inf so it can step into any feasible neighbor
        # rather than being trapped by a higher-scoring infeasible point.
        cur_key = (
            _rank_key(cur_t1, cur_t3, cur, shipped)
            if passes_guard(cur)
            else (-math.inf, -math.inf, -math.inf)
        )

        for _round in range(4):
            prev = cur

            # 1. Joint 2D sweep of (rank_weight, own_rank)
            # Only ranked items with (not alone) OR fix!=None depend on (rank_weight, own_rank).
            base_c, sub = _counts_excluding(
                sets, cur, lambda it: it.ranked and (not it.alone or it.fix is not None)
            )
            best_p, best_k = cur, cur_key
            for rw in rank_weights:
                or_candidates = (cur.own_rank,) if rw == 0.0 else own_ranks
                for own_r in or_candidates:
                    cand = replace(cur, rank_weight=rw, own_rank=own_r)
                    t1, t3 = _fast_eval_subset(sets, base_c, sub, cand)
                    k = _rank_key(t1, t3, cand, shipped)
                    if k > best_k and passes_guard(cand):
                        best_p, best_k = cand, k
            cur, cur_key = best_p, best_k

            # 2. Joint 2D sweep of (plain_weight, own_plain_weight) when plain > 0
            if cur.plain > 0:
                base_c, sub = _counts_excluding(sets, cur, lambda it: it.ranked)
                best_p, best_k = cur, cur_key
                for pw in plain_weights:
                    for opw in plain_weights:
                        cand = replace(cur, plain_weight=pw, own_plain_weight=opw)
                        t1, t3 = _fast_eval_subset(sets, base_c, sub, cand)
                        k = _rank_key(t1, t3, cand, shipped)
                        if k > best_k and passes_guard(cand):
                            best_p, best_k = cand, k
                cur, cur_key = best_p, best_k

            # 3. Joint 2D sweep of (alone_rank_weight, alone_own_penalty) on alone items only
            base_c, sub = _counts_excluding(
                sets, cur, lambda it: it.ranked and it.alone
            )
            if any(sub.values()):
                best_p, best_k = cur, cur_key
                for arw in alone_rank_weights:
                    for aop in alone_own_penalties:
                        cand = replace(
                            cur, alone_rank_weight=arw, alone_own_penalty=aop
                        )
                        t1, t3 = _fast_eval_subset(sets, base_c, sub, cand)
                        k = _rank_key(t1, t3, cand, shipped)
                        if k > best_k and passes_guard(cand):
                            best_p, best_k = cand, k
                cur, cur_key = best_p, best_k

            # 4. Optional fix_lead sweep (items with a valid fix candidate only)
            if tune_fix:
                base_c, sub = _counts_excluding(
                    sets,
                    cur,
                    lambda it: (
                        it.ranked
                        and it.fix is not None
                        and it.fix.scored
                        and it.fix.edits <= cur.typos
                    ),
                )
                if any(sub.values()):
                    best_p, best_k = cur, cur_key
                    for fl in fix_leads:
                        cand = replace(cur, fix_lead=fl)
                        t1, t3 = _fast_eval_subset(sets, base_c, sub, cand)
                        k = _rank_key(t1, t3, cand, shipped)
                        if k > best_k and passes_guard(cand):
                            best_p, best_k = cand, k
                    cur, cur_key = best_p, best_k

            # 5. Optional kScored sweep
            if tune_scored and len(scored_grid) > 1:
                base_c, sub = _counts_excluding(sets, cur, lambda it: it.ranked)
                best_p, best_k = cur, cur_key
                for sc in scored_grid:
                    cand = replace(cur, scored=sc)
                    t1, t3 = _fast_eval_subset(sets, base_c, sub, cand)
                    k = _rank_key(t1, t3, cand, shipped)
                    if k > best_k and passes_guard(cand):
                        best_p, best_k = cand, k
                cur, cur_key = best_p, best_k

            # 6. Optional kPlain sweep
            if tune_plain_n:
                base_c, sub = _counts_excluding(sets, cur, lambda it: it.ranked)
                best_p, best_k = cur, cur_key
                for pl in plain_grid:
                    cand = replace(cur, plain=pl)
                    t1, t3 = _fast_eval_subset(sets, base_c, sub, cand)
                    k = _rank_key(t1, t3, cand, shipped)
                    if k > best_k and passes_guard(cand):
                        best_p, best_k = cand, k
                cur, cur_key = best_p, best_k

            if cur == prev:
                break

        # Fine local refinement around the converged weights (0.05 / 0.1 / 0.25 steps).
        def fine_1d(
            field: str, deltas: tuple[float, ...], pred, lo: float = 0.0
        ) -> None:
            nonlocal cur, cur_key
            base_c, sub = _counts_excluding(sets, cur, pred)
            if not any(sub.values()):
                return
            center = getattr(cur, field)
            best_p, best_k = cur, cur_key
            for d in deltas:
                val = round(center + d, 4)
                if val < lo:
                    continue
                cand = replace(cur, **{field: val})
                t1, t3 = _fast_eval_subset(sets, base_c, sub, cand)
                k = _rank_key(t1, t3, cand, shipped)
                if k > best_k and passes_guard(cand):
                    best_p, best_k = cand, k
            cur, cur_key = best_p, best_k

        fine_1d(
            "rank_weight",
            (-0.1, -0.05, 0.05, 0.1),
            lambda it: it.ranked and (not it.alone or it.fix is not None),
        )
        if cur.rank_weight > 0:
            fine_1d(
                "own_rank",
                (-1.0, -0.5, 0.5, 1.0),
                lambda it: it.ranked and (not it.alone or it.fix is not None),
            )
        if cur.plain > 0:
            fine_1d("plain_weight", (-0.1, -0.05, 0.05, 0.1), lambda it: it.ranked)
            fine_1d("own_plain_weight", (-0.1, -0.05, 0.05, 0.1), lambda it: it.ranked)
        fine_1d(
            "alone_rank_weight",
            (-0.25, -0.1, 0.1, 0.25),
            lambda it: it.ranked and it.alone,
        )
        fine_1d(
            "alone_own_penalty",
            (-0.5, -0.25, 0.25, 0.5),
            lambda it: it.ranked and it.alone,
        )
        if tune_fix:
            fine_1d(
                "fix_lead",
                (-0.25, -0.1, 0.1, 0.25),
                lambda it: (
                    it.ranked
                    and it.fix is not None
                    and it.fix.scored
                    and it.fix.edits <= cur.typos
                ),
                lo=-2.0,
            )

        return cur

    for s in starts:
        cand = run_from(s)
        k = _rank_key(*score_full(cand), cand, shipped)
        if k > global_best_key and passes_guard(cand):
            global_best_p, global_best_key = cand, k

    t1, t3, per = evaluate_core(sets, global_best_p)
    return global_best_p, t1, t3, per


def _print_per_set(
    label: str,
    mean_t1: float,
    mean_t3: float,
    per: dict[str, dict[str, float]],
    ref_per: dict[str, dict[str, float]] | None = None,
) -> None:
    print(f"{label}: mean top-1 {mean_t1:.2f}%, mean top-3 {mean_t3:.2f}%")
    for name, m in per.items():
        short_s = f" short={m['short']:.1f}%" if "short" in m else ""
        if ref_per is not None:
            dt1 = m["top1"] - ref_per[name]["top1"]
            dt3 = m["top3"] - ref_per[name]["top3"]
            print(
                f"  {name:18s} top1={m['top1']:5.1f}% ({dt1:+5.1f})  "
                f"top3={m['top3']:5.1f}% ({dt3:+5.1f})  page1={m['page1']:5.1f}%{short_s}"
            )
        else:
            print(
                f"  {name:18s} top1={m['top1']:5.1f}%  top3={m['top3']:5.1f}%  "
                f"page1={m['page1']:5.1f}%{short_s}"
            )


def run_core_mode(args: argparse.Namespace) -> int:
    shipped = parse_shipped_params()
    print(f"Shipped constants ({CHINESE_CPP.name}): {shipped.format_short()}")
    summary_out: dict[str, object] = {"shipped": asdict(shipped), "dumps": {}}

    for dump_dir in args.dumps:
        sets = load_core_dump(args.dev, dump_dir, stack=args.stack)
        print(f"\n=== {dump_dir} ({len(sets)} typed dev sets) ===")

        # Data sanity summary: alone / fix / non-ranked counts per set.
        tot_items = sum(len(v) for v in sets.values())
        tot_ranked = sum(sum(1 for it in v if it.ranked) for v in sets.values())
        tot_alone = sum(
            sum(1 for it in v if it.ranked and it.alone) for v in sets.values()
        )
        tot_fix = sum(
            sum(1 for it in v if it.ranked and it.fix is not None and it.fix.scored)
            for v in sets.values()
        )
        print(
            f"Items: {tot_items} total, {tot_ranked} ranked, {tot_alone} alone "
            f"({100.0 * tot_alone / max(tot_ranked, 1):.1f}%), {tot_fix} with valid fix, "
            f"max scored Rime rank in dump: {max_scored_in_dump(sets)}"
        )

        # Mandatory parity check against actual core.*.tsv outputs for every dumped item.
        total, t1_ok, t3_ok, r_ok, mismatches = verify_parity(sets, shipped)
        if total != tot_items:
            print(
                f"ERROR: parity check incomplete ({total}/{tot_items} items had paired {args.stack}.*.tsv outputs)",
                file=sys.stderr,
            )
            return 1
        print(
            f"Parity vs {args.stack}.*.tsv: "
            f"top-1 {t1_ok}/{total} ({100.0 * t1_ok / total:.2f}%), "
            f"top-3 {t3_ok}/{total} ({100.0 * t3_ok / total:.2f}%), "
            f"rank {r_ok}/{total} ({100.0 * r_ok / total:.2f}%)"
        )
        if t1_ok != total or (args.strict_parity and (t3_ok != total or r_ok != total)):
            print(
                f"ERROR: parity check failed ({len(mismatches)} differing items); first 10:",
                file=sys.stderr,
            )
            for m in mismatches[:10]:
                print(
                    f"  {m[0]}[{m[1]}]: sim=({m[4]}, {m[2]}) vs actual=({m[5]}, {m[3]})",
                    file=sys.stderr,
                )
            return 1

        # Rime-only baseline (first base-engine candidate).
        rime_per = {
            n: 100.0
            * sum(bool(it.rime) and it.rime[0].text == it.target for it in items)
            / len(items)
            for n, items in sets.items()
        }
        print(
            f"Base engine order: mean top-1 {sum(rime_per.values()) / len(rime_per):.2f}%"
        )

        sh_t1, sh_t3, sh_per = evaluate_core(sets, shipped)
        _print_per_set("Shipped core weights", sh_t1, sh_t3, sh_per)

        dump_record: dict[str, object] = {
            "parity": {
                "total": total,
                "top1_matches": t1_ok,
                "top3_matches": t3_ok,
                "rank_matches": r_ok,
            },
            "shipped": {"mean_top1": sh_t1, "mean_top3": sh_t3, "per_set": sh_per},
        }

        if not args.verify_only:
            # 1. Same-latency weights (kScored & kPlain fixed at shipped values)
            same_p, same_t1, same_t3, same_per = tune_core(
                sets,
                shipped,
                tune_scored=False,
                tune_plain_n=False,
                tune_fix=args.tune_fix,
                max_bar_drop=args.bar_guard,
                max_short_increase=args.short_guard,
                min_top3_delta=args.min_top3_delta,
            )
            print(f"\nBest same-latency weights: {same_p.format_short()}")
            _print_per_set(
                f"Same-latency ({same_t1 - sh_t1:+.2f} top-1, {same_t3 - sh_t3:+.2f} top-3)",
                same_t1,
                same_t3,
                same_per,
                ref_per=sh_per,
            )
            dump_record["best_same_latency"] = {
                "params": asdict(same_p),
                "mean_top1": same_t1,
                "mean_top3": same_t3,
                "per_set": same_per,
            }

            if args.tune_all:
                all_p, all_t1, all_t3, all_per = tune_core(
                    sets,
                    shipped,
                    tune_scored=True,
                    tune_plain_n=True,
                    tune_fix=True,
                    max_bar_drop=args.bar_guard,
                    max_short_increase=args.short_guard,
                    min_top3_delta=args.min_top3_delta,
                )
                print(f"\nBest unconstrained weights: {all_p.format_short()}")
                _print_per_set(
                    f"Unconstrained ({all_t1 - sh_t1:+.2f} top-1, {all_t3 - sh_t3:+.2f} top-3)",
                    all_t1,
                    all_t3,
                    all_per,
                    ref_per=sh_per,
                )
                dump_record["best_unconstrained"] = {
                    "params": asdict(all_p),
                    "mean_top1": all_t1,
                    "mean_top3": all_t3,
                    "per_set": all_per,
                }

        summary_out["dumps"][str(dump_dir)] = dump_record

    if args.json:
        Path(args.json).write_text(
            json.dumps(summary_out, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )
    return 0


# --- Legacy model-stack mode (simulates zhbench's model stack from model.dev-*.tsv.dump) ---


def load(dev, dumps):
    sets = {}
    dev_path = Path(dev)
    for f in sorted(Path(dumps).glob("model.dev-*.tsv.dump")):
        name = f.name.split(".")[1]
        if name.startswith("dev-next"):
            continue
        dev_file = resolve_dev_set_file(dev_path, name)
        targets = [
            l.split("\t")[2]
            for l in dev_file.read_text(encoding="utf-8").splitlines()
            if len(l.split("\t")) >= 3
        ]
        pools = defaultdict(list)
        for line in f.read_text(encoding="utf-8").splitlines():
            item, rank, lp, text = line.split("\t", 3)
            pools[int(item)].append((int(rank), float(lp), text))
        sets[name] = [(t, pools[i]) for i, t in enumerate(targets)]
    return sets


def first(pool, rerank, weight, generated):
    """zhbench's first candidate: the first best of Rime's first RERANK, then the model's own not among them."""
    rime = [(lp - weight * math.log1p(r), t) for r, lp, t in pool if 0 <= r < rerank]
    if generated is not None:
        seen = {t for _, t in rime}
        rime += [
            (lp - weight * math.log1p(generated), t)
            for r, lp, t in pool
            if r < 0 and t not in seen
        ]
    return max(rime, key=lambda c: c[0], default=(0, None))[1]


def mean_top1(sets, *args):
    per = {
        n: sum(first(p, *args) == t for t, p in items) / len(items)
        for n, items in sets.items()
    }
    return sum(per.values()) / len(per), per


def run_legacy_mode(dev: str, dumps: list[str]) -> int:
    base = load(dev, dumps[0])
    rime = {
        n: sum(any(r == 0 and x == t for r, _, x in p) for t, p in items) / len(items)
        for n, items in base.items()
    }
    print(
        f"Rime's order: mean top-1 {100 * sum(rime.values()) / len(rime):.1f} "
        + " ".join(f"{n} {100 * v:.1f}" for n, v in rime.items())
    )
    for d in dumps:
        sets = load(dev, d)
        grid = itertools.product(
            [1, 2, 3, 4, 6, 8, 10],
            [0, 0.5, 1, 1.5, 2, 3, 4, 6, 8],
            [0, 2, 4, 8, 12, 16],
        )
        best = max(grid, key=lambda g: mean_top1(sets, *g)[0])
        m, per = mean_top1(sets, *best)
        print(
            f"{d}: rerank={best[0]} rankWeight={best[1]} generatedRank={best[2]}: mean top-1 {100 * m:.1f} "
            + " ".join(f"{n} {100 * v:.1f}" for n, v in per.items())
        )
    no_gen = max(
        itertools.product(
            [1, 2, 3, 4, 6, 8, 10], [0, 0.5, 1, 1.5, 2, 3, 4, 6, 8], [None]
        ),
        key=lambda g: mean_top1(base, *g)[0],
    )
    m, per = mean_top1(base, *no_gen)
    print(
        f"best without the model's own: rerank={no_gen[0]} rankWeight={no_gen[1]}: mean top-1 {100 * m:.1f} "
        + " ".join(f"{n} {100 * v:.1f}" for n, v in per.items())
    )
    return 0


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Tune Chinese LM ranking weights on dev sets (crates/sebtype-pinyin/src/chinese.rs or legacy zhbench model stack)."
    )
    p.add_argument(
        "--core",
        action="store_true",
        help="Simulate and tune crates/sebtype-pinyin/src/chinese.rs's rank()/fix()/list() from core.*.tsv.dump files.",
    )
    p.add_argument(
        "--stack",
        default="core",
        help="Dump file stack prefix in --core mode (default: core).",
    )
    p.add_argument(
        "--verify-only",
        action="store_true",
        help="Only run parity verification and baseline evaluation (skip weight search).",
    )
    p.add_argument(
        "--strict-parity",
        action="store_true",
        help="Fail parity check on any top-3 or target-rank mismatch as well as top-1.",
    )
    p.add_argument(
        "--tune-fix",
        action="store_true",
        help="Also tune kFixLead in the same-latency search.",
    )
    p.add_argument(
        "--tune-all",
        action="store_true",
        help="Also run an unconstrained search varying kScored, kPlain, and kFixLead.",
    )
    p.add_argument(
        "--bar-guard",
        type=float,
        default=None,
        help="Reject candidate weight vectors that drop any dev set's top-1 or top-3 by more than N points vs shipped.",
    )
    p.add_argument(
        "--short-guard",
        type=float,
        default=0.5,
        help="Reject candidate weight vectors that increase any dev-long-* set's short %% by more than N points vs shipped (default: 0.5).",
    )
    p.add_argument(
        "--min-top3-delta",
        type=float,
        default=0.0,
        help="Require mean top-3 delta vs shipped to be at least N points (default: 0.0, never trade away mean top-3).",
    )
    p.add_argument("--json", help="Write structured results JSON to this path.")
    p.add_argument("dev", help="Dev sets directory (make_sets.py --dev).")
    p.add_argument(
        "dumps", nargs="+", help="One or more bench.sh --dev output directories."
    )
    return p


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    use_core = args.core
    if not use_core:
        first_dir = Path(args.dumps[0])
        has_model = any(first_dir.glob("model.dev-*.tsv.dump"))
        has_core = any(first_dir.glob(f"{args.stack}.dev-*.tsv.dump")) or any(
            first_dir.glob(f"{args.stack}.*.tsv.dump")
        )
        if has_core and not has_model:
            use_core = True
    if use_core:
        return run_core_mode(args)
    return run_legacy_mode(args.dev, args.dumps)


if __name__ == "__main__":
    sys.exit(main())
