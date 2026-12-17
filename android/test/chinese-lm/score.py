"""Scores the Chinese harness's 4-tier results (#259, 4-tier overhaul).

score.py OUT_DIR [SETS_DIR]      summary.json of one run (bench.sh's STACK.SET.tsv and .keys files; the sets
                                 in SETS_DIR, default sets/: a dev run's are in its dev folder)
score.py --compare RUN1 RUN2     exit 1 unless every item's results are equal and per-key p50 and p95 within 25 %
score.py --table RUN1 RUN2       the report's 4-tier markdown table: run 1, with run 2's latency in brackets
score.py --profile OUT_DIR       where a key's time goes, per stack (zhbench's profile=1 .prof files)
score.py --bar SUMMARY [STACK [BASE]]
                                 exit 1 unless STACK (default core, plus pinyin-core when present) passes the
                                 quality bar against BASE (default ref for core, core/ref for pinyin-core; #557, #564)
"""

import difflib
import json
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
SETS = HERE / "sets"
MANIFEST = SETS / "manifest.tsv"
ZH_DICT = REPO / "data/chinese/zh.dict"

STACKS = {
    "rime": "Legacy: Rime, rime-ice + 白霜 + octagram",
    "pinyin": "SebType's PinyinEngine alone (zh.dict, #564)",
    "model": "PinyinEngine, re-ranked by SebType's Chinese model",
    "gen": "… and the model's own candidates",
    "core": "SebType's 中文: the model around PinyinEngine in core/ (#264, #564)",
    "ref": "… with the reference model (the default branch's)",
    "pinyin-core": "SebType's 中文: the model around PinyinEngine in core/ (#564)",
}

BAR_TIME = 1.25


def pct(n, d):
    return round(100 * n / d, 1) if d else 0.0


def load_manifest():
    if not MANIFEST.is_file():
        return [], {}
    lines = MANIFEST.read_text(encoding="utf-8").splitlines()
    hdr = lines[0].split("\t")
    rows = []
    by_name = {}
    for line in lines[1:]:
        if not line.strip() or line.startswith("#"):
            continue
        d = dict(zip(hdr, line.split("\t")))
        d["tier"] = int(d["tier"])
        d["fuzzyMask"] = int(d["fuzzyMask"])
        d["touch"] = int(d["touch"])
        d["nineKey"] = int(d["nineKey"])
        d["session"] = int(d["session"])
        d["bar_tol"] = float(d["bar_tol"])
        rows.append(d)
        by_name[d["name"]] = d
    return rows, by_name


def load_zh_dict(path=ZH_DICT):
    """Load char readings and 2..4-char word unigrams directly from SBZH zh.dict (stdlib only)."""
    if not path.is_file():
        return None, None
    data = path.read_bytes()
    if len(data) < 24 or data[:4] != b"SBZH":
        return None, None
    _, _, _, _, _, nsec = struct.unpack_from("<4sIIIII", data, 0)
    secs = {}
    for i in range(nsec):
        tag, off, sz, cnt = struct.unpack_from("<4sIII", data, 24 + i * 16)
        secs[tag.decode("ascii")] = (off, sz, cnt)
    if "SYLB" not in secs or "CHAR" not in secs or "WORD" not in secs:
        return None, None
    soff, _, scnt = secs["SYLB"]
    syls = []
    for i in range(scnt):
        raw, slen = struct.unpack_from("<8sB", data, soff + i * 12)
        syls.append(raw[:slen].decode("ascii"))
    coff, _, _ = secs["CHAR"]
    char_cnt, read_cnt, _, _ = struct.unpack_from("<IIII", data, coff)
    cps = struct.unpack_from(f"<{char_cnt}I", data, coff + 16)
    roffs = struct.unpack_from(f"<{char_cnt + 1}I", data, coff + 16 + char_cnt * 4)
    rsyls = struct.unpack_from(
        f"<{read_cnt}H", data, coff + 16 + char_cnt * 4 + (char_cnt + 1) * 4
    )
    chars = [chr(c) for c in cps]
    char_reads = {
        chars[i]: {syls[rsyls[j]] for j in range(roffs[i], roffs[i + 1])}
        for i in range(char_cnt)
    }
    woff, _, _ = secs["WORD"]
    word_cnt, total_chars, _, _ = struct.unpack_from("<IIII", data, woff)
    meta_off = woff + 16
    ch_off = meta_off + word_cnt * 8
    ch_ids = struct.unpack_from(f"<{total_chars}H", data, ch_off)
    words = {}
    for i in range(word_cnt):
        co, cl, q8 = struct.unpack_from("<IHh", data, meta_off + i * 8)
        if 2 <= cl <= 4:
            w = "".join(chars[ch_ids[co + j]] for j in range(cl))
            u = q8 / 256.0
            if w not in words or u > words[w]:
                words[w] = u
    return char_reads, words


def min_compound_u(seg_words, dict_words):
    """Lowest zh.dict unigram among actual segmented multi-char words (never cross-word substrings)."""
    if not dict_words or not seg_words:
        return None
    best = None
    for w in seg_words:
        if len(w) >= 2:
            u = dict_words.get(w)
            if u is not None and (best is None or u < best):
                best = u
    return best


def can_spell_exact(text, keys, char_reads):
    """True iff TEXT can be spelled exactly by KEYS using zh.dict char readings (zero fuzzy/edits)."""
    if not text or not keys or not char_reads:
        return True
    n = len(text)
    memo = {}

    def dfs(ci, ki):
        if ci == n:
            return ki == len(keys)
        st = (ci, ki)
        if st in memo:
            return memo[st]
        allowed = char_reads.get(text[ci])
        if not allowed:
            memo[st] = False
            return False
        for rd in allowed:
            if keys.startswith(rd, ki) and dfs(ci + 1, ki + len(rd)):
                memo[st] = True
                return True
            if rd == "lve" and keys.startswith("lue", ki) and dfs(ci + 1, ki + 3):
                memo[st] = True
                return True
            if rd == "nve" and keys.startswith("nue", ki) and dfs(ci + 1, ki + 3):
                memo[st] = True
                return True
        memo[st] = False
        return False

    return dfs(0, 0)


def words_right(target, words, top1):
    """The target's words that the first candidate has, aligned by difflib."""
    matched = set()
    for b in difflib.SequenceMatcher(
        None, target, top1, autojunk=False
    ).get_matching_blocks():
        matched.update(range(b.a, b.a + b.size))
    right, at = 0, 0
    for w in words:
        right += all(i in matched for i in range(at, at + len(w)))
        at += len(w)
    return right


def percentile(xs, p):
    return (
        round(sorted(xs)[min(len(xs) - 1, int(len(xs) * p))] / 1000, 2) if xs else 0.0
    )


