"""Shared utilities for SebType's Japanese LM pipeline (tools/japanese-lm, #565).

Keeps document splitting, text cleaning, punctuation-stripped deduplication, and SudachiPy
reading generation strictly aligned with android/test/japanese-lm/make_sets.py so training
never sees any held-out dev or test document (zero leakage).

Input representation for <T> spans: canonical hiragana (+ optional trailing ASCII romaji
letters when mid-syllable or after an unconverted romaji typo), mirroring Design Doc §4.2.
"""

import bz2
import gzip
import hashlib
import html
import json
import re
import xml.etree.ElementTree as ET
from pathlib import Path

# Per 10,000 documents: (test, dev). MUST match android/test/japanese-lm/make_sets.py's HELD
# verbatim for every shared source so train/dev/test splits are byte-identical!
HELD = {
    "tatoeba": (500, 500),  # 5 % test, 5 % dev, 90 % train (hashed on norm_dedup_key)
    "oasst2": (
        1500,
        1500,
    ),  # 15 % test, 15 % dev, 70 % train (hashed on message_tree_id)
    "wikivoyage": (300, 300),  # 3 % test, 3 % dev, 94 % train (hashed on page id)
    "wikibooks": (300, 300),  # 3 % test, 3 % dev, 94 % train (hashed on page id)
    "wikipedia": (100, 100),  # 1 % test, 1 % dev, 98 % train (hashed on article id)
    # Training-only open sources (not sampled by make_sets.py): 2 % dev for dev loss, 98 % train.
    "wikisource": (0, 200),
    "aya": (0, 200),
    "aozora": (0, 200),
}

# Explicit manifest of allowed openly licensed Japanese corpus sources (zero Wikiquote, zero NC/GPL).
SOURCES = (
    "wikinews",
    "tatoeba",
    "oasst2",
    "aya",
    "aozora",
    "wikipedia",
    "wikivoyage",
    "wikibooks",
    "wikisource",
)

# Character classes (aligned with android/test/japanese-lm/make_sets.py and engines/sebtype-lm/ja_lm.cpp)
RE_JA_CHAR = re.compile(r"[\u3040-\u309f\u30a0-\u30ff\u4e00-\u9fff]")
RE_HIRA_CHAR = re.compile(r"[\u3041-\u3096]")
RE_KANJI = re.compile(r"[\u4e00-\u9fff\u3400-\u4dbf]")
RE_HIRA_ONLY = re.compile(r"^[\u3041-\u3096ー]+$")
RE_KATA_CHAR = re.compile(r"[\u30a1-\u30f6]")
RE_KATA_ONLY = re.compile(r"^[\u30a1-\u30f6ー]+$")
RE_KANA_ONLY = re.compile(r"^[\u3041-\u3096\u30a1-\u30f6ー]+$")
# Matches ja_lm.cpp's isJapanese(): Kanji (CJK Unified + Ext A) + Hiragana + Katakana + ー + 々.
RE_JA_CLAUSE = re.compile(
    r"[\u3041-\u3096\u30a1-\u30f6\u3400-\u4dbf\u4e00-\u9fffー々]+"
)
RE_NORM_STRIP = re.compile(
    r"[\s。、．，,.!！?？「」『』（）()［］\[\]・…―〜～：:；;\"'‘’“”\-_/]+"
)
RE_BAD = re.compile(r"https?:|www\.|[`{}<>|@#\\^~_\[\]=*]|\.\w{2,4}/")
RE_REF = re.compile(
    r"<ref[^>]*>.*?</ref>|<ref[^/>]*/>|<!--.*?-->", re.DOTALL | re.IGNORECASE
)
RE_TAG = re.compile(r"<[^>]+>")
RE_WS = re.compile(r"\s+")

# Archaic / pre-1946 classical orthography filter for Wikisource & Aozora Bunko
RE_ARCHAIC_CHAR = re.compile(r"[ゐゑヰヱゕゖゝゞ〱-〵]")
RE_CLASSICAL = re.compile(
    r"てふ|給ふ|思ふ|言ふ|云ふ|べからず|ざりき|候ふ|(?:なり|けり|たり|せり|候)[。、]|(?:なり|けり|たり|候)$"
)

