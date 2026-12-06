"""Makes the Japanese harness's sets (#565) from held-out, openly licensed text (strict zero-NC, zero-GPL).

  make_sets.py SRC_DIR OUT_DIR [--dev] [--mozc-words PATH] [--exclude-corpus CORPUS_DIR]

SRC_DIR holds the downloaded open Japanese sources:
  - jawikinews-20261101.xml.bz2                 (CC BY 2.5; newest 200 test, next 400 dev, rest train)
  - tatoeba/jpn_sentences_detailed-*.tsv.bz2    (CC BY 2.0 FR; deterministic md5 split on normalized text)
  - oasst2/2023-11-05_oasst2_all.messages.jsonl.gz (Apache-2.0; deterministic md5 split by tree id)
  - wikimisc/jawikivoyage-20261101.xml.bz2      (CC BY-SA 4.0; deterministic md5 split by page id)
  - wikimisc/jawikibooks-20261101.xml.bz2       (CC BY-SA 4.0; deterministic md5 split by page id)
  - wikipedia/20231101.ja/*.parquet             (CC BY-SA 4.0; deterministic md5 split by article id)

Each set is a TSV of `context<TAB>keys<TAB>target<TAB>note` (matching android/test/chinese-lm/):
  - context: up to 64 chars of preceding text (UTF-8, single line, no tabs)
  - keys:    ASCII romaji keystrokes typed (empty for next-*)
  - target:  intended Japanese output text
  - note:    space-separated Sudachi morphemes (sent-*/long-*), variant/typo kind, or extra metadata

Seed 565 (dev: 5650); identical inputs produce byte-identical sets. Uses SudachiPy (Apache-2.0) for
tokenization, bunsetsu boundary detection, POS tags, and reading generation (zero GPL tools).
"""

import bz2
import gzip
import hashlib
import html
import itertools
import json
import random
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

import mwparserfromhell
import sudachipy

CONTEXT = 64  # characters of preceding text kept before an item

# Per 10,000 documents: (test, dev). Stage 2b's corpus builder MUST use the exact same split() and HELD
# table so training never sees any dev or test document (zero leakage).
HELD = {
    "tatoeba": (500, 500),  # 5 % test, 5 % dev, 90 % train
    "oasst2": (1500, 1500),  # 15 % test, 15 % dev, 70 % train
    "wikivoyage": (300, 300),  # 3 % test, 3 % dev, 94 % train
    "wikibooks": (300, 300),  # 3 % test, 3 % dev, 94 % train
    "wikipedia": (100, 100),  # 1 % test, 1 % dev, 98 % train
}

CHAT_QUOTA = {
    "tatoeba": 0.65,
    "oasst2": 0.25,
    "wikivoyage": 0.10,
}

# Character classes
RE_JA_CHAR = re.compile(r"[\u3040-\u309f\u30a0-\u30ff\u4e00-\u9fff]")
RE_KANJI = re.compile(r"[\u4e00-\u9fff]")
RE_HIRA_ONLY = re.compile(r"^[\u3041-\u3096ー]+$")
RE_KATA_CHAR = re.compile(r"[\u30a1-\u30f6]")
RE_KATA_ONLY = re.compile(r"^[\u30a1-\u30f6ー]+$")
RE_KANA_ONLY = re.compile(r"^[\u3041-\u3096\u30a1-\u30f6ー]+$")
RE_JA_CLAUSE = re.compile(r"[\u3041-\u3096\u30a1-\u30f6\u4e00-\u9fffー々〆]+")
RE_PRECEDING_ALNUM = re.compile(r"[0-9A-Za-z０-９Ａ-Ｚａ-ｚ]")
RE_NORM_STRIP = re.compile(
    r"[\s。、．，,.!！?？「」『』（）()［］\[\]・…―〜～：:；;\"'‘’“”\-_/]+"
)
RE_BAD = re.compile(r"https?:|www\.|[`{}<>|@#\\^~_\[\]=*]|\.\w{2,4}/")
RE_REF = re.compile(
    r"<ref[^>]*>.*?</ref>|<ref[^/>]*/>|<!--.*?-->", re.DOTALL | re.IGNORECASE
)
RE_TAG = re.compile(r"<[^>]+>")
RE_WS = re.compile(r"\s+")

# Sudachi reading overrides where dictionary pronunciation diverges from standard IME typing.
READING_OVERRIDES = {
    ("言う", "ユウ"): "イウ",
    ("私", "ワタクシ"): "ワタシ",
}

# Expressions that Japanese authors intentionally write in hiragana despite kanji homophones existing;
# tests that an IME does not over-convert everyday hiragana to stiff/rare kanji.
HIRAGANA_STAY_WORDS = {
    "ありがとう",
    "ありがとうございます",
    "ください",
    "くださる",
    "できる",
    "できた",
    "できます",
    "できない",
    "わかる",
    "わかった",
    "わかります",
    "わからない",
    "いろいろ",
    "かわいい",
    "きれい",
    "とても",
    "やっぱり",
    "やはり",
    "すでに",
    "さらに",
    "すべて",
    "まったく",
    "ほとんど",
    "おそらく",
    "もちろん",
    "ぜひ",
    "ただ",
    "まだ",
    "あまり",
    "すごく",
    "ちょっと",
    "ずっと",
    "しっかり",
    "ゆっくり",
    "はっきり",
    "きっかけ",
    "すみません",
    "ごめんなさい",
    "こんにちは",
    "おはよう",
    "おはようございます",
    "こんばんは",
    "よろしく",
    "よろしくお願いします",
    "たとえば",
    "つまり",
    "しかし",
    "けれども",
    "けれど",
    "なぜ",
    "どこ",
    "だれ",
    "いつ",
    "みんな",
    "こども",
    "ともだち",
    "おいしい",
    "うれしい",
    "たのしい",
    "すばらしい",
    "おもしろい",
    "めずらしい",
    "むずかしい",
    "やさしい",
    "たくさん",
    "すこし",
    "ほんとう",
    "だいじょうぶ",
    "いっしょ",
    "こと",
    "とき",
    "ところ",
    "もの",
    "ため",
    "ほど",
    "など",
    "まず",
    "すぐ",
    "よく",
    "なお",
    "もし",
    "あなた",
    "わたし",
    "おねがい",
    "ほしい",
    "みたい",
    "らしい",
    "とおり",
    "ばかり",
    "くらい",
    "ぐらい",
    "ながら",
    "および",
    "ならびに",
    "または",
    "もしくは",
    "すなわち",
    "あるいは",
    "いわゆる",
    "あらゆる",
    "おける",
    "ついて",
    "よって",
    "とって",
    "おいて",
    "むけて",
    "かけて",
    "わたって",
    "めぐって",
    "ともなって",
    "もとづく",
    "かかわる",
    "かかわらず",
    "しまう",
    "しまった",
    "しまいます",
    "もらう",
    "もらった",
    "くれる",
    "くれた",
    "あげる",
    "あげた",
    "やすい",
    "にくい",
    "ように",
    "ような",
    "まるで",
    "けっして",
    "かならず",
    "たしか",
    "どうやら",
    "そもそも",
    "ちなみに",
    "ついでに",
    "さすがに",
    "わざわざ",
    "わざと",
    "せっかく",
    "あいかわらず",
    "とりあえず",
    "とにかく",
    "なるほど",
    "もっとも",
    "むしろ",
    "かえって",
    "ところが",
    "それでも",
    "それで",
    "だから",
    "なので",
    "そして",
    "しかも",
    "ただし",
    "ゆえに",
    "したがって",
    "ところで",
}