def parse_session_note(note):
    res = {"s": "", "action": "verify", "send": True, "no_hijack": []}
    for tok in note.split(";"):
        if tok.startswith("s="):
            res["s"] = tok[2:]
        elif tok.startswith("send="):
            res["send"] = tok[5:] != "0"
        elif tok.startswith("action="):
            res["action"] = tok[7:]
        elif tok.startswith("no_hijack="):
            res["no_hijack"] = [x for x in tok[10:].split(",") if x]
    return res


def resolve_set_path(sets_dir, name, manifest_by_name):
    is_dev = name.startswith("dev-")
    base = name.removeprefix("dev-")
    entry = manifest_by_name.get(base)
    if entry:
        fname = f"dev-{entry['file']}" if is_dev else entry["file"]
        p = sets_dir / fname
        if p.is_file():
            return p, entry
    return sets_dir / f"{name}.tsv", entry


def summarise(out, sets=SETS):
    out, sets = Path(out), Path(sets)
    _, by_name = load_manifest()
    char_reads, dict_words = load_zh_dict()
    summary = {}
    for stack in STACKS:
        files = sorted(out.glob(f"{stack}.*.tsv"))
        if not files:
            continue
        s = summary[stack] = {}
        keys_t, nxt_t, rss = [], [], 0
        for f in files:
            name = f.stem.split(".", 1)[1]
            kind = name.removeprefix("dev-")
            set_path, entry = resolve_set_path(sets, name, by_name)
            role = entry["role"] if entry else ""
            fuzzy_mask = entry["fuzzyMask"] if entry else 0
            nine_key = entry["nineKey"] if entry else 0
            is_session = (
                (entry["session"] == 1)
                if entry
                else (kind in ("user-learn", "ctx-multiturn"))
            )
            is_multiturn = role == "multiturn" or kind == "ctx-multiturn"

            items = [
                l.split("\t")
                for l in set_path.read_text(encoding="utf-8").splitlines()
                if l.strip()
            ]
            rows = [
                l.split("\t")
                for l in f.read_text(encoding="utf-8").splitlines()
                if l.strip()
            ]
            assert len(rows) == len(items), f"{f}: {len(rows)} of {len(items)} items"
            ranks = [int(r[0]) for r in rows]
            n = len(ranks)

            if is_multiturn:
                turn_ranks, ent_ranks = [], []
                cold_rank = {}
                ent_rank = {}
                ent_cold_ranks = []
                ent_learned_ok = ent_cold_non1_n = 0
                fg_ok = fg_n = 0
                fg_changed_n = fg_reverted_ok = 0
                setup_fail_sessions = set()
                for it, r in zip(items, rows):
                    sn = parse_session_note(it[3] if len(it) > 3 else "")
                    act = sn["action"]
                    sid = sn["s"]
                    rank = int(r[0])
                    if rank == -2:
                        setup_fail_sessions.add(
                            sid or f"row_{len(setup_fail_sessions)}"
                        )
                        continue
                    if act == "turn_commit" and not sn["send"]:
                        cold_rank[sid] = rank
                    elif act == "verify_turn":
                        turn_ranks.append(rank)
                    elif act == "verify_entity":
                        ent_ranks.append(rank)
                        ent_rank[sid] = rank
                        if sid in cold_rank:
                            cr = cold_rank[sid]
                            ent_cold_ranks.append(cr)
                            if cr != 0:
                                ent_cold_non1_n += 1
                                ent_learned_ok += int(rank == 0)
                    elif act == "forget":
                        fg_n += 1
                        if sid in cold_rank:
                            cr = cold_rank[sid]
                            reverted = rank == cr
                            fg_ok += int(reverted)
                            if cr != 0 and ent_rank.get(sid) == 0:
                                fg_changed_n += 1
                                fg_reverted_ok += int(reverted)
                        else:
                            fg_ok += int(rank != 0)
                verify_ranks = turn_ranks + ent_ranks
                vn = len(verify_ranks)
                m = {
                    "items": n,
                    "verify_items": vn,
                    "top1": pct(sum(r == 0 for r in verify_ranks), vn),
                    "top3": pct(sum(0 <= r < 3 for r in verify_ranks), vn),
                    "page1": pct(sum(0 <= r < 5 for r in verify_ranks), vn),
                    "multiturn_metrics": {
                        "setup_failures": len(setup_fail_sessions),
                        "turn_n": len(turn_ranks),
                        "turn_top1": pct(
                            sum(r == 0 for r in turn_ranks), len(turn_ranks)
                        ),
                        "turn_top3": pct(
                            sum(0 <= r < 3 for r in turn_ranks), len(turn_ranks)
                        ),
                        "entity_n": len(ent_ranks),
                        "entity_top1": pct(
                            sum(r == 0 for r in ent_ranks), len(ent_ranks)
                        ),
                        "entity_top3": pct(
                            sum(0 <= r < 3 for r in ent_ranks), len(ent_ranks)
                        ),
                        "entity_cold_top1": pct(
                            sum(r == 0 for r in ent_cold_ranks), len(ent_cold_ranks)
                        ),
                        "entity_cold_non1_n": ent_cold_non1_n,
                        "entity_learned_top1": pct(ent_learned_ok, ent_cold_non1_n),
                        "forget_n": fg_n,
                        "forget_clean": pct(fg_ok, fg_n),
                        "forget_changed_on_learn_n": fg_changed_n,
                        "forget_reverted_pct": pct(fg_reverted_ok, fg_changed_n),
                    },
                }
            elif is_session:
                # Session-aware scoring for user-learn: only count recall on items whose commit started non-#1
                rec_ok = rec_n = pre_non1_n = ap_ok = ap_n = tl_ok = tl_n = (
                    tl_pre_non1
                ) = fg_ok = fg_n = 0
                verify_ranks = []
                last_commit_rank = {}
                for it, r in zip(items, rows):
                    sn = parse_session_note(it[3] if len(it) > 3 else "")
                    act = sn["action"]
                    sid = sn["s"]
                    rank = int(r[0])
                    cands = r[3].split("|") if len(r) > 3 and r[3] else []
                    if act in ("commit", "commit_top1"):
                        last_commit_rank[sid] = rank
                    elif act == "verify_recall":
                        rec_n += 1
                        pre_r = last_commit_rank.get(sid, -1)
                        if pre_r != 0:
                            pre_non1_n += 1
                            rec_ok += int(rank == 0)
                        verify_ranks.append(rank)
                    elif act == "verify_typo_learn":
                        tl_n += 1
                        pre_r = last_commit_rank.get(sid, -1)
                        if pre_r != 0:
                            tl_pre_non1 += 1
                        tl_ok += int(rank == 0)
                        verify_ranks.append(rank)
                    elif act == "verify_antipoison":
                        ap_n += 1
                        bad = any(b in cands[:5] for b in sn["no_hijack"])
                        ap_ok += int(not bad)
                        verify_ranks.append(rank)
                    elif act == "forget":
                        fg_n += 1
                        if sid in last_commit_rank:
                            # Match ctx-multiturn: already rank 0 cold staying rank 0 after forget is not a failure.
                            fg_ok += int(rank == last_commit_rank[sid])
                        else:
                            # Forgotten OOV custom word must no longer be rank 0
                            fg_ok += int(rank != 0)
                vn = len(verify_ranks)
                m = {
                    "items": n,
                    "verify_items": vn,
                    "top1": pct(sum(r == 0 for r in verify_ranks), vn),
                    "top3": pct(sum(0 <= r < 3 for r in verify_ranks), vn),
                    "page1": pct(sum(0 <= r < 5 for r in verify_ranks), vn),
                    "session_metrics": {
                        "recall_n": rec_n,
                        "recall_pre_non1_n": pre_non1_n,
                        "recall_top1": pct(rec_ok, pre_non1_n),
                        "antipoison_n": ap_n,
                        "antipoison_clean": pct(ap_ok, ap_n),
                        "typo_learn_n": tl_n,
                        "typo_learn_pre_non1_n": tl_pre_non1,
                        "typo_learn_top1": pct(tl_ok, tl_n),
                        "forget_n": fg_n,
                        "forget_clean": pct(fg_ok, fg_n),
                    },
                }
            else:
                m = {
                    "items": n,
                    "top1": pct(sum(r == 0 for r in ranks), n),
                    "top3": pct(sum(0 <= r < 3 for r in ranks), n),
                    "page1": pct(sum(0 <= r < 5 for r in ranks), n),
                }
                is_next = role == "next" or kind.startswith("next-")
                if not is_next:
                    # Page-1 hygiene metrics & candidate-tag breakdown across all typed sets
                    short = wrong_len = clone_n = clone_bad = miss3_n = prefix_ok = 0
                    hijack_n = hijack_bad = partial_p1_miss = 0
                    top1_tags = {}
                    hijack_tags = {}
                    has_any_tags = False
                    check_exact_hijack = (
                        fuzzy_mask == 0
                        and nine_key == 0
                        and role in ("chat", "sent", "compounds", "spoken", "three_syl")
                    )
                    for it, r in zip(items, rows):
                        tgt = it[2]
                        cands = r[3].split("|") if len(r) > 3 and r[3] else []
                        tags = r[4].split("|") if len(r) > 4 and r[4] else []
                        if tags:
                            has_any_tags = True
                        top1 = cands[0] if cands else ""
                        t0 = tags[0] if tags else "W"
                        top1_tags[t0] = top1_tags.get(t0, 0) + 1
                        if len(top1) < len(tgt):
                            short += 1
                        if len(top1) != len(tgt):
                            wrong_len += 1
                        if len(tgt) >= 3:
                            clone_n += 1
                            top3 = cands[:3]
                            # >=2 of top-3 share the same wrong 2-char prefix
                            p2 = [
                                c[:2] for c in top3 if len(c) >= 2 and c[:2] != tgt[:2]
                            ]
                            if len(p2) != len(set(p2)):
                                clone_bad += 1
                            if int(r[0]) != 0:
                                miss3_n += 1
                                if any(c.startswith(tgt[:2]) for c in cands[:5]):
                                    prefix_ok += 1
                                if any("P" in tg for tg in tags[:5]):
                                    partial_p1_miss += 1
                        if role == "exact_protect":
                            note = it[3] if len(it) > 3 else ""
                            if note.startswith("no_hijack="):
                                hijack_n += 1
                                bads = note.split("=", 1)[1].split(",")
                                for idx_c, c_txt in enumerate(cands[:5]):
                                    if c_txt in bads:
                                        hijack_bad += 1
                                        ht = tags[idx_c] if idx_c < len(tags) else "W"
                                        hijack_tags[ht] = hijack_tags.get(ht, 0) + 1
                                        break
                        elif check_exact_hijack and char_reads and top1:
                            if len(top1) == len(tgt):
                                hijack_n += 1
                                if not can_spell_exact(top1, it[1], char_reads):
                                    hijack_bad += 1
                                    hijack_tags[t0] = hijack_tags.get(t0, 0) + 1
                    m["wrong_len"] = pct(wrong_len, n)
                    m["short"] = pct(short, n)
                    if has_any_tags and top1_tags:
                        m["top1_tags"] = {
                            k: pct(v, n) for k, v in sorted(top1_tags.items())
                        }
                    if clone_n:
                        m["clone_clutter"] = pct(clone_bad, clone_n)
                    if miss3_n:
                        m["prefix_reach"] = pct(prefix_ok, miss3_n)
                        if has_any_tags:
                            m["miss_partial_p1"] = pct(partial_p1_miss, miss3_n)
                    if hijack_n:
                        m["hijack_rate"] = pct(hijack_bad, hijack_n)
                        if has_any_tags and hijack_tags:
                            m["hijack_tags"] = dict(sorted(hijack_tags.items()))

                # Word accuracy on clause sets
                if (
                    kind.startswith(("sent-", "long-", "chat-daily"))
                    and "typo" not in kind
                ):
                    total = right = 0
                    for it, r in zip(items, rows):
                        top1 = r[3].split("|")[0] if len(r) > 3 and r[3] else ""
                        words = it[3].split(" ") if len(it) > 3 and it[3] else [it[2]]
                        total += len(words)
                        right += words_right(it[2], words, top1)
                    if total:
                        m["words"] = pct(right, total)

                # Sub-kind breakdown on typo, abbr, chat-spoken, three-syl, ninekey-chat
                if role in (
                    "typo",
                    "abbr",
                    "spoken",
                    "three_syl",
                    "ninekey",
                ) or kind in (
                    "typo",
                    "abbr-chat",
                    "abbr-news",
                    "chat-spoken",
                    "three-syl",
                    "ninekey-chat",
                ):
                    kinds = {}
                    for it, r in zip(items, ranks):
                        raw_k = it[3] if len(it) > 3 and it[3] else "other"
                        k = "two" if "+" in raw_k else raw_k.split(" ")[0]
                        kinds.setdefault(k, []).append(r == 0)
                    if len(kinds) > 1:
                        m["top1_by_kind"] = {
                            k: pct(sum(v), len(v)) for k, v in sorted(kinds.items())
                        }

                # Frequency-stratified & length-stratified slices on core chat/compound sets
                if dict_words and kind in (
                    "chat-daily",
                    "sent-chat",
                    "compounds-in-phrase",
                    "compounds-in-phrase-fz",
                    "fuzzy-on-exact",
                    "fuzzy-on-exact-all",
                ):
                    freq_b = {
                        "top5k": [],
                        "mid": [],
                        "tail13": [],
                        "tail15": [],
                        "none": [],
                    }
                    len_b = {"2-4": [], "5-8": [], "9+": []}
                    for it, r in zip(items, ranks):
                        tgt = it[2]
                        note_words = (
                            it[3].split(" ") if len(it) > 3 and it[3] else [tgt]
                        )
                        u = min_compound_u(note_words, dict_words)
                        if u is None:
                            freq_b["none"].append(r)
                        elif u >= -10.95:
                            freq_b["top5k"].append(r)
                        elif u >= -13.0:
                            freq_b["mid"].append(r)
                        else:
                            freq_b["tail13"].append(r)
                            if u < -15.0:
                                freq_b["tail15"].append(r)
                        L = len(tgt)
                        if L <= 4:
                            len_b["2-4"].append(r)
                        elif L <= 8:
                            len_b["5-8"].append(r)
                        else:
                            len_b["9+"].append(r)
                    m["by_freq"] = {
                        k: {
                            "n": len(v),
                            "top1": pct(sum(x == 0 for x in v), len(v)),
                            "top3": pct(sum(0 <= x < 3 for x in v), len(v)),
                        }
                        for k, v in freq_b.items()
                        if v
                    }
                    m["by_len"] = {
                        k: {
                            "n": len(v),
                            "top1": pct(sum(x == 0 for x in v), len(v)),
                            "top3": pct(sum(0 <= x < 3 for x in v), len(v)),
                        }
                        for k, v in len_b.items()
                        if v
                    }

                # Context-length bin breakdown for ctx-long
                if role == "ctx_long" or kind == "ctx-long":
                    ctx_b: dict[str, list[int]] = {}
                    for it, r in zip(items, ranks):
                        note = it[3] if len(it) > 3 else ""
                        bname = "other"
                        for tok in note.split(";"):
                            if tok.startswith("bin="):
                                bname = tok[4:]
                                break
                        ctx_b.setdefault(bname, []).append(r)
                    if ctx_b:
                        m["by_ctx_bin"] = {
                            k: {
                                "n": len(v),
                                "top1": pct(sum(x == 0 for x in v), len(v)),
                                "top3": pct(sum(0 <= x < 3 for x in v), len(v)),
                                "page1": pct(sum(0 <= x < 5 for x in v), len(v)),
                            }
                            for k, v in sorted(ctx_b.items())
                        }

                # Per-tag breakdown for ctx-disambig (homophone vs abbr)
                if role == "ctx_disambig" or kind == "ctx-disambig":
                    tag_b: dict[str, list[int]] = {}
                    for it, r in zip(items, ranks):
                        note = it[3] if len(it) > 3 else ""
                        tname = "other"
                        for tok in note.split(";"):
                            if tok.startswith("tag="):
                                tname = tok[4:]
                                break
                        tag_b.setdefault(tname, []).append(r)
                    if tag_b:
                        m["by_tag"] = {
                            k: {
                                "n": len(v),
                                "top1": pct(sum(x == 0 for x in v), len(v)),
                                "top3": pct(sum(0 <= x < 3 for x in v), len(v)),
                                "page1": pct(sum(0 <= x < 5 for x in v), len(v)),
                            }
                            for k, v in sorted(tag_b.items())
                        }

            times = [l for l in (out / f"{f.name}.keys").read_text().splitlines()]
            rss = max(rss, int(times[-1].split()[1]))
            set_times = [float(t) for t in times[:-1]]
            is_next = role == "next" or kind.startswith("next-")
            if kind in ("ctx-disambig", "ctx-next-multiturn"):
                # Keep per-set latency inside the new set's summary dict without perturbing
                # archived top-level key_ms/next_ms populations.
                m["next_ms" if is_next else "key_ms"] = [
                    percentile(set_times, 0.5),
                    percentile(set_times, 0.95),
                ]
            else:
                (nxt_t if is_next else keys_t).extend(set_times)
            s[name] = m
        s["key_ms"] = [percentile(keys_t, 0.5), percentile(keys_t, 0.95)]
        s["next_ms"] = [percentile(nxt_t, 0.5), percentile(nxt_t, 0.95)]
        s["rss_mb"] = round(rss / 1024)
    return summary