# Assistant list items and AI-isms stripped from oasst2 / aya assistant replies
RE_LIST = re.compile(r"^\s*(?:\d+[.、)）]|[-*•·・])")
RE_AI = re.compile(
    r"AI(?:として|モデル|アシスタント)|人工知能|大規模言語モデル|言語モデル|"
    r"私は(?:AI|アシスタント)|以下(?:は|のとおり|に示)"
)

# Sudachi reading overrides aligned with make_sets.py
READING_OVERRIDES = {
    ("言う", "ユウ"): "イウ",
    ("私", "ワタクシ"): "ワタシ",
}

PAGE_NS = re.compile(r"<ns>(\d+)</ns>")
PAGE_ID = re.compile(r"<id>(\d+)</id>")
PAGE_TEXT = re.compile(r"<text[^>]*>(.*?)</text>", re.DOTALL)

# --- splits & text cleaning -----------------------------------------------------------------


def split(source: str, key: str) -> str:
    test_n, dev_n = HELD[source]
    h = int(hashlib.md5(f"{source}:{key}".encode()).hexdigest()[:8], 16) % 10000
    return "test" if h < test_n else "dev" if h < test_n + dev_n else "train"


def norm_dedup_key(s: str) -> str:
    """Punctuation- and whitespace-stripped normalized form for train/dev/test deduplication."""
    return RE_NORM_STRIP.sub("", s)


def kata_to_hira(s: str) -> str:
    out = []
    for ch in s:
        o = ord(ch)
        if 0x30A1 <= o <= 0x30F6:
            out.append(chr(o - 0x60))
        else:
            out.append(ch)
    return "".join(out)


def clean_line(s: str) -> str | None:
    s = RE_WS.sub(" ", s).strip()
    if not s or RE_BAD.search(s) or not s.isprintable():
        return None
    if len(RE_JA_CHAR.findall(s)) < 0.55 * len(s):
        return None
    return s


def is_modern_japanese(s: str) -> bool:
    """Reject pre-1946 classical orthography and pure kanbun on Wikisource/Aozora."""
    if RE_ARCHAIC_CHAR.search(s) or RE_CLASSICAL.search(s):
        return False
    ja = len(RE_JA_CHAR.findall(s))
    hira = len(RE_HIRA_CHAR.findall(s))
    return ja > 0 and hira >= 0.15 * ja


def strip_wikitext(body: str) -> list[str]:
    import mwparserfromhell

    body = re.split(r"\n==", body, maxsplit=1)[0]
    body = RE_REF.sub("", body)
    out = []
    for p in body.split("\n"):
        p = p.strip()
        if (
            not p
            or p[0] in "*#:;{|!="
            or p.startswith(
                ("[[Category", "[[カテゴリ", "[[File", "[[ファイル", "[[画像")
            )
        ):
            continue
        plain = RE_TAG.sub("", mwparserfromhell.parse(p).strip_code()).strip()
        c = clean_line(plain)
        if c:
            out.append(c)
    return out


# --- source readers -------------------------------------------------------------------------


def load_jawikinews(path: Path) -> dict[str, list[tuple[int, str, list[str]]]]:
    """Published Japanese Wikinews articles, newest first: 200 test, 400 dev, rest train."""
    ns = "{http://www.mediawiki.org/xml/export-0.11/}"
    arts = []
    with bz2.open(path, "rb") as f:
        for _, el in ET.iterparse(f):
            if el.tag != ns + "page":
                continue
            if el.findtext(f"{ns}ns") == "0" and el.find(f"{ns}redirect") is None:
                text = el.findtext(f"{ns}revision/{ns}text") or ""
                if "{{公開中" in text:
                    pid = int(el.findtext(f"{ns}id"))
                    title = el.findtext(f"{ns}title") or ""
                    ps = strip_wikitext(text)
                    if ps:
                        arts.append((pid, title, ps))
            el.clear()
    arts.sort(reverse=True)
    return {"test": arts[:200], "dev": arts[200:600], "train": arts[600:]}


def wiki_pages(path: Path):
    """Yield raw XML <page> chunks from a bz2 Wikimedia dump (parsed in worker pool)."""
    rest = ""
    with bz2.open(path, "rt", encoding="utf-8", errors="replace") as f:
        while chunk := f.read(1 << 22):
            pages = (rest + chunk).split("</page>")
            rest = pages.pop()
            yield from pages