# Standard Hepburn kana -> romaji table aligned with engines/mozc/src/data/preedit/romanji-hiragana.tsv.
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
    "ゐ": "wyi",
    "ゑ": "wye",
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

KUNREI_MAP = {
    "しゃ": "sya",
    "しゅ": "syu",
    "しょ": "syo",
    "し": "si",
    "じゃ": "zya",
    "じゅ": "zyu",
    "じょ": "zyo",
    "じ": "zi",
    "ちゃ": "tya",
    "ちゅ": "tyu",
    "ちょ": "tyo",
    "ち": "ti",
    "つ": "tu",
    "ふ": "hu",
}

SMALL_KANA_MAP = {
    "ぁ": ("la", "xa"),
    "ぃ": ("li", "xi"),
    "ぅ": ("lu", "xu"),
    "ぇ": ("le", "xe"),
    "ぉ": ("lo", "xo"),
    "ゃ": ("lya", "xya"),
    "ゅ": ("lyu", "xyu"),
    "ょ": ("lyo", "xyo"),
}

SOKUON_CONSONANTS = set("bcdfghjklmpqrstvwxyz") - {"n"}

# QWERTY adjacency map for realistic keyboard typos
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

DAKUTEN_SWAPS = {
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

SMALL_KANA_SET = set("ぁぃぅぇぉゃゅょゎ")

# Content-word POS categories that start a new Japanese bunsetsu (自立語)
BUNSETSU_HEAD_POS = {
    "名詞",
    "代名詞",
    "動詞",
    "形容詞",
    "形状詞",
    "副詞",
    "連体詞",
    "接続詞",
    "感動詞",
    "接頭辞",
}


def split(source: str, key: str) -> str:
    test_n, dev_n = HELD[source]
    h = int(hashlib.md5(f"{source}:{key}".encode()).hexdigest()[:8], 16) % 10000
    return "test" if h < test_n else "dev" if h < test_n + dev_n else "train"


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


def strip_wikitext(body: str) -> list[str]:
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


def load_jawikinews(path: Path) -> dict[str, list[tuple[int, str, list[str]]]]:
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


def norm_dedup_key(s: str) -> str:
    """Punctuation- and whitespace-stripped normalized form for train/dev/test deduplication."""
    return RE_NORM_STRIP.sub("", s)


def _add_train_norms(norms: set[str], text: str) -> None:
    nk = norm_dedup_key(text)
    if len(nk) >= 4:
        norms.add(nk)
    for m in RE_JA_CLAUSE.finditer(text):
        c = m.group(0)
        if len(c) >= 4:
            norms.add(c)


def load_tatoeba(
    src: Path, target_split: str, train_norms: set[str]
) -> list[tuple[str, tuple[str, str, str]]]:
    files = sorted((src / "tatoeba").glob("jpn_sentences_detailed*.tsv.bz2"))
    if not files:
        raise SystemExit(f"missing tatoeba export in {src / 'tatoeba'}")
    out, seen = [], set()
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
            # Hash on punctuation-stripped normalized text (not Tatoeba ID) so punctuation variants
            # and duplicate IDs always land in the same split (zero train/dev/test text leakage).
            sp = split("tatoeba", nk)
            if sp == target_split:
                author = (
                    parts[3]
                    if len(parts) > 3 and parts[3] and parts[3] != r"\N"
                    else "anonymous"
                )
                out.append((c, ("tatoeba", parts[0], author)))
            elif sp == "train":
                _add_train_norms(train_norms, c)
    return out


def load_oasst2(
    src: Path, target_split: str, train_norms: set[str]
) -> list[tuple[str, tuple[str, str, str]]]:
    path = src / "oasst2/2023-11-05_oasst2_all.messages.jsonl.gz"
    if not path.is_file():
        raise SystemExit(f"missing oasst2 at {path}")
    out = []
    with gzip.open(path, "rt", encoding="utf-8") as f:
        for line in f:
            row = json.loads(line)
            if row.get("lang") != "ja" or row.get("deleted"):
                continue
            tree_id = str(row["message_tree_id"])
            sp = split("oasst2", tree_id)
            if sp not in (target_split, "train"):
                continue
            for p in row.get("text", "").splitlines():
                c = clean_line(p)
                if not c:
                    continue
                if sp == target_split:
                    out.append((c, ("oasst2", tree_id, "")))
                else:
                    _add_train_norms(train_norms, c)
    return out


def load_wikimisc(
    src: Path, name: str, target_split: str, train_norms: set[str]
) -> list[tuple[str, tuple[str, str, str]]]:
    files = sorted((src / "wikimisc").glob(f"ja{name}-*.xml.bz2"))
    if not files:
        return []
    ns = "{http://www.mediawiki.org/xml/export-0.11/}"
    out = []
    with bz2.open(files[-1], "rb") as f:
        for _, el in ET.iterparse(f):
            if el.tag != ns + "page":
                continue
            if el.findtext(f"{ns}ns") == "0" and el.find(f"{ns}redirect") is None:
                pid = el.findtext(f"{ns}id") or ""
                sp = split(name, pid)
                if sp in (target_split, "train"):
                    title = el.findtext(f"{ns}title") or ""
                    text = el.findtext(f"{ns}revision/{ns}text") or ""
                    ps = strip_wikitext(html.unescape(text))
                    if sp == target_split:
                        for p in ps:
                            out.append((p, (name, pid, title)))
                    else:
                        for p in ps:
                            _add_train_norms(train_norms, p)
            el.clear()
    return out


def load_wikipedia(
    src: Path, target_split: str, max_docs: int = 800
) -> list[tuple[str, tuple[str, str, str]]]:
    files = sorted((src / "wikipedia/20231101.ja").glob("*.parquet"))
    if not files:
        return []
    import pyarrow.parquet as pq

    out = []
    docs = 0
    for f in files:
        table = pq.read_table(f, columns=["id", "title", "text"])
        ids = table["id"].to_pylist()
        titles = table["title"].to_pylist()
        texts = table["text"].to_pylist()
        for doc_id, title, text in zip(ids, titles, texts):
            if split("wikipedia", str(doc_id)) != target_split:
                continue
            docs += 1
            prov = ("wikipedia", str(doc_id), title or "")
            for p in text.split("\n"):
                c = clean_line(p)
                if c and len(c) >= 15:
                    out.append((c, prov))
            if docs >= max_docs:
                return out
    return out


def tokenize_mora(hira: str) -> list[str]:
    """Split a hiragana string into moras (base char + optional trailing small kana)."""
    moras = []
    i = 0
    n = len(hira)
    while i < n:
        if i + 1 < n and hira[i + 1] in SMALL_KANA_SET:
            moras.append(hira[i : i + 2])
            i += 2
        else:
            moras.append(hira[i])
            i += 1
    return moras


def hira_to_romaji(hira: str, style: str = "hepburn") -> str | None:
    """Convert hiragana (plus ー) to Mozc-compatible ASCII romaji, or None if unmappable."""
    out = []
    i = 0
    n = len(hira)
    while i < n:
        ch = hira[i]
        # Handle sokuon っ
        if ch == "っ":
            if i + 1 < n:
                nxt_rom = _peek_romaji(hira, i + 1, style)
                if nxt_rom and nxt_rom[0] in SOKUON_CONSONANTS:
                    out.append(nxt_rom[0])
                    i += 1
                    continue
            out.append("xtu")
            i += 1
            continue
        # Handle nasal ん
        if ch == "ん":
            if i + 1 >= n:
                out.append("nn")
            else:
                nxt_rom = _peek_romaji(hira, i + 1, style)
                if not nxt_rom or nxt_rom[0] in "aiueoyn'-":
                    out.append("nn")
                else:
                    out.append("n")
            i += 1
            continue
        # Digraphs
        if i + 1 < n and hira[i : i + 2] in DIGRAPH_ROMAJI:
            dg = hira[i : i + 2]
            if style == "kunrei" and dg in KUNREI_MAP:
                out.append(KUNREI_MAP[dg])
            else:
                out.append(DIGRAPH_ROMAJI[dg])
            i += 2
            continue
        if style == "kunrei" and ch in KUNREI_MAP:
            out.append(KUNREI_MAP[ch])
            i += 1
            continue
        if ch in MONOGRAPH_ROMAJI:
            out.append(MONOGRAPH_ROMAJI[ch])
            i += 1
            continue
        return None
    return "".join(out)


def _peek_romaji(hira: str, idx: int, style: str) -> str | None:
    if idx >= len(hira):
        return None
    if hira[idx] == "ん":
        return "n"
    if hira[idx] == "っ":
        return "xtu"
    if idx + 1 < len(hira) and hira[idx : idx + 2] in DIGRAPH_ROMAJI:
        dg = hira[idx : idx + 2]
        return (
            KUNREI_MAP[dg]
            if style == "kunrei" and dg in KUNREI_MAP
            else DIGRAPH_ROMAJI[dg]
        )
    ch = hira[idx]
    if style == "kunrei" and ch in KUNREI_MAP:
        return KUNREI_MAP[ch]
    return MONOGRAPH_ROMAJI.get(ch)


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


def analyze_clause(tokenizer, clause: str):
    """Return (morphemes, hira_reading, romaji, bunsetsu_count) or None if unmappable."""
    ms = list(tokenizer.tokenize(clause, sudachipy.SplitMode.B))
    if not ms:
        return None
    surfaces = []
    hira_parts = []
    bunsetsu = 0
    for idx, m in enumerate(ms):
        h = morpheme_hira(m)
        if not h:
            return None
        surfaces.append(m.surface())
        hira_parts.append(h)
        pos = m.part_of_speech()
        # A content word (自立語) starts a new bunsetsu, except non-independent auxiliaries/verbs (非自立可能)
        if idx == 0 or (pos[0] in BUNSETSU_HEAD_POS and pos[1] != "非自立可能"):
            bunsetsu += 1
    hira = "".join(hira_parts)
    rom = hira_to_romaji(hira)
    if not rom or not rom.isascii():
        return None
    return surfaces, hira, rom, bunsetsu


def mix(lists: dict[str, list], quota: dict[str, float]) -> list:
    at = {s: 0 for s in lists}
    out = []
    while True:
        left = [s for s in lists if at[s] < len(lists[s])]
        if not left:
            return out
        s = min(left, key=lambda s: (at[s] / quota[s], s))
        out.append(lists[s][at[s]])
        at[s] += 1


def spread(items: list, lo: int, hi: int, key=lambda x: len(x[1])) -> list:
    by = [[it for it in items if key(it) == n] for n in range(lo, hi + 1)]
    return [it for row in itertools.zip_longest(*by) for it in row if it]


def unique(items: list, n: int, key, partial: bool = False) -> list:
    seen, out = set(), []
    for it in items:
        k = key(it)
        if k not in seen:
            seen.add(k)
            out.append(it)
        if len(out) == n:
            return out
    if partial:
        return out
    raise SystemExit(f"only {len(out)} items for a set of {n}")


def extract_clauses(
    rng,
    tokenizer,
    docs: list[tuple[str, tuple[str, str, str]]],
    lo: int,
    hi: int,
    b_lo: int,
    b_hi: int,
    train_norms: set[str],
):
    out = []
    for text, prov in docs:
        for m in RE_JA_CLAUSE.finditer(text):
            start = m.start()
            # Skip clause fragments immediately preceded by an ASCII/fullwidth digit or ASCII letter
            # (e.g. "17日間", "5人", "８時") where counter readings depend on the stripped number.
            if start > 0 and RE_PRECEDING_ALNUM.fullmatch(text[start - 1]):
                continue
            c = m.group(0)
            if not (lo <= len(c) <= hi):
                continue
            if not RE_KANJI.search(c) and not RE_KATA_CHAR.search(c):
                continue
            if norm_dedup_key(c) in train_norms:
                continue
            res = analyze_clause(tokenizer, c)
            if not res:
                continue
            surfaces, hira, rom, bunsetsu = res
            if not (b_lo <= bunsetsu <= b_hi):
                continue
            ctx = text[max(0, start - CONTEXT) : start]
            out.append((ctx, c, rom, " ".join(surfaces), hira, prov))
    rng.shuffle(out)
    return out


def extract_predict(rng, tokenizer, docs: list[tuple[str, tuple[str, str, str]]]):
    """Complete content words (SplitMode.C) with >= 4 moras, typed as 2-5 mora prefix without Space."""
    out = []
    for text, prov in docs:
        ms = list(tokenizer.tokenize(text, sudachipy.SplitMode.C))
        at = 0
        here = []
        for m in ms:
            surf = m.surface()
            pos = m.part_of_speech()
            preceded_by_alnum = at > 0 and bool(
                RE_PRECEDING_ALNUM.fullmatch(text[at - 1])
            )
            # Require complete standalone/dictionary forms for verbs and adjectives (exclude chopped
            # inflected stems like 行わ, 呈し, 仰い, 取り組ん, 遅かっ that no IME offers standalone).
            complete_form = pos[0] not in ("動詞", "形容詞") or (
                len(pos) > 5 and pos[5].startswith(("終止形", "連体形"))
            )
            if (
                not preceded_by_alnum
                and complete_form
                and pos[0] in ("名詞", "動詞", "形容詞", "形状詞", "副詞")
                and pos[1] != "非自立可能"
                and len(surf) >= 2
                and RE_JA_CLAUSE.fullmatch(surf)
                and (RE_KANJI.search(surf) or RE_KATA_ONLY.fullmatch(surf))
            ):
                h = morpheme_hira(m)
                if h:
                    moras = tokenize_mora(h)
                    if len(moras) >= 4:
                        max_p = min(5, len(moras) - 2)
                        if max_p >= 2:
                            p_len = rng.randint(2, max_p)
                            prefix_hira = "".join(moras[:p_len])
                            if not prefix_hira.endswith("っ"):
                                keys = hira_to_romaji(prefix_hira)
                                full_rom = hira_to_romaji(h)
                                if keys and full_rom and len(keys) >= 3:
                                    ctx = text[max(0, at - CONTEXT) : at]
                                    here.append(
                                        (ctx, keys, surf, f"{p_len}m:{full_rom}", prov)
                                    )
            at += len(surf)
        if here:
            out.extend(rng.sample(here, min(3, len(here))))
    rng.shuffle(out)
    return out


def extract_next(
    rng, tokenizer, docs: list[tuple[str, tuple[str, str, str]]], per_text: int
):
    """Next meaningful word after context (empty keys).

    Stores the immediately preceding Sudachi morpheme's `romaji|surface` in the note column so
    jabench (mode=touch) can commit that word via romaji + selectAt() as a real mobile user does,
    giving Mozc's zero-query bigram predictor a valid (history_key, history_value) segment.
    """
    out = []
    for text, prov in docs:
        ms = list(tokenizer.tokenize(text, sudachipy.SplitMode.B))
        at = 0
        here = []
        for idx, m in enumerate(ms):
            surf = m.surface()
            pos = m.part_of_speech()
            if (
                idx > 0
                and at >= 3
                and 2 <= len(surf) <= 8
                and RE_JA_CLAUSE.fullmatch(surf)
                and pos[0]
                in ("名詞", "動詞", "形容詞", "形状詞", "副詞", "接続詞", "助動詞")
            ):
                ctx = text[max(0, at - CONTEXT) : at]
                prev = ms[idx - 1]
                prev_surf = prev.surface()
                prev_hira = morpheme_hira(prev)
                prev_rom = hira_to_romaji(prev_hira) if prev_hira else None
                if (
                    ctx
                    and RE_JA_CHAR.search(ctx[-1])
                    and prev_surf
                    and prev_rom
                    and prev_rom.isascii()
                    and "|" not in prev_surf
                ):
                    here.append((ctx, surf, f"{prev_rom}|{prev_surf}", prov))
            at += len(surf)
        if here:
            out.extend(rng.sample(here, min(per_text, len(here))))
    rng.shuffle(out)
    return out


def extract_katakana(rng, tokenizer, docs: list[tuple[str, tuple[str, str, str]]]):
    out = []
    for text, prov in docs:
        ms = list(tokenizer.tokenize(text, sudachipy.SplitMode.C))
        at = 0
        for m in ms:
            surf = m.surface()
            pos = m.part_of_speech()
            if (
                len(surf) >= 3
                and len(surf) <= 14
                and pos[0] == "名詞"
                and pos[1] != "固有名詞"
                and RE_KATA_ONLY.fullmatch(surf)
                and not surf.startswith("ー")
                and "ーー" not in surf
            ):
                h = kata_to_hira(surf)
                rom = hira_to_romaji(h)
                if rom and rom.isascii():
                    ctx = text[max(0, at - CONTEXT) : at]
                    out.append((ctx, rom, surf, "katakana", prov))
            at += len(surf)
    rng.shuffle(out)
    return out


def extract_proper_nouns(rng, tokenizer, docs: list[tuple[str, tuple[str, str, str]]]):
    out = []
    for text, prov in docs:
        ms = list(tokenizer.tokenize(text, sudachipy.SplitMode.C))
        at = 0
        for m in ms:
            surf = m.surface()
            pos = m.part_of_speech()
            if (
                pos[0] == "名詞"
                and pos[1] == "固有名詞"
                and 2 <= len(surf) <= 10
                and RE_JA_CLAUSE.fullmatch(surf)
                and not RE_HIRA_ONLY.fullmatch(surf)
            ):
                h = morpheme_hira(m)
                if h:
                    rom = hira_to_romaji(h)
                    if rom and rom.isascii():
                        ctx = text[max(0, at - CONTEXT) : at]
                        sub = pos[2] if len(pos) > 2 else "固有名詞"
                        out.append((ctx, rom, surf, sub, prov))
            at += len(surf)
    rng.shuffle(out)
    return out


def extract_hiragana_stay(rng, tokenizer, docs: list[tuple[str, tuple[str, str, str]]]):
    out = []
    for text, prov in docs:
        ms = list(tokenizer.tokenize(text, sudachipy.SplitMode.C))
        at = 0
        for m in ms:
            surf = m.surface()
            if surf in HIRAGANA_STAY_WORDS and RE_HIRA_ONLY.fullmatch(surf):
                rom = hira_to_romaji(surf)
                if rom and rom.isascii():
                    ctx = text[max(0, at - CONTEXT) : at]
                    out.append((ctx, rom, surf, "hiragana-stay", prov))
            at += len(surf)
    rng.shuffle(out)
    return out


def make_romaji_variants(rng, clauses: list[tuple], n_per_kind: int) -> list[tuple]:
    """Stratified romaji variant set: nasal (n/nn/n'), kunrei, small_kana (l/x), sokuon."""
    pool = [x for x in clauses if len(x[1]) <= 16]
    rng.shuffle(pool)

    # 1. nasal
    nasal_rows = []
    for ctx, target, _rom, _note, hira, prov in pool:
        if "ん" not in hira:
            continue
        variant_choice = rng.choice(["n_apos", "nn_cons", "n_end"])
        keys = _apply_nasal_variant(hira, variant_choice)
        if keys:
            nasal_rows.append((ctx, keys, target, f"nasal:{variant_choice}", prov))
    nasal = unique(nasal_rows, n_per_kind, lambda x: x[2], partial=True)

    # 2. kunrei
    kunrei_rows = []
    for ctx, target, hep_rom, _note, hira, prov in pool:
        k_rom = hira_to_romaji(hira, style="kunrei")
        if k_rom and k_rom != hep_rom:
            kunrei_rows.append((ctx, k_rom, target, "kunrei", prov))
    kunrei = unique(kunrei_rows, n_per_kind, lambda x: x[2], partial=True)

    # 3. small_kana
    small_rows = []
    for ctx, target, hep_rom, _note, hira, prov in pool:
        if not any(ch in SMALL_KANA_MAP for ch in hira):
            continue
        pref = rng.choice([0, 1])  # 0 = l*, 1 = x*
        keys = _apply_small_kana_variant(hira, pref)
        if keys and keys != hep_rom:
            tag = "small_l" if pref == 0 else "small_x"
            small_rows.append((ctx, keys, target, tag, prov))
    small = unique(small_rows, n_per_kind, lambda x: x[2], partial=True)

    # 4. sokuon
    sokuon_rows = []
    for ctx, target, hep_rom, _note, hira, prov in pool:
        if "っ" not in hira:
            continue
        style = rng.choice(["ltsu", "xtu", "ltu", "xtsu", "tch_cc"])
        keys = _apply_sokuon_variant(hira, style)
        if keys and keys != hep_rom:
            sokuon_rows.append((ctx, keys, target, f"sokuon:{style}", prov))
    sokuon = unique(sokuon_rows, n_per_kind, lambda x: x[2], partial=True)

    if len(sokuon) < n_per_kind:
        have = {x[2] for x in sokuon}
        for ctx, target, hep_rom, _note, hira, prov in pool:
            if "っ" not in hira or target in have:
                continue
            style = rng.choice(["ltsu", "xtu", "ltu", "xtsu"])
            keys = _apply_sokuon_variant(hira, style)
            if keys and keys != hep_rom:
                sokuon.append((ctx, keys, target, f"sokuon:{style}", prov))
                have.add(target)
                if len(sokuon) == n_per_kind:
                    break

    return nasal + kunrei + small + sokuon


def _apply_nasal_variant(hira: str, variant: str) -> str | None:
    out = []
    changed = False
    i, n = 0, len(hira)
    while i < n:
        ch = hira[i]
        if ch == "ん":
            nxt = _peek_romaji(hira, i + 1, "hepburn") if i + 1 < n else None
            if variant == "n_apos":
                out.append("n'")
                changed = True
            elif variant == "nn_cons" and nxt and nxt[0] not in "aiueoyn'-":
                out.append("nn")
                changed = True
            elif variant == "n_end" and i + 1 == n:
                # Trailing single 'n' (Space converts to ん in PC Mozc)
                out.append("n")
                changed = True
            else:
                out.append("nn" if (not nxt or nxt[0] in "aiueoyn'-") else "n")
            i += 1
            continue
        if ch == "っ":
            nxt = _peek_romaji(hira, i + 1, "hepburn") if i + 1 < n else None
            out.append(nxt[0] if (nxt and nxt[0] in SOKUON_CONSONANTS) else "xtu")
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
    return "".join(out) if changed else None


def _apply_small_kana_variant(hira: str, pref_idx: int) -> str | None:
    """Spell every small kana explicitly with l* (pref_idx=0) or x* (pref_idx=1)."""
    out = []
    changed = False
    i, n = 0, len(hira)
    while i < n:
        ch = hira[i]
        if ch == "っ":
            nxt = _peek_romaji(hira, i + 1, "hepburn") if i + 1 < n else None
            out.append(nxt[0] if (nxt and nxt[0] in SOKUON_CONSONANTS) else "xtu")
            i += 1
            continue
        if ch == "ん":
            nxt = _peek_romaji(hira, i + 1, "hepburn") if i + 1 < n else None
            out.append("nn" if (not nxt or nxt[0] in "aiueoyn'-") else "n")
            i += 1
            continue
        if ch in SMALL_KANA_MAP:
            out.append(SMALL_KANA_MAP[ch][pref_idx])
            changed = True
            i += 1
            continue
        if ch in MONOGRAPH_ROMAJI:
            out.append(MONOGRAPH_ROMAJI[ch])
            i += 1
            continue
        return None
    return "".join(out) if changed else None


def _apply_sokuon_variant(hira: str, style: str) -> str | None:
    out = []
    changed = False
    i, n = 0, len(hira)
    while i < n:
        ch = hira[i]
        if ch == "っ":
            nxt = _peek_romaji(hira, i + 1, "hepburn") if i + 1 < n else None
            if style == "tch_cc":
                if nxt and nxt.startswith("ch"):
                    out.append("t")
                    changed = True
                else:
                    out.append(
                        nxt[0] if (nxt and nxt[0] in SOKUON_CONSONANTS) else "xtu"
                    )
            else:
                out.append(style)
                changed = True
            i += 1
            continue
        if ch == "ん":
            nxt = _peek_romaji(hira, i + 1, "hepburn") if i + 1 < n else None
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
    return "".join(out) if changed else None


def inject_typo(rng, keys: str, kind: str) -> str | None:
    """Apply one deterministic romaji typing error of KIND to KEYS, returning None if inapplicable."""
    if len(keys) < 4:
        return None
    if kind == "slip":
        idxs = [i for i, c in enumerate(keys) if c in QWERTY_NEIGHBORS]
        if not idxs:
            return None
        i = rng.choice(idxs)
        rep = rng.choice(QWERTY_NEIGHBORS[keys[i]])
        out = keys[:i] + rep + keys[i + 1 :]
        return out if out != keys else None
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
        # Vowel omission (prefer interior vowels so the word stays recognizable)
        idxs = [i for i in range(1, len(keys)) if keys[i] in "aiueo"]
        if not idxs:
            return None
        i = rng.choice(idxs)
        return keys[:i] + keys[i + 1 :]
    if kind == "double":
        # Avoid doubling 'n' before a non-vowel/non-y/non-n consonant (e.g. sanpo -> sannpo),
        # which produces the exact same hiragana and is therefore not a typo.
        idxs = [
            i
            for i, c in enumerate(keys)
            if c.isalpha()
            and not (
                c == "n"
                and i + 1 < len(keys)
                and keys[i + 1] not in "aiueoyn'-"
                and (i == 0 or keys[i - 1] != "n")
            )
        ]
        if not idxs:
            return None
        i = rng.choice(idxs)
        return keys[:i] + keys[i] + keys[i:]
    if kind == "dakuten":
        # Genuine Japanese dakuten/handakuten consonant slips (including sh<->j, ch<->j, ts<->z)
        cands = []
        i = 0
        while i < len(keys):
            if keys[i : i + 2] == "sh" or keys[i : i + 2] == "ch":
                cands.append((i, i + 2, "j"))
                i += 2
            elif keys[i : i + 2] == "ts":
                cands.append((i, i + 2, "z"))
                i += 2
            elif keys[i] == "j":
                cands.append((i, i + 1, "sh"))
                i += 1
            elif keys[i] in DAKUTEN_SWAPS:
                for rep in DAKUTEN_SWAPS[keys[i]]:
                    cands.append((i, i + 1, rep))
                i += 1
            else:
                i += 1
        if not cands:
            return None
        s, e, rep = rng.choice(cands)
        return keys[:s] + rep + keys[e:]
    return None


def make_typos(rng, clauses: list[tuple], n_total: int) -> list[tuple]:
    kinds = ["slip", "swap", "omit", "double", "dakuten"]
    n_each = n_total // len(kinds)
    pool = [x for x in clauses if 4 <= len(x[1]) <= 14]
    rng.shuffle(pool)
    used = set()
    rows = []
    for kind in kinds:
        got = 0
        for ctx, target, rom, _note, _hira, prov in pool:
            if target in used:
                continue
            bad = inject_typo(rng, rom, kind)
            if bad and bad != rom:
                rows.append((ctx, bad, target, kind, prov))
                used.add(target)
                got += 1
                if got == n_each:
                    break
        if got < n_each:
            raise SystemExit(f"typo kind {kind}: only {got} of {n_each}")
    return rows


def load_mozc_words(path: Path) -> list[tuple[str, str, str, str]]:
    """Convert android/test/mozc-words.tsv (79 items) to harness TSV format.

    Each line of mozc-words.tsv is `romaji<TAB>suggestions<TAB>conversion_candidates`.
    For single-segment words, conversion_candidates[0] is the top-1 conversion; for multi-segment
    sentences (e.g. watashihagakuseidesu -> 私は学生です), suggestions[0] holds the full sentence while
    conversion_candidates[0] is only the first segment (私は), so we pick suggestions[0] when it starts
    with conversion_candidates[0] and is strictly longer and has multiple characters/clauses, EXCEPT
    when conversion_candidates[0] is clearly the standalone word (e.g. 東京 vs 東京都, ありがとう vs
    ありがとうございます). In practice, lines 7-8 (watashihagakuseidesu, kyouhaiitenkidesune) and
    lines 33-35 (kiibo-do, sumaatofon, intaanetto) have multi-segment preedit where col 1[0] is the
    multi-segment full text.
    """
    rows = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        parts = line.split("\t")
        rom = parts[0]
        sugg = [x.strip() for x in parts[1].split("|") if x.strip()]
        conv = [x.strip() for x in parts[2].split("|") if x.strip()]
        # Multi-segment sentences in mozc-words.tsv (single suggestion only, longer than first segment)
        if (
            len(sugg) == 1
            and len(sugg[0]) > len(conv[0])
            and sugg[0].startswith(conv[0])
        ):
            target = sugg[0]
        else:
            target = conv[0]
        rows.append(("", rom, target, "mozc-words"))
    return rows


def write_tsv(path: Path, rows: list[tuple]):
    path.write_text("".join("\t".join(r) + "\n" for r in rows), encoding="utf-8")


def main():
    if len(sys.argv) < 3:
        raise SystemExit(
            "usage: make_sets.py SRC_DIR OUT_DIR [--dev] [--mozc-words PATH] [--exclude-corpus CORPUS_DIR]"
        )
    src = Path(sys.argv[1])
    out = Path(sys.argv[2])
    rest = sys.argv[3:]
    dev = "--dev" in rest
    mozc_words_path = None
    if "--mozc-words" in rest:
        mozc_words_path = Path(rest[rest.index("--mozc-words") + 1])
    else:
        default_mw = Path(__file__).resolve().parent.parent / "mozc-words.tsv"
        if default_mw.is_file():
            mozc_words_path = default_mw
    exclude_corpus = None
    if "--exclude-corpus" in rest:
        exclude_corpus = Path(rest[rest.index("--exclude-corpus") + 1])

    target_split = "dev" if dev else "test"
    prefix = "dev-" if dev else ""
    scale = 0.5 if dev else 1.0
    out.mkdir(parents=True, exist_ok=True)

    tokenizer = sudachipy.Dictionary().tokenizer()

    print(f"Loading sources for split={target_split}...", flush=True)
    train_norms: set[str] = set()
    news_splits = load_jawikinews(src / "jawikinews-20261101.xml.bz2")
    for _, _, ps in news_splits["train"]:
        for p in ps:
            _add_train_norms(train_norms, p)
    news_arts = news_splits[target_split]
    news_docs = [
        (p, ("wikinews", str(pid), title)) for pid, title, ps in news_arts for p in ps
    ]

    chat_pools = {
        "tatoeba": load_tatoeba(src, target_split, train_norms),
        "oasst2": load_oasst2(src, target_split, train_norms),
        "wikivoyage": load_wikimisc(src, "wikivoyage", target_split, train_norms),
    }
    wikibooks_docs = load_wikimisc(src, "wikibooks", target_split, train_norms)
    wiki_docs = load_wikipedia(src, target_split, max_docs=1200)

    if exclude_corpus and exclude_corpus.is_dir():
        for cf in sorted(exclude_corpus.glob("*.txt")):
            for line in cf.read_text(encoding="utf-8").splitlines():
                _add_train_norms(train_norms, line)

    print(
        f"Loaded: news={len(news_docs)} paras ({len(news_arts)} arts), "
        + ", ".join(f"{k}={len(v)}" for k, v in chat_pools.items())
        + f", wikibooks={len(wikibooks_docs)}, wikipedia={len(wiki_docs)}, train_norms={len(train_norms)}",
        flush=True,
    )

    write_tsv(
        out / f"{prefix}wikinews-articles.tsv",
        [(str(pid), title) for pid, title, _ in news_arts],
    )

    rng = random.Random(5650 if dev else 565)
    typo_rng = random.Random(5651 if dev else 5652)
    var_rng = random.Random(5653 if dev else 5654)

    reported_path = Path(__file__).resolve().parent / "reported.tsv"
    reported = []
    if not dev and reported_path.is_file():
        for line in reported_path.read_text(encoding="utf-8").splitlines():
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            f = line.split("\t")
            ctx, target = f[0], f[1]
            res = analyze_clause(tokenizer, target)
            if not res:
                raise SystemExit(f"reported.tsv: cannot analyze {target!r}")
            surfaces, _hira, rom, _b = res
            keys = f[2] if len(f) > 2 and f[2] else rom
            reported.append((ctx, keys, target, " ".join(surfaces)))

    selected_provs: set[tuple[str, str, str]] = set()
    clause_targets_for_overlap_check: list[tuple[str, str]] = []
    all_short_clauses = []
    for domain, pool, n_next, per_text in (
        ("chat", chat_pools, 1500, 2),
        ("news", news_docs, 1000, 6),
    ):
        # 1. sent-chat / sent-news: 6-24 chars, 1-3 bunsetsu
        if isinstance(pool, dict):
            short_by = {
                s: extract_clauses(rng, tokenizer, p, 6, 24, 1, 3, train_norms)
                for s, p in pool.items()
            }
            short_clauses = mix(short_by, CHAT_QUOTA)
            long_by = {
                s: extract_clauses(rng, tokenizer, p, 25, 55, 4, 10, train_norms)
                for s, p in pool.items()
            }
            long_clauses = mix(long_by, CHAT_QUOTA)
            pred_by = {s: extract_predict(rng, tokenizer, p) for s, p in pool.items()}
            preds = mix(pred_by, CHAT_QUOTA)
            next_by = {
                s: extract_next(rng, tokenizer, p, per_text) for s, p in pool.items()
            }
            nxts = mix(next_by, CHAT_QUOTA)
        else:
            short_clauses = extract_clauses(
                rng, tokenizer, pool, 6, 24, 1, 3, train_norms
            )
            long_clauses = extract_clauses(
                rng, tokenizer, pool, 25, 55, 4, 10, train_norms
            )
            preds = extract_predict(rng, tokenizer, pool)
            nxts = extract_next(rng, tokenizer, pool, per_text)

        sent = unique(short_clauses, int(800 * scale), lambda x: x[1])
        for _, tgt, _, _, _, prov in sent:
            selected_provs.add(prov)
            clause_targets_for_overlap_check.append((f"sent-{domain}", tgt))
        sent_rows = [(ctx, rom, tgt, note) for ctx, tgt, rom, note, _, _ in sent]
        if domain == "chat" and not dev:
            sent_rows += reported
        write_tsv(out / f"{prefix}sent-{domain}.tsv", sent_rows)

        # 2. long-chat / long-news: 25-55 chars, 4-10 bunsetsu, length-spread
        lng = unique(spread(long_clauses, 25, 55), int(200 * scale), lambda x: x[1])
        for _, tgt, _, _, _, prov in lng:
            selected_provs.add(prov)
            clause_targets_for_overlap_check.append((f"long-{domain}", tgt))
        write_tsv(
            out / f"{prefix}long-{domain}.tsv",
            [(ctx, rom, tgt, note) for ctx, tgt, rom, note, _, _ in lng],
        )

        # 3. predict-chat / predict-news: 2-5 mora prefix completion
        pred = unique(preds, int(400 * scale), lambda x: (x[1], x[2]))
        for _, _, _, _, prov in pred:
            selected_provs.add(prov)
        write_tsv(
            out / f"{prefix}predict-{domain}.tsv",
            [(ctx, keys, surf, note) for ctx, keys, surf, note, _ in pred],
        )

        # 4. next-chat / next-news: empty keys after context (note holds prev_romaji|prev_surface)
        nxt = unique(nxts, int(n_next * scale), lambda x: (x[0], x[1]))
        for _, _, _, prov in nxt:
            selected_provs.add(prov)
        write_tsv(
            out / f"{prefix}next-{domain}.tsv",
            [(ctx, "", w, prev_note) for ctx, w, prev_note, _ in nxt],
        )

        sent_targets = {x[1] for x in sent}
        all_short_clauses.extend([x for x in short_clauses if x[1] not in sent_targets])

    # Combined rich pool for lexical / specialized sets (chat + news + wikibooks + wikipedia; no wikiquote)
    all_docs = (
        chat_pools["tatoeba"]
        + chat_pools["oasst2"]
        + chat_pools["wikivoyage"]
        + news_docs
        + wikibooks_docs
        + wiki_docs
    )

    # 5. katakana-loanword: 400 test / 200 dev
    kata = unique(
        extract_katakana(rng, tokenizer, all_docs), int(400 * scale), lambda x: x[2]
    )
    for _, _, _, _, prov in kata:
        selected_provs.add(prov)
    write_tsv(
        out / f"{prefix}katakana-loanword.tsv",
        [(ctx, rom, surf, note) for ctx, rom, surf, note, _ in kata],
    )

    # 6. proper-nouns: 400 test / 200 dev
    proper = unique(
        extract_proper_nouns(rng, tokenizer, all_docs),
        int(400 * scale),
        lambda x: x[2],
    )
    for _, _, _, _, prov in proper:
        selected_provs.add(prov)
    write_tsv(
        out / f"{prefix}proper-nouns.tsv",
        [(ctx, rom, surf, note) for ctx, rom, surf, note, _ in proper],
    )

    # 7. hiragana-stay: 250 test / 125 dev (up to 4 distinct contexts per expression)
    hira_raw = extract_hiragana_stay(rng, tokenizer, all_docs)
    hira_rows, hira_counts, hira_seen = [], {}, set()
    hira_target_n = int(250 * scale)
    for ctx, keys, tgt, note, prov in hira_raw:
        if (ctx[-16:], tgt) in hira_seen:
            continue
        if hira_counts.get(tgt, 0) >= 4:
            continue
        hira_seen.add((ctx[-16:], tgt))
        hira_counts[tgt] = hira_counts.get(tgt, 0) + 1
        selected_provs.add(prov)
        hira_rows.append((ctx, keys, tgt, note))
        if len(hira_rows) == hira_target_n:
            break
    if len(hira_rows) < hira_target_n:
        raise SystemExit(f"hiragana-stay: only {len(hira_rows)} of {hira_target_n}")
    write_tsv(out / f"{prefix}hiragana-stay.tsv", hira_rows)

    # 8. romaji-variants: 400 test / 200 dev (4 strata x 100 / 50)
    extra_clauses = extract_clauses(
        var_rng,
        tokenizer,
        wiki_docs[:400] + wikibooks_docs[:400],
        4,
        16,
        1,
        3,
        train_norms,
    )
    var_pool = all_short_clauses + extra_clauses
    variants = make_romaji_variants(var_rng, var_pool, int(100 * scale))
    for _, _, tgt, _, prov in variants:
        selected_provs.add(prov)
        clause_targets_for_overlap_check.append(("romaji-variants", tgt))
    write_tsv(
        out / f"{prefix}romaji-variants.tsv",
        [(ctx, keys, tgt, note) for ctx, keys, tgt, note, _ in variants],
    )

    # 9. typo: 600 test / 300 dev (5 strata x 120 / 60)
    typos = make_typos(typo_rng, all_short_clauses + extra_clauses, int(600 * scale))
    for _, _, tgt, _, prov in typos:
        selected_provs.add(prov)
        clause_targets_for_overlap_check.append(("typo", tgt))
    write_tsv(
        out / f"{prefix}typo.tsv",
        [(ctx, keys, tgt, note) for ctx, keys, tgt, note, _ in typos],
    )

    # 10. mozc-words sanity set (test only)
    if not dev and mozc_words_path and mozc_words_path.is_file():
        write_tsv(out / "mozc-words.tsv", load_mozc_words(mozc_words_path))

    # 11. Exact source attribution manifests carried directly from selected rows
    tatoeba_credits = sorted(
        {
            (doc_id, credit)
            for src_name, doc_id, credit in selected_provs
            if src_name == "tatoeba"
        },
        key=lambda x: int(x[0]),
    )
    write_tsv(out / f"{prefix}tatoeba-credits.tsv", tatoeba_credits)

    wikimedia_credits = sorted(
        {
            (src_name, doc_id, credit)
            for src_name, doc_id, credit in selected_provs
            if src_name in ("wikinews", "wikivoyage", "wikibooks", "wikipedia")
        },
        key=lambda x: (x[0], int(x[1])),
    )
    write_tsv(out / f"{prefix}wikimedia-credits.tsv", wikimedia_credits)

    # 12. Post-sampling zero normalized train/held-out overlap assertion
    overlaps = [
        (set_name, tgt)
        for set_name, tgt in clause_targets_for_overlap_check
        if norm_dedup_key(tgt) in train_norms
    ]
    if overlaps:
        raise SystemExit(
            f"FAIL: {len(overlaps)} normalized train/{target_split} overlaps: {overlaps[:5]}"
        )
    print(
        f"Verified 0 normalized train/{target_split} overlaps across "
        f"{len(clause_targets_for_overlap_check)} clause items",
        flush=True,
    )

    for p in sorted(out.glob(f"{prefix}*.tsv")):
        lines = len(p.read_text(encoding="utf-8").splitlines())
        print(f"  {p.name:30s} {lines:5d} rows", flush=True)


if __name__ == "__main__":
    main()