def compare(a, b):
    """Every item's rank, top-5 candidates, and tags must match, and per-key p50 and p95 within 25 %."""
    da, db = Path(a).parent, Path(b).parent
    sa, sb = json.loads(Path(a).read_text()), json.loads(Path(b).read_text())
    for d, s in ((da, sa), (db, sb)):
        for st, m in s.items():
            for name, v in m.items():
                f = d / f"{st}.{name}.tsv"
                if isinstance(v, dict) and (
                    not f.exists()
                    or len(f.read_text(encoding="utf-8").splitlines()) != v["items"]
                ):
                    print(f"{f}: missing or not {v['items']} items")
                    return 1
    fa = sorted(f.name for f in da.glob("*.*.tsv"))
    if not fa or fa != sorted(f.name for f in db.glob("*.*.tsv")):
        print("the runs have different or no sets")
        return 1
    diff = []
    for name in fa:
        ra = (da / name).read_text(encoding="utf-8").splitlines()
        rb = (db / name).read_text(encoding="utf-8").splitlines()
        diff += [f"{name} item {i}" for i, (x, y) in enumerate(zip(ra, rb)) if x != y]
        if len(ra) != len(rb):
            diff.append(f"{name}: {len(ra)} vs {len(rb)} items")
    if diff:
        print(f"{len(diff)} items differ between the runs: " + ", ".join(diff[:5]))
        return 1
    for st in sa:
        for p, (x, y) in zip(("p50", "p95"), zip(sa[st]["key_ms"], sb[st]["key_ms"])):
            if abs(x - y) > 0.25 * max(x, y):
                print(f"{st}: per-key {p} {x} vs {y} ms")
                return 1
    print("every item's results equal, per-key p50 and p95 within 25 %")
    return 0