def parse_wiki_page(
    page: str, modern_only: bool = False
) -> tuple[str | None, list[str]]:
    """Parse one <page> XML chunk into (page_id, cleaned_paragraphs)."""
    ns_m, text_m = PAGE_NS.search(page), PAGE_TEXT.search(page)
    if not ns_m or ns_m.group(1) != "0" or "<redirect" in page or not text_m:
        return None, []
    pid_m = PAGE_ID.search(page)
    if not pid_m:
        return None, []
    body = html.unescape(text_m.group(1))
    if modern_only and RE_ARCHAIC_CHAR.search(body[:2000]):
        return None, []
    ps = strip_wikitext(body)
    if modern_only:
        ps = [p for p in ps if is_modern_japanese(p)]
    return pid_m.group(1), ps


def load_tatoeba(src: Path):
    """Yield (split, [sentence]) for Tatoeba Japanese sentences, hashed by norm_dedup_key."""
    files = sorted((src / "tatoeba").glob("jpn_sentences_detailed*.tsv.bz2"))
    if not files:
        raise FileNotFoundError(f"missing tatoeba export in {src / 'tatoeba'}")
    seen = set()
    with bz2.open(files[-1], "rt", encoding="utf-8") as f:
        for line in f:
            parts = line.rstrip("\n").split("\t")
            if len(parts) < 3:
                continue
            c = clean_line(parts[2])
            if not c:
                continue
            nk = norm_dedup_key(c)
            if not nk or nk in seen:
                continue
            seen.add(nk)
            yield split("tatoeba", nk), [c]


def load_oasst2(src: Path):
    """Yield (split, paragraphs) for oasst2 Japanese message trees."""
    path = src / "oasst2/2023-11-05_oasst2_all.messages.jsonl.gz"
    if not path.is_file():
        raise FileNotFoundError(f"missing oasst2 at {path}")
    trees: dict[str, list[str]] = {}
    with gzip.open(path, "rt", encoding="utf-8") as f:
        for line in f:
            row = json.loads(line)
            if row.get("lang") != "ja" or row.get("deleted"):
                continue
            tree_id = str(row["message_tree_id"])
            is_asst = row.get("role") == "assistant"
            paras = []
            for p in row.get("text", "").splitlines():
                p = p.strip()
                if not p:
                    continue
                if is_asst and (RE_LIST.match(p) or RE_AI.search(p)):
                    continue
                c = clean_line(p)
                if c:
                    paras.append(c)
            if paras:
                trees.setdefault(tree_id, []).extend(paras)
    for tree_id, paras in sorted(trees.items()):
        yield split("oasst2", tree_id), paras


def load_aya(src: Path):
    """Yield (split, paragraphs) for CohereForAI/aya_dataset Japanese rows (Apache-2.0)."""
    import pyarrow.parquet as pq

    files = sorted((src / "aya/data").glob("*.parquet"))
    if not files:
        return
    idx = 0
    for f in files:
        table = pq.read_table(f, columns=["inputs", "targets", "language"])
        for inp, tgt, lang in zip(
            table["inputs"].to_pylist(),
            table["targets"].to_pylist(),
            table["language"].to_pylist(),
        ):
            if lang != "Japanese":
                continue
            idx += 1
            paras = []
            for role_text, is_asst in ((inp or "", False), (tgt or "", True)):
                for p in role_text.splitlines():
                    p = p.strip()
                    if not p:
                        continue
                    if is_asst and (RE_LIST.match(p) or RE_AI.search(p)):
                        continue
                    c = clean_line(p)
                    if c:
                        paras.append(c)
            if paras:
                yield split("aya", str(idx)), paras


def load_aozora(src: Path):
    """Yield (split, paragraphs) for modernized (新字新仮名), verified public-domain Aozora Bunko works."""
    path = src / "aozora/aozorabunko-dedupe-clean.jsonl.gz"
    if not path.is_file():
        return
    with gzip.open(path, "rt", encoding="utf-8") as f:
        for idx, line in enumerate(f):
            row = json.loads(line)
            meta = row.get("meta") or {}
            if (
                meta.get("文字遣い種別") != "新字新仮名"
                or meta.get("作品著作権フラグ") != "なし"
                or meta.get("人物著作権フラグ") != "なし"
            ):
                continue
            work_id = str(meta.get("作品ID") or idx)
            sp = split("aozora", work_id)
            paras = []
            for p in (row.get("text") or "").splitlines():
                c = clean_line(p)
                if c and len(c) >= 6 and is_modern_japanese(c):
                    paras.append(c)
            if paras:
                yield sp, paras


# --- SudachiPy readings & romaji <-> hiragana -----------------------------------------------


def morpheme_hira(m) -> str | None:
    """Hiragana reading for a single Sudachi morpheme, or None if invalid/OOV."""
    surf = m.surface()
    if RE_HIRA_ONLY.fullmatch(surf):
        return surf
    if RE_KATA_ONLY.fullmatch(surf):
        return kata_to_hira(surf)
    rd = m.reading_form()
    if not rd or rd == "*":
        return None
    rd = READING_OVERRIDES.get((surf, rd), rd)
    if not RE_KANA_ONLY.fullmatch(rd):
        return None
    return kata_to_hira(rd)


SMALL_KANA_SET = set("ぁぃぅぇぉゃゅょゎ")
SOKUON_CONSONANTS = set("bcdfghjklmpqrstvwxyz") - {"n"}

DIGRAPH_ROMAJI = {
    "きゃ": "kya",
    "きゅ": "kyu",
    "きょ": "kyo",
    "きぃ": "kyi",
    "きぇ": "kye",
    "ぎゃ": "gya",
    "ぎゅ": "gyu",
    "ぎょ": "gyo",
    "ぎぃ": "gyi",
    "ぎぇ": "gye",
    "しゃ": "sha",
    "しゅ": "shu",
    "しょ": "sho",
    "しぃ": "syi",
    "しぇ": "she",
    "じゃ": "ja",
    "じゅ": "ju",
    "じょ": "jo",
    "じぃ": "jyi",
    "じぇ": "je",
    "ちゃ": "cha",
    "ちゅ": "chu",
    "ちょ": "cho",
    "ちぃ": "tyi",
    "ちぇ": "che",
    "ぢゃ": "dya",
    "ぢゅ": "dyu",
    "ぢょ": "dyo",
    "ぢぃ": "dyi",
    "ぢぇ": "dye",
    "にゃ": "nya",
    "にゅ": "nyu",
    "にょ": "nyo",
    "にぃ": "nyi",
    "にぇ": "nye",
    "ひゃ": "hya",
    "ひゅ": "hyu",
    "ひょ": "hyo",
    "ひぃ": "hyi",
    "ひぇ": "hye",
    "びゃ": "bya",
    "びゅ": "byu",
    "びょ": "byo",
    "びぃ": "byi",
    "びぇ": "bye",
    "ぴゃ": "pya",
    "ぴゅ": "pyu",
    "ぴょ": "pyo",
    "ぴぃ": "pyi",
    "ぴぇ": "pye",
    "みゃ": "mya",
    "みゅ": "myu",
    "みょ": "myo",
    "みぃ": "myi",
    "みぇ": "mye",
    "りゃ": "rya",
    "りゅ": "ryu",
    "りょ": "ryo",
    "りぃ": "ryi",
    "りぇ": "rye",
    "ふぁ": "fa",
    "ふぃ": "fi",
    "ふぇ": "fe",
    "ふぉ": "fo",
    "ふゅ": "fyu",
    "ふゃ": "fya",
    "ふょ": "fyo",
    "うぁ": "wha",
    "うぃ": "wi",
    "うぇ": "we",
    "うぉ": "who",
    "ゔぁ": "va",
    "ゔぃ": "vi",
    "ゔぇ": "ve",
    "ゔぉ": "vo",
    "ゔゅ": "vyu",
    "ゔゃ": "vya",
    "ゔょ": "vyo",
    "てゃ": "tha",
    "てぃ": "thi",
    "てゅ": "thu",
    "てぇ": "the",
    "てょ": "tho",
    "でゃ": "dha",
    "でぃ": "dhi",
    "でゅ": "dhu",
    "でぇ": "dhe",
    "でょ": "dho",
    "とぁ": "twa",
    "とぃ": "twi",
    "とぅ": "twu",
    "とぇ": "twe",
    "とぉ": "two",
    "どぁ": "dwa",
    "どぃ": "dwi",
    "どぅ": "dwu",
    "どぇ": "dwe",
    "どぉ": "dwo",
    "つぁ": "tsa",
    "つぃ": "tsi",
    "つぇ": "tse",
    "つぉ": "tso",
    "くぁ": "kwa",
    "くぃ": "kwi",
    "くぅ": "kwu",
    "くぇ": "kwe",
    "くぉ": "kwo",
    "ぐぁ": "gwa",
    "ぐぃ": "gwi",
    "ぐぅ": "gwu",
    "ぐぇ": "gwe",
    "ぐぉ": "gwo",
    "すぁ": "swa",
    "すぃ": "swi",
    "すぅ": "swu",
    "すぇ": "swe",
    "すぉ": "swo",
    "ずぁ": "zwa",
    "ずぃ": "zwi",
    "ずぅ": "zwu",
    "ずぇ": "zwe",
    "ずぉ": "zwo",
    "いぇ": "ye",
}