def table(a, b):
    a, b = json.loads(Path(a).read_text()), json.loads(Path(b).read_text())
    stacks = [s for s in STACKS if s in a]
    rows = []

    def row(label, f):
        rows.append(f"| {label} | " + " | ".join(f(s) for s in stacks) + " |")

    def has(nm):
        return all(nm in a[s] for s in stacks)

    # Tier 1: Core Everyday Chat
    if has("chat-daily"):
        n = a[stacks[0]]["chat-daily"]["items"]
        row(
            f"**[T1]** Everyday WeChat chat top-1 / top-3 (`chat-daily`, {n})",
            lambda s: f"{a[s]['chat-daily']['top1']} / {a[s]['chat-daily']['top3']} %",
        )
        if "tail13" in a[stacks[0]]["chat-daily"].get("by_freq", {}):
            nt = a[stacks[0]]["chat-daily"]["by_freq"]["tail13"]["n"]
            row(
                f"… `chat-daily` tail `u < -13` top-1 / top-3 ({nt})",
                lambda s: (
                    f"{a[s]['chat-daily']['by_freq']['tail13']['top1']} / {a[s]['chat-daily']['by_freq']['tail13']['top3']} %"
                ),
            )
        row(
            "… `chat-daily` hijack / clone-clutter / wrong-len",
            lambda s: (
                f"{a[s]['chat-daily'].get('hijack_rate', 0.0)} / "
                f"{a[s]['chat-daily'].get('clone_clutter', 0.0)} / "
                f"{a[s]['chat-daily'].get('wrong_len', 0.0)} %"
            ),
        )
    if has("chat-spoken"):
        n = a[stacks[0]]["chat-spoken"]["items"]
        row(
            f"**[T1]** Spoken split-个 & context homophones top-1 / top-3 (`chat-spoken`, {n})",
            lambda s: (
                f"{a[s]['chat-spoken']['top1']} / {a[s]['chat-spoken']['top3']} %"
            ),
        )
    for src in ("chat", "news"):
        nm = f"sent-{src}"
        if not has(nm):
            continue
        n = a[stacks[0]][nm]["items"]
        row(
            f"**[T1]** Clean sentence top-1 / words (`{nm}`, {n})",
            lambda s, nm=nm: f"{a[s][nm]['top1']} / {a[s][nm].get('words', 0.0)} %",
        )
        if src == "chat" and "tail13" in a[stacks[0]][nm].get("by_freq", {}):
            nt = a[stacks[0]][nm]["by_freq"]["tail13"]["n"]
            row(
                f"… `sent-chat` tail `u < -13` top-1 / top-3 ({nt})",
                lambda s, nm=nm: (
                    f"{a[s][nm]['by_freq']['tail13']['top1']} / {a[s][nm]['by_freq']['tail13']['top3']} %"
                ),
            )
    for src in ("chat", "news"):
        nm = f"long-{src}"
        if has(nm):
            n = a[stacks[0]][nm]["items"]
            row(
                f"**[T1]** Long clause top-1 / short (`{nm}`, {n})",
                lambda s, nm=nm: f"{a[s][nm]['top1']} / {a[s][nm]['short']} %",
            )

    # Tier 2: Long-Tail Compounds & Exact Protection
    for nm, label in (
        (
            "compounds-in-phrase",
            "**[T2]** Tail compounds in phrase, fuzzy OFF (top-1 / top-3 / page-1)",
        ),
        (
            "compounds-in-phrase-fz",
            "**[T2]** Tail compounds in phrase, fuzzy=4095 (top-1 / top-3 / page-1)",
        ),
        (
            "exact-protect",
            "**[T2]** Unified exact-protect, fuzzy OFF (top-1 / top-3 / page-1)",
        ),
        ("three-syl", "**[T2]** 3-syllable 1+2 / 2+1 / word3 (top-1 / top-3 / page-1)"),
    ):
        if has(nm):
            n = a[stacks[0]][nm]["items"]
            row(
                f"{label} (`{nm}`, {n})",
                lambda s, nm=nm: (
                    f"{a[s][nm]['top1']} / {a[s][nm]['top3']} / {a[s][nm]['page1']} %"
                ),
            )

    # Tier 3: Fuzzy Pinyin (Fuzzy ON)
    for nm, label in (
        ("fuzzy-on-chat", "**[T3]** Fuzzy chat, Southern fuzzy=903 (top-1 / top-3)"),
        ("fuzzy-on-news", "**[T3]** Fuzzy news, Southern fuzzy=903 (top-1 / top-3)"),
        (
            "fuzzy-on-exact",
            "**[T3]** Clean exact sentences under fuzzy=903 (top-1 / top-3)",
        ),
        (
            "fuzzy-on-exact-all",
            "**[T3]** Clean exact sentences under fuzzy=4095 (top-1 / top-3)",
        ),
        (
            "fuzzy-exact",
            "**[T3]** Hybrid fuzzy=4095 balance + l/n,f/h,r/l,k/g (top-1 / top-3)",
        ),
    ):
        if has(nm):
            n = a[stacks[0]][nm]["items"]
            row(
                f"{label} (`{nm}`, {n})",
                lambda s, nm=nm: f"{a[s][nm]['top1']} / {a[s][nm]['top3']} %",
            )

    # Tier 4: Typos, Shorthand, Next-Word & Platform Modes
    if has("typo"):
        n = a[stacks[0]]["typo"]["items"]
        row(
            f"**[T4]** Phone touch typos top-1 / top-3 / page-1 (`typo`, touch=1, {n})",
            lambda s: (
                f"{a[s]['typo']['top1']} / {a[s]['typo']['top3']} / {a[s]['typo']['page1']} %"
            ),
        )
        for k in a[stacks[0]]["typo"].get("top1_by_kind", {}):
            row(
                f"… `typo` first, {k}",
                lambda s, k=k: f"{a[s]['typo']['top1_by_kind'][k]} %",
            )
    if has("slips-pc"):
        n = a[stacks[0]]["slips-pc"]["items"]
        row(
            f"**[T4]** PC ANSI slips top-1 / page-1 (`slips-pc`, touch=0, {n})",
            lambda s: f"{a[s]['slips-pc']['top1']} / {a[s]['slips-pc']['page1']} %",
        )
    for src in ("chat", "news"):
        nm = f"long-typo-{src}"
        if has(nm):
            n = a[stacks[0]][nm]["items"]
            row(
                f"**[T4]** Long typo top-1 / top-3 / short (`{nm}`, {n})",
                lambda s, nm=nm: (
                    f"{a[s][nm]['top1']} / {a[s][nm]['top3']} / {a[s][nm]['short']} %"
                ),
            )
    for kind, what in (
        ("abbr", "abbreviated + ch/sh"),
        ("partial", "last syllable abbreviated"),
    ):
        for src in ("chat", "news"):
            nm = f"{kind}-{src}"
            if has(nm):
                n = a[stacks[0]][nm]["items"]
                row(
                    f"**[T4]** Word {what} top-1 / top-3 (`{nm}`, {n})",
                    lambda s, nm=nm: f"{a[s][nm]['top1']} / {a[s][nm]['top3']} %",
                )
    for src in ("chat", "news"):
        nm = f"next-{src}"
        if has(nm):
            n = a[stacks[0]][nm]["items"]
            row(
                f"**[T4]** Next word top-3 (`{nm}`, {n})",
                lambda s, nm=nm: f"{a[s][nm]['top3']} %",
            )
    if has("ninekey-chat"):
        n = a[stacks[0]]["ninekey-chat"]["items"]
        row(
            f"**[T4]** 9-key (T9) chat top-1 / top-3 / page-1 (`ninekey-chat`, {n})",
            lambda s: (
                f"{a[s]['ninekey-chat']['top1']} / {a[s]['ninekey-chat']['top3']} / {a[s]['ninekey-chat']['page1']} %"
            ),
        )
    if has("user-learn"):
        sm0 = a[stacks[0]]["user-learn"]["session_metrics"]
        row(
            f"**[T4]** UserStore sessions: recall / antipoison / forget (`user-learn`, {sm0['recall_n']}/{sm0['antipoison_n']}/{sm0['forget_n']})",
            lambda s: (
                f"{a[s]['user-learn']['session_metrics']['recall_top1']} / "
                f"{a[s]['user-learn']['session_metrics']['antipoison_clean']} / "
                f"{a[s]['user-learn']['session_metrics']['forget_clean']} %"
            ),
        )
    if has("ctx-long"):
        n = a[stacks[0]]["ctx-long"]["items"]
        row(
            f"**[T4]** Long-context top-1 / top-3 / page-1 (`ctx-long`, {n})",
            lambda s: (
                f"{a[s]['ctx-long']['top1']} / {a[s]['ctx-long']['top3']} / {a[s]['ctx-long']['page1']} %"
            ),
        )
        for bk in a[stacks[0]]["ctx-long"].get("by_ctx_bin", {}):
            nb = a[stacks[0]]["ctx-long"]["by_ctx_bin"][bk]["n"]
            row(
                f"… `ctx-long` [{bk} chars] top-1 / top-3 ({nb})",
                lambda s, bk=bk: (
                    f"{a[s]['ctx-long']['by_ctx_bin'][bk]['top1']} / {a[s]['ctx-long']['by_ctx_bin'][bk]['top3']} %"
                ),
            )
    if has("ctx-multiturn"):
        mm0 = a[stacks[0]]["ctx-multiturn"]["multiturn_metrics"]
        row(
            f"**[T4]** Multi-turn sessions: turn / entity (learned vs cold) / forget (`ctx-multiturn`, {mm0['turn_n']}/{mm0['entity_n']}/{mm0['forget_n']})",
            lambda s: (
                f"{a[s]['ctx-multiturn']['multiturn_metrics']['turn_top1']} / "
                f"{a[s]['ctx-multiturn']['multiturn_metrics']['entity_top1']} "
                f"(+{a[s]['ctx-multiturn']['multiturn_metrics'].get('entity_learned_top1', 0.0)} on non-#1 vs cold {a[s]['ctx-multiturn']['multiturn_metrics'].get('entity_cold_top1', 0.0)}) / "
                f"{a[s]['ctx-multiturn']['multiturn_metrics']['forget_clean']} %"
                + (
                    f" [FAIL:{a[s]['ctx-multiturn']['multiturn_metrics']['setup_failures']}]"
                    if a[s]["ctx-multiturn"]["multiturn_metrics"].get(
                        "setup_failures", 0
                    )
                    else ""
                )
            ),
        )

    if has("ctx-disambig"):
        n = a[stacks[0]]["ctx-disambig"]["items"]
        row(
            f"**[T4]** Context disambiguation top-1 / top-3 / page-1 (`ctx-disambig`, {n})",
            lambda s: (
                f"{a[s]['ctx-disambig']['top1']} / {a[s]['ctx-disambig']['top3']} / {a[s]['ctx-disambig']['page1']} %"
            ),
        )
        for tk in a[stacks[0]]["ctx-disambig"].get("by_tag", {}):
            nt = a[stacks[0]]["ctx-disambig"]["by_tag"][tk]["n"]
            row(
                f"… `ctx-disambig` [{tk}] top-1 / top-3 ({nt})",
                lambda s, tk=tk: (
                    f"{a[s]['ctx-disambig']['by_tag'][tk]['top1']} / {a[s]['ctx-disambig']['by_tag'][tk]['top3']} %"
                ),
            )
    if has("ctx-next-multiturn"):
        n = a[stacks[0]]["ctx-next-multiturn"]["items"]
        row(
            f"**[T4]** Multi-turn next word top-3 (`ctx-next-multiturn`, {n})",
            lambda s: f"{a[s]['ctx-next-multiturn']['top3']} %",
        )

    row(
        "Per key, ms p50 / p95 (run 2 in brackets)",
        lambda s: (
            f"{a[s]['key_ms'][0]} / {a[s]['key_ms'][1]} ({b[s]['key_ms'][0]} / {b[s]['key_ms'][1]})"
        ),
    )
    row(
        "Per next-word prediction, ms p50 / p95",
        lambda s: f"{a[s]['next_ms'][0]} / {a[s]['next_ms'][1]}",
    )
    row("Peak RSS of the process", lambda s: f"{a[s]['rss_mb']} MB")
    head = "| Measure (set, items) | " + " | ".join(STACKS[s] for s in stacks) + " |"
    print("\n".join([head, "|---|" + "---|" * len(stacks)] + rows))