MONOGRAPH_ROMAJI = {
    "あ": "a",
    "い": "i",
    "う": "u",
    "え": "e",
    "お": "o",
    "か": "ka",
    "き": "ki",
    "く": "ku",
    "け": "ke",
    "こ": "ko",
    "が": "ga",
    "ぎ": "gi",
    "ぐ": "gu",
    "げ": "ge",
    "ご": "go",
    "さ": "sa",
    "し": "shi",
    "す": "su",
    "せ": "se",
    "そ": "so",
    "ざ": "za",
    "じ": "ji",
    "ず": "zu",
    "ぜ": "ze",
    "ぞ": "zo",
    "た": "ta",
    "ち": "chi",
    "つ": "tsu",
    "て": "te",
    "と": "to",
    "だ": "da",
    "ぢ": "di",
    "づ": "du",
    "で": "de",
    "ど": "do",
    "な": "na",
    "に": "ni",
    "ぬ": "nu",
    "ね": "ne",
    "の": "no",
    "は": "ha",
    "ひ": "hi",
    "ふ": "fu",
    "へ": "he",
    "ほ": "ho",
    "ば": "ba",
    "び": "bi",
    "ぶ": "bu",
    "べ": "be",
    "ぼ": "bo",
    "ぱ": "pa",
    "ぴ": "pi",
    "ぷ": "pu",
    "ぺ": "pe",
    "ぽ": "po",
    "ま": "ma",
    "み": "mi",
    "む": "mu",
    "め": "me",
    "も": "mo",
    "や": "ya",
    "ゆ": "yu",
    "よ": "yo",
    "ら": "ra",
    "り": "ri",
    "る": "ru",
    "れ": "re",
    "ろ": "ro",
    "わ": "wa",
    "を": "wo",
    "ゔ": "vu",
    "ー": "-",
    "ぁ": "xa",
    "ぃ": "xi",
    "ぅ": "xu",
    "ぇ": "xe",
    "ぉ": "xo",
    "ゃ": "xya",
    "ゅ": "xyu",
    "ょ": "xyo",
    "ゎ": "xwa",
    "っ": "xtu",
}


def tokenize_mora(hira: str) -> list[str]:
    moras = []
    i, n = 0, len(hira)
    while i < n:
        if i + 1 < n and hira[i + 1] in SMALL_KANA_SET:
            moras.append(hira[i : i + 2])
            i += 2
        else:
            moras.append(hira[i])
            i += 1
    return moras


def _peek_romaji(hira: str, idx: int) -> str | None:
    if idx >= len(hira):
        return None
    if hira[idx] == "ん":
        return "n"
    if hira[idx] == "っ":
        return "xtu"
    if idx + 1 < len(hira) and hira[idx : idx + 2] in DIGRAPH_ROMAJI:
        return DIGRAPH_ROMAJI[hira[idx : idx + 2]]
    return MONOGRAPH_ROMAJI.get(hira[idx])


def hira_to_romaji(hira: str) -> str | None:
    out = []
    i, n = 0, len(hira)
    while i < n:
        ch = hira[i]
        if ch == "っ":
            nxt = _peek_romaji(hira, i + 1)
            if nxt and nxt[0] in SOKUON_CONSONANTS:
                out.append(nxt[0])
            else:
                out.append("xtu")
            i += 1
            continue
        if ch == "ん":
            nxt = _peek_romaji(hira, i + 1)
            out.append("nn" if (not nxt or nxt[0] in "aiueoyn'-") else "n")
            i += 1
            continue
        if i + 1 < n and hira[i : i + 2] in DIGRAPH_ROMAJI:
            out.append(DIGRAPH_ROMAJI[hira[i : i + 2]])
            i += 2
            continue
        if ch in MONOGRAPH_ROMAJI:
            out.append(MONOGRAPH_ROMAJI[ch])
            i += 1
            continue
        return None
    return "".join(out)


# Build inverse romaji -> hiragana table (Hepburn + Kunrei + small kana + Mozc variants)
def _build_romaji_table() -> dict[str, str]:
    tbl: dict[str, str] = {}
    for k, v in MONOGRAPH_ROMAJI.items():
        tbl[v] = k
    for k, v in DIGRAPH_ROMAJI.items():
        tbl[v] = k
    # Common Kunrei, small-kana l*, and Mozc alternate spellings
    tbl.update(
        {
            "si": "し",
            "ti": "ち",
            "tu": "つ",
            "hu": "ふ",
            "zi": "じ",
            "sya": "しゃ",
            "syu": "しゅ",
            "syo": "しょ",
            "sye": "しぇ",
            "tya": "ちゃ",
            "tyu": "ちゅ",
            "tyo": "ちょ",
            "tye": "ちぇ",
            "zya": "じゃ",
            "zyu": "じゅ",
            "zyo": "じょ",
            "zye": "じぇ",
            "zyi": "じぃ",
            "jya": "じゃ",
            "jyu": "じゅ",
            "jyo": "じょ",
            "cya": "ちゃ",
            "cyu": "ちゅ",
            "cyo": "ちょ",
            "cyi": "ちぃ",
            "cye": "ちぇ",
            "ca": "か",
            "cu": "く",
            "co": "こ",
            "ci": "し",
            "ce": "せ",
            "qa": "くぁ",
            "qi": "くぃ",
            "qu": "く",
            "qe": "くぇ",
            "qo": "くぉ",
            "la": "ぁ",
            "li": "ぃ",
            "lu": "ぅ",
            "le": "ぇ",
            "lo": "ぉ",
            "lya": "ゃ",
            "lyu": "ゅ",
            "lyo": "ょ",
            "lwa": "ゎ",
            "ltu": "っ",
            "ltsu": "っ",
            "xtsu": "っ",
            "lka": "ゕ",
            "xka": "ゕ",
            "lke": "ゖ",
            "xke": "ゖ",
            "nn": "ん",
            "n'": "ん",
            "xn": "ん",
            "yi": "い",
            "wu": "う",
            "whu": "う",
            "whi": "うぃ",
            "whe": "うぇ",
        }
    )
    return tbl


ROMAJI_TO_HIRA = _build_romaji_table()
ROMAJI_PREFIXES = {k[:i] for k in ROMAJI_TO_HIRA for i in range(1, len(k))}


def romaji_to_hira(rom: str, flush_trailing_n: bool = True) -> str:
    """Convert ASCII romaji to hiragana via Mozc-like FSM; keeps unconverted ASCII letters."""
    out = []
    buf = ""
    for ch in rom.lower():
        if ch == "-":
            if buf == "n":
                out.append("ん")
                buf = ""
            elif buf:
                out.append(buf)
                buf = ""
            out.append("ー")
            continue
        if buf == "n":
            if ch in ("n", "'"):
                out.append("ん")
                buf = ""
                continue
            if ch not in "aiueoy":
                out.append("ん")
                buf = ""
                # fall through to process ch
        # Double consonant sokuon (including tch -> っch)
        if buf and buf == ch and ch in SOKUON_CONSONANTS:
            out.append("っ")
            continue
        if buf == "t" and ch == "c":
            out.append("っ")
            buf = "c"
            continue
        cand = buf + ch
        if cand in ROMAJI_TO_HIRA:
            out.append(ROMAJI_TO_HIRA[cand])
            buf = ""
        elif cand in ROMAJI_PREFIXES:
            buf = cand
        else:
            if buf:
                if buf == "n":
                    out.append("ん")
                else:
                    out.append(buf)
                buf = ""
            if ch in ROMAJI_TO_HIRA:
                out.append(ROMAJI_TO_HIRA[ch])
            elif ch in ROMAJI_PREFIXES:
                buf = ch
            else:
                out.append(ch)
    if buf == "n" and flush_trailing_n:
        out.append("ん")
    elif buf:
        out.append(buf)
    return "".join(out)