# Calibrated absolute guardrails on origin/main (fc3f87bb51) so future engine regressions
# cannot hide behind ref while keeping honest baselines for newly surfaced failure modes.
ABSOLUTE_FLOORS = {
    "chat-spoken": {"top1": 84.0, "top3": 95.0},
    "compounds-in-phrase": {"top1": 50.0, "top3": 60.0, "page1": 62.0},
    "compounds-in-phrase-fz": {"top1": 48.0, "top3": 56.0, "page1": 58.0},
    "exact-protect": {"top1": 82.0, "top3": 90.0, "page1": 95.0},
    "three-syl": {"top1": 85.0, "top3": 90.0, "page1": 95.0},
    "fuzzy-on-exact": {"top1": 76.0, "top3": 85.0},
    "fuzzy-on-exact-all": {"top1": 76.0, "top3": 85.0},
    "ninekey-chat": {"top1": 65.0, "top3": 78.0},
}


def _bar_one(path, summary, stack, base_stack, prefix=""):
    if stack not in summary or base_stack not in summary:
        print(
            f"FAIL {prefix}missing stack in summary: need {stack!r} and {base_stack!r}"
        )
        return False
    ours, base = summary[stack], summary[base_stack]
    manifest, by_name = load_manifest()
    checks = []

    for entry in manifest:
        name = entry["name"]
        role = entry["role"]
        if name not in ours:
            print(f"FAIL {prefix}missing set {name!r} in summary")
            return False
        if name not in base:
            if (
                role in ("ctx_long", "multiturn", "ctx_disambig")
                or name == "ctx-next-multiturn"
            ):
                continue
            print(f"FAIL {prefix}missing set {name!r} in summary")
            return False
        tol = entry["bar_tol"]
        if role == "next":
            checks.append(
                (
                    f"{prefix}{name} top3 >= {base_stack} - {tol}",
                    ours[name]["top3"],
                    base[name]["top3"] - tol,
                    1,
                )
            )
        elif role == "session":
            os_m = ours[name]["session_metrics"]
            bs_m = base[name]["session_metrics"]
            checks.append(
                (
                    f"{prefix}{name} recall_top1 >= {base_stack} - {tol}",
                    os_m["recall_top1"],
                    bs_m["recall_top1"] - tol,
                    1,
                )
            )
            checks.append(
                (
                    f"{prefix}{name} antipoison_clean >= {base_stack} - {tol}",
                    os_m["antipoison_clean"],
                    bs_m["antipoison_clean"] - tol,
                    1,
                )
            )
            checks.append(
                (
                    f"{prefix}{name} typo_learn_top1 >= {base_stack} - {tol}",
                    os_m["typo_learn_top1"],
                    bs_m["typo_learn_top1"] - tol,
                    1,
                )
            )
        else:
            for k in ("top1", "top3"):
                checks.append(
                    (
                        f"{prefix}{name} {k} >= {base_stack} - {tol}",
                        ours[name][k],
                        base[name][k] - tol,
                        1,
                    )
                )

    # Frequency-stratified u < -13 tail bars on chat-daily & sent-chat
    for name in ("chat-daily", "sent-chat"):
        if (
            name in ours
            and name in base
            and "tail13" in ours[name].get("by_freq", {})
            and "tail13" in base[name].get("by_freq", {})
        ):
            checks.append(
                (
                    f"{prefix}{name}[u<-13] top1 >= {base_stack} - 2.0",
                    ours[name]["by_freq"]["tail13"]["top1"],
                    base[name]["by_freq"]["tail13"]["top1"] - 2.0,
                    1,
                )
            )

    # Page-1 hygiene relative bars on chat-daily, sent-chat, compounds-in-phrase
    for name in ("chat-daily", "sent-chat", "compounds-in-phrase"):
        if name not in ours or name not in base:
            continue
        if "hijack_rate" in ours[name] and "hijack_rate" in base[name]:
            checks.append(
                (
                    f"{prefix}{name} hijack_rate <= {base_stack} + 1.0",
                    ours[name]["hijack_rate"],
                    round(base[name]["hijack_rate"] + 1.0, 2),
                    -1,
                )
            )
        if "clone_clutter" in ours[name] and "clone_clutter" in base[name]:
            checks.append(
                (
                    f"{prefix}{name} clone_clutter <= {base_stack} + 1.5",
                    ours[name]["clone_clutter"],
                    round(base[name]["clone_clutter"] + 1.5, 2),
                    -1,
                )
            )
        if "wrong_len" in ours[name] and "wrong_len" in base[name]:
            checks.append(
                (
                    f"{prefix}{name} wrong_len <= {base_stack} + 1.0",
                    ours[name]["wrong_len"],
                    round(base[name]["wrong_len"] + 1.0, 2),
                    -1,
                )
            )

    # Latency relative bars
    for k in ("key_ms", "next_ms"):
        checks.append(
            (
                f"{prefix}{k} p95 <= {base_stack} x {BAR_TIME}",
                ours[k][1],
                round(base[k][1] * BAR_TIME, 2),
                -1,
            )
        )

    ok = True
    for name, value, limit, sign in checks:
        passed = (value - limit) * sign >= 0
        ok &= passed
        print(f"{'PASS' if passed else 'FAIL'} {name}: {value} (bar {round(limit, 2)})")

    # Helper to load set + output rows
    def _load_set_rows(run_name):
        it_path, _ = resolve_set_path(SETS, run_name, by_name)
        r_path = Path(path).parent / f"{stack}.{run_name}.tsv"
        if not it_path.exists() or not r_path.exists():
            return None, None
        return (
            [
                l.split("\t")
                for l in it_path.read_text(encoding="utf-8").splitlines()
                if l.strip()
            ],
            [
                l.split("\t")
                for l in r_path.read_text(encoding="utf-8").splitlines()
                if l.strip()
            ],
        )

    # Owner-reported regressions (reported.tsv): fuzzy-OFF rows in sent-chat, fuzzy=903 rows in fuzzy-on-chat
    sc_items, sc_rows = _load_set_rows("sent-chat")
    fz_items, fz_rows = _load_set_rows("fuzzy-on-chat")
    for fields in (
        l.split("\t")
        for l in (HERE / "reported.tsv").read_text(encoding="utf-8").splitlines()
        if l.strip()
    ):
        context, text = fields[0], fields[1]
        keys = fields[2] if len(fields) > 2 and fields[2] else None
        flag = fields[3] if len(fields) > 3 else ""
        tracked = flag == "track"
        is_fz = flag.startswith("fuzzy=")
        target_set = "fuzzy-on-chat" if is_fz else "sent-chat"
        it_list, r_list = (fz_items, fz_rows) if is_fz else (sc_items, sc_rows)
        row = (
            next(
                (
                    r
                    for i, r in zip(it_list, r_list)
                    if i[0] == context
                    and i[2] == text
                    and (keys is None or i[1] == keys)
                ),
                None,
            )
            if it_list and r_list
            else None
        )
        if row is None:
            ok = False
            label = f"{context + ' | ' if context else ''}{keys + ' → ' if keys else ''}{text}"
            print(f"FAIL {prefix}reported {label} not in {target_set}")
            continue
        passed = row[0] == "0"
        if tracked:
            status = "PASS" if passed else "INFO"
            print(
                f"{status} {prefix}tracked[{target_set}] {context + ' | ' if context else ''}{row[1]} → {text} (rank {row[0]}): {row[3]}"
            )
        else:
            ok &= passed
            print(
                f"{'PASS' if passed else 'FAIL'} {prefix}reported[{target_set}] {context + ' | ' if context else ''}{row[1]} → {text} first: {row[3]}"
            )

    # Absolute exact-protect guard (0 hijacks beating target in top-3; slot 2-3 clones & slot 4-5 leaks reported for visibility)
    ep_items, ep_rows = _load_set_rows("exact-protect")
    if ep_items is not None:
        hijacks_top3 = []
        slot23_clones = []
        hijacks_slot45 = []
        for it, r in zip(ep_items, ep_rows):
            note = it[3] if len(it) > 3 else ""
            if note.startswith("no_hijack="):
                rank = int(r[0])
                cands = r[3].split("|") if len(r) > 3 and r[3] else []
                top3 = cands[:3]
                slot45 = cands[3:5]
                for bad in note.split("=", 1)[1].split(","):
                    if bad in top3:
                        bad_idx = top3.index(bad)
                        if r[0] != "0" and (rank < 0 or bad_idx < rank):
                            hijacks_top3.append(f"{it[1]}→{bad} (got {r[3]})")
                        elif r[0] == "0":
                            slot23_clones.append(f"{it[1]}→{bad}")
                    elif bad in slot45:
                        hijacks_slot45.append(f"{it[1]}→{bad}")
        ep = ours["exact-protect"]
        fl = ABSOLUTE_FLOORS["exact-protect"]
        passed = (
            not hijacks_top3
            and ep["top1"] >= fl["top1"]
            and ep["top3"] >= fl["top3"]
            and ep["page1"] >= fl["page1"]
        )
        ok &= passed
        detail = (
            ", ".join(hijacks_top3[:5])
            if hijacks_top3
            else f"top1={ep['top1']} top3={ep['top3']} page1={ep['page1']} slot23_clones={len(slot23_clones)} slot4_5_leaks={len(hijacks_slot45)}"
        )
        print(
            f"{'PASS' if passed else 'FAIL'} {prefix}exact-protect guard (0 top-3 hijacks, top1>={fl['top1']}, top3>={fl['top3']}, page1>={fl['page1']}): {detail}"
        )

    # Absolute fuzzy-exact hybrid guard
    fe_items, fe_rows = _load_set_rows("fuzzy-exact")
    if fe_items is not None:
        misses = []
        for it, r in zip(fe_items, fe_rows):
            rank = int(r[0])
            note = it[3] if len(it) > 3 else ""
            if note == "fuzzy_top1" and rank != 0:
                misses.append(f"{it[1]}→{it[2]} want #1 got r={rank} ({r[3]})")
            elif note == "exact_top2" and not (0 <= rank < 2):
                misses.append(f"{it[1]}→{it[2]} want top2 got r={rank} ({r[3]})")
            elif note in ("exact_top3", "fuzzy_top3") and not (0 <= rank < 3):
                misses.append(f"{it[1]}→{it[2]} want top3 got r={rank} ({r[3]})")
        passed = not misses
        ok &= passed
        detail = (
            ", ".join(misses[:5])
            if misses
            else f"top1={ours['fuzzy-exact']['top1']} top3={ours['fuzzy-exact']['top3']}"
        )
        print(
            f"{'PASS' if passed else 'FAIL'} {prefix}fuzzy-exact hybrid guard: {detail}"
        )

    # Absolute calibrated floors for compounds-in-phrase, three-syl, fuzzy-on-exact, ninekey-chat
    for set_nm, floors in ABSOLUTE_FLOORS.items():
        if set_nm == "exact-protect" or set_nm not in ours:
            continue
        m = ours[set_nm]
        passed = all(m[k] >= v for k, v in floors.items())
        ok &= passed
        spec = ", ".join(f"{k}>={v}" for k, v in floors.items())
        got = " ".join(f"{k}={m[k]}" for k in floors)
        print(f"{'PASS' if passed else 'FAIL'} {prefix}{set_nm} floor ({spec}): {got}")

    # Absolute user-learn session guard (requires non-#1 pre-commit recall, typo non-poisoning, antipoison, forget)
    if "user-learn" in ours:
        sm = ours["user-learn"]["session_metrics"]
        passed = (
            sm["recall_pre_non1_n"] >= min(28, sm["recall_n"])
            and sm["recall_top1"] >= 90.0
            and sm["typo_learn_pre_non1_n"] >= min(2, sm["typo_learn_n"])
            and sm["typo_learn_top1"] >= 95.0
            and sm["antipoison_clean"] >= 95.0
            and sm["forget_clean"] >= 95.0
        )
        ok &= passed
        print(
            f"{'PASS' if passed else 'FAIL'} {prefix}user-learn guard (non1={sm['recall_pre_non1_n']}/{sm['recall_n']}, "
            f"recall>=90, typo_non1={sm['typo_learn_pre_non1_n']}/{sm['typo_learn_n']}, typo>=95, antipoison>=95, forget>=95): "
            f"recall={sm['recall_top1']} antipoison={sm['antipoison_clean']} typo_learn={sm['typo_learn_top1']} forget={sm['forget_clean']}"
        )

    # Absolute ctx-multiturn setup integrity guard (0 turn_commit setup failures)
    if "ctx-multiturn" in ours and "multiturn_metrics" in ours["ctx-multiturn"]:
        sf = ours["ctx-multiturn"]["multiturn_metrics"].get("setup_failures", 0)
        passed = sf == 0
        ok &= passed
        print(
            f"{'PASS' if passed else 'FAIL'} {prefix}ctx-multiturn setup integrity (0 turn_commit failures): {sf}"
        )

    return ok