# --- realistic typos for <T> training -------------------------------------------------------

QWERTY_NEIGHBORS = {
    "q": "wa",
    "w": "qesa",
    "e": "wrdsw",
    "r": "etfd",
    "t": "rygf",
    "y": "tuhg",
    "u": "yijh",
    "i": "uokj",
    "o": "iplk",
    "p": "ol",
    "a": "qwsz",
    "s": "awedxz",
    "d": "serfcx",
    "f": "drtgvc",
    "g": "ftyhbv",
    "h": "gyujnb",
    "j": "huikmn",
    "k": "jiolm",
    "l": "kop",
    "z": "asx",
    "x": "zsdc",
    "c": "xdfv",
    "v": "cfgb",
    "b": "vghn",
    "n": "bhjm",
    "m": "njk",
}

DAKUTEN_ROMAJI = {
    "k": ["g"],
    "g": ["k"],
    "s": ["z"],
    "z": ["s"],
    "t": ["d"],
    "d": ["t"],
    "h": ["b", "p"],
    "b": ["h", "p"],
    "p": ["b", "h"],
    "f": ["b", "p"],
}

# Kana-level dakuten / handakuten & small/large kana confusions (mobile flick / kana slips)
KANA_DAKUTEN = {}
for _a, _b in [
    ("か", "が"),
    ("き", "ぎ"),
    ("く", "ぐ"),
    ("け", "げ"),
    ("こ", "ご"),
    ("さ", "ざ"),
    ("し", "じ"),
    ("す", "ず"),
    ("せ", "ぜ"),
    ("そ", "ぞ"),
    ("た", "だ"),
    ("ち", "ぢ"),
    ("つ", "づ"),
    ("て", "で"),
    ("と", "ど"),
    ("う", "ゔ"),
]:
    KANA_DAKUTEN.setdefault(_a, []).append(_b)
    KANA_DAKUTEN.setdefault(_b, []).append(_a)
for _h, _b, _p in [
    ("は", "ば", "ぱ"),
    ("ひ", "び", "ぴ"),
    ("ふ", "ぶ", "ぷ"),
    ("へ", "べ", "ぺ"),
    ("ほ", "ぼ", "ぽ"),
]:
    KANA_DAKUTEN[_h] = [_b, _p]
    KANA_DAKUTEN[_b] = [_h, _p]
    KANA_DAKUTEN[_p] = [_h, _b]

KANA_SMALL_SWAP = {}
for _big, _sm in [
    ("あ", "ぁ"),
    ("い", "ぃ"),
    ("う", "ぅ"),
    ("え", "ぇ"),
    ("お", "ぉ"),
    ("や", "ゃ"),
    ("ゆ", "ゅ"),
    ("よ", "ょ"),
    ("つ", "っ"),
    ("わ", "ゎ"),
]:
    KANA_SMALL_SWAP[_big] = _sm
    KANA_SMALL_SWAP[_sm] = _big


def inject_romaji_typo(rng, keys: str) -> str | None:
    if len(keys) < 3:
        return None
    kind = rng.choices(
        ["slip", "swap", "omit", "double", "dakuten"], [35, 15, 20, 15, 15]
    )[0]
    if kind == "slip":
        idxs = [i for i, c in enumerate(keys) if c in QWERTY_NEIGHBORS]
        if not idxs:
            return None
        i = rng.choice(idxs)
        return keys[:i] + rng.choice(QWERTY_NEIGHBORS[keys[i]]) + keys[i + 1 :]
    if kind == "swap":
        idxs = [
            i
            for i in range(len(keys) - 1)
            if keys[i] != keys[i + 1] and keys[i].isalpha() and keys[i + 1].isalpha()
        ]
        if not idxs:
            return None
        i = rng.choice(idxs)
        return keys[:i] + keys[i + 1] + keys[i] + keys[i + 2 :]
    if kind == "omit":
        idxs = [i for i in range(1, len(keys)) if keys[i] in "aiueo"]
        if not idxs:
            return None
        i = rng.choice(idxs)
        return keys[:i] + keys[i + 1 :]
    if kind == "double":
        idxs = [i for i, c in enumerate(keys) if c.isalpha()]
        if not idxs:
            return None
        i = rng.choice(idxs)
        return keys[:i] + keys[i] + keys[i:]
    # dakuten
    cands = []
    i = 0
    while i < len(keys):
        if keys[i : i + 2] in ("sh", "ch"):
            cands.append((i, i + 2, "j"))
            i += 2
        elif keys[i : i + 2] == "ts":
            cands.append((i, i + 2, "z"))
            i += 2
        elif keys[i] == "j":
            cands.append((i, i + 1, "sh"))
            i += 1
        elif keys[i] in DAKUTEN_ROMAJI:
            for rep in DAKUTEN_ROMAJI[keys[i]]:
                cands.append((i, i + 1, rep))
            i += 1
        else:
            i += 1
    if not cands:
        return None
    s, e, rep = rng.choice(cands)
    return keys[:s] + rep + keys[e:]


def noisy_hira(rng, hira: str) -> str:
    """Produce a realistic noisy hiragana (+ optional unconverted ASCII) input for HIRA."""
    if len(hira) >= 2 and rng.random() < 0.65:
        rom = hira_to_romaji(hira)
        if rom:
            bad = inject_romaji_typo(rng, rom)
            if bad and bad != rom:
                if len(bad) >= 6 and rng.random() < 0.1:
                    bad2 = inject_romaji_typo(rng, bad)
                    if bad2:
                        bad = bad2
                out = romaji_to_hira(bad)
                if out and out != hira:
                    return out
    # Kana-level noise (dakuten, small-kana, omit っ/ん/ー, swap)
    if len(hira) >= 2:
        mode = rng.choice(["dakuten", "small", "omit", "swap"])
        if mode == "dakuten":
            idxs = [i for i, c in enumerate(hira) if c in KANA_DAKUTEN]
            if idxs:
                i = rng.choice(idxs)
                return hira[:i] + rng.choice(KANA_DAKUTEN[hira[i]]) + hira[i + 1 :]
        elif mode == "small":
            idxs = [i for i, c in enumerate(hira) if c in KANA_SMALL_SWAP]
            if idxs:
                i = rng.choice(idxs)
                return hira[:i] + KANA_SMALL_SWAP[hira[i]] + hira[i + 1 :]
        elif mode == "omit":
            idxs = [i for i, c in enumerate(hira) if c in ("っ", "ん", "ー")]
            if idxs:
                i = rng.choice(idxs)
                return hira[:i] + hira[i + 1 :]
        elif mode == "swap":
            idxs = [i for i in range(len(hira) - 1) if hira[i] != hira[i + 1]]
            if idxs:
                i = rng.choice(idxs)
                return hira[:i] + hira[i + 1] + hira[i] + hira[i + 2 :]
    return hira


def partial_romaji_tail(rng, hira: str) -> str:
    """Hiragana up to the last mora + leading 1-2 ASCII romaji chars of the last mora (にほんg -> 日本語)."""
    moras = tokenize_mora(hira)
    if not moras:
        return hira
    last = moras[-1]
    rom = hira_to_romaji(last)
    if not rom or len(rom) < 2 or not rom[0].isalpha():
        return hira
    cut = rng.randint(1, min(2, len(rom) - 1))
    return "".join(moras[:-1]) + rom[:cut]


def prefix_hira(rng, hira: str) -> str | None:
    """2-5 mora prefix of HIRA for predictive completion (aligned with make_sets.py)."""
    moras = tokenize_mora(hira)
    if len(moras) < 4:
        return None
    max_p = min(5, len(moras) - 2)
    if max_p < 2:
        return None
    p = rng.randint(2, max_p)
    pref = "".join(moras[:p])
    if pref.endswith("っ"):
        return None
    return pref