def bar(path, stack=None, base_stack=None, baseline_path=None):
    summary = json.loads(Path(path).read_text())
    if baseline_path is not None and "ref" not in summary:
        base_summary = json.loads(Path(baseline_path).read_text())
        if "core" in base_summary:
            summary["ref"] = base_summary["core"]
        elif "ref" in base_summary:
            summary["ref"] = base_summary["ref"]
    if stack is not None:
        ref = base_stack or (
            "core" if stack == "pinyin-core" and "core" in summary else "ref"
        )
        return _bar_one(path, summary, stack, ref, f"[{stack}] ")
    ok = True
    ran = False
    if "core" in summary and "ref" in summary:
        ran = True
        ok &= _bar_one(path, summary, "core", "ref")
    if "pinyin-core" in summary:
        ref = "core" if "core" in summary else "ref"
        if ref in summary:
            ran = True
            ok &= _bar_one(path, summary, "pinyin-core", ref, "[pinyin-core] ")
    if not ran:
        print("FAIL no comparable stacks in summary")
        return False

    return ok


def profile(out):
    """Mean ms per key of each step, over all keys and over the slowest 5 %, and the decodes per key."""
    for stack in STACKS:
        rows = []
        for f in sorted(Path(out).glob(f"{stack}.*.tsv.prof")):
            lines = f.read_text().splitlines()
            head = lines[0].split("\t")
            rows += [dict(zip(head, map(float, l.split("\t")))) for l in lines[1:]]
        if not rows:
            continue
        steps = head[1:-2]
        for r in rows:
            r["total"] = sum(r[s] for s in steps)
        rows.sort(key=lambda r: r["total"])
        slow = rows[int(len(rows) * 0.95) :]
        print(f"{stack}: {len(rows)} keys, mean ms (slowest 5 %)")
        for s in steps + ["total"]:
            mean = lambda rs: sum(r[s] for r in rs) / len(rs) / 1000
            print(f"  {s:14} {mean(rows):6.2f} ({mean(slow):6.2f})")
        for s in ("decodes", "tokens"):
            mean = lambda rs: sum(r[s] for r in rs) / len(rs)
            print(f"  {s:14} {mean(rows):6.1f} ({mean(slow):6.1f})")


if __name__ == "__main__":
    if sys.argv[1] == "--compare":
        sys.exit(compare(*sys.argv[2:4]))
    if sys.argv[1] == "--table":
        table(*sys.argv[2:4])
    elif sys.argv[1] == "--profile":
        profile(sys.argv[2])
    elif sys.argv[1] == "--bar":
        args = sys.argv[2:]
        baseline_path = None
        if len(args) >= 2 and args[0] == "--baseline":
            baseline_path = args[1]
            args = args[2:]
        sys.exit(0 if bar(*args[:3], baseline_path=baseline_path) else 1)
    else:
        print(json.dumps(summarise(*sys.argv[1:3]), ensure_ascii=False, indent=1))
