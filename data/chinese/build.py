#!/usr/bin/env python3
"""Builds SebType's openly licensed Chinese binary lexicon (zh.dict) — zero GPL.

Sources (all pinned by revision/version and verified by SHA-256):
  - jieba dict.txt (MIT): base vocabulary & frequencies
  - pypinyin 0.55.0 wheel (MIT): single-character & polyphonic phrase readings
  - CC-CEDICT pinned snapshot (CC BY-SA 4.0): dictionary, proper nouns, CN-EN terms
  - THUOCL (MIT): domain & modern vocabulary (idioms, IT, finance, places, food, medical, etc.)
  - OpenCC 1.1.9 (Apache-2.0): STPhrases, STCharacters, TSPhrases, TSCharacters
  - Unicode CLDR emoji.txt (Unicode-3.0): Chinese emoji keywords & names
  - SebType en_US.dict (Apache-2.0): common English words
  - data/chinese/reading_overrides.tsv (Apache-2.0): curated polyphone overrides
  - Optional --corpus-counts TSV: SebType non-LCCC train-split unigrams & bigrams

Output license: compiled zh.dict is CC BY-SA 4.0; this script is Apache-2.0.
Every network download uses curl --limit-rate 35M (<= 300 Mbit/s, tools/check-downloads.py).
"""

import argparse
import hashlib
import json
import math
import re
import struct
import subprocess
import sys
import unicodedata
import zipfile
import zlib
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
HERE = Path(__file__).resolve().parent

# --- Pinned open sources (URL, SHA-256, cache filename, license, description) ---

JIEBA_COMMIT = "67fa2e36e72f69d9134b8a1037b83fbb070b9775"
OPENCC_VERSION = "1.1.9"
PYPINYIN_VERSION = "0.55.0"
CEDICT_COMMIT = "63c2569948629323b515833930fdd10f285401b6"
THUOCL_COMMIT = "a30ce79d895d01ab5132a5c74c29703ff7efb4cc"

SOURCES = {
    "jieba": {
        "url": f"https://raw.githubusercontent.com/fxsjy/jieba/{JIEBA_COMMIT}/jieba/dict.txt",
        "sha256": "7197c3211ddd98962b036cdf40324d1ea2bfaa12bd028e68faa70111a88e12a8",
        "filename": "7197c3211ddd98962b036cdf40324d1ea2bfaa12bd028e68faa70111a88e12a8-dict.txt",
        "license": "MIT",
        "desc": f"jieba dict.txt (commit {JIEBA_COMMIT[:12]})",
    },
    "pypinyin": {
        "url": "https://files.pythonhosted.org/packages/b9/7b/4cabc76fcc21c3c7d5c671d8783984d30ac9d3bb387c4ba784fca3cdfa3a/pypinyin-0.55.0-py2.py3-none-any.whl",
        "sha256": "d53b1e8ad2cdb815fb2cb604ed3123372f5a28c6f447571244aca36fc62a286f",
        "filename": "wheels/pypinyin-0.55.0-py2.py3-none-any.whl",
        "license": "MIT",
        "desc": f"pypinyin {PYPINYIN_VERSION} (pinyin_dict.json, phrases_dict.json)",
    },
    "cedict": {
        "url": f"https://raw.githubusercontent.com/krmanik/cedict-json/{CEDICT_COMMIT}/cedict_ts.u8",
        "sha256": "8e2c8bf1086cce7d3a66341d24b1151555fc9751b08dbf92a61706348e1cdacc",
        "filename": "cedict_ts.u8",
        "license": "CC BY-SA 4.0",
        "desc": f"CC-CEDICT pinned snapshot (commit {CEDICT_COMMIT[:12]})",
    },
    "opencc_st_phrases": {
        "url": f"https://raw.githubusercontent.com/BYVoid/OpenCC/ver.{OPENCC_VERSION}/data/dictionary/STPhrases.txt",
        "sha256": "17fece21a28f3db2dc32397abd73d21ae73261c3f295fa6a3fe64b5e8d8b554b",
        "filename": "17fece21a28f3db2dc32397abd73d21ae73261c3f295fa6a3fe64b5e8d8b554b-STPhrases.txt",
        "license": "Apache-2.0",
        "desc": f"OpenCC {OPENCC_VERSION} STPhrases.txt",
    },
    "opencc_st_chars": {
        "url": f"https://raw.githubusercontent.com/BYVoid/OpenCC/ver.{OPENCC_VERSION}/data/dictionary/STCharacters.txt",
        "sha256": "ed1d268e0ad028511dcf5b0089faed0a980ad332449ec11d481ceefde6879f41",
        "filename": "ed1d268e0ad028511dcf5b0089faed0a980ad332449ec11d481ceefde6879f41-STCharacters.txt",
        "license": "Apache-2.0",
        "desc": f"OpenCC {OPENCC_VERSION} STCharacters.txt",
    },
    "opencc_ts_phrases": {
        "url": f"https://raw.githubusercontent.com/BYVoid/OpenCC/ver.{OPENCC_VERSION}/data/dictionary/TSPhrases.txt",
        "sha256": "504169029c43f7f234b8e2ae470720af3657675c5574ff8aa0feb257e1dc5ce2",
        "filename": "504169029c43f7f234b8e2ae470720af3657675c5574ff8aa0feb257e1dc5ce2-TSPhrases.txt",
        "license": "Apache-2.0",
        "desc": f"OpenCC {OPENCC_VERSION} TSPhrases.txt",
    },
    "opencc_ts_chars": {
        "url": f"https://raw.githubusercontent.com/BYVoid/OpenCC/ver.{OPENCC_VERSION}/data/dictionary/TSCharacters.txt",
        "sha256": "6b5a0a799bea2bb22c001f635eaa3fc2904310f0c08addbff275477a80ecf09a",
        "filename": "6b5a0a799bea2bb22c001f635eaa3fc2904310f0c08addbff275477a80ecf09a-TSCharacters.txt",
        "license": "Apache-2.0",
        "desc": f"OpenCC {OPENCC_VERSION} TSCharacters.txt",
    },
}

THUOCL_FILES = {
    "THUOCL_chengyu.txt": "c339d5d6e37d4f8ecdcb82f2a02b7fdfc66796f0a5215155f2aff8a77e89a7eb",
    "THUOCL_IT.txt": "e8cd42c9f5559735fa3bfb91515cbe051f991efd4a803038a1d5c0da85af3526",
    "THUOCL_caijing.txt": "68e63d2009e59c6f388eeaa789d19b6a681657de3e8e56cc3479b21cd8548542",
    "THUOCL_diming.txt": "ca5574399da5750a2c36dc373f36e31a66ed1f8a4b21646df6ca44ec0b888d89",
    "THUOCL_food.txt": "084caa96ad4f976720003e9420097ba7cb5ddbb17f9f8c8f76bc4b8e0cc777fd",
    "THUOCL_medical.txt": "a01f39f1677af0b6a620bbc68bf293e8e436f06248b74adb625cd61d9ad7bbcd",
    "THUOCL_law.txt": "8ef1a5f41052ac95dedde88b167c5031a43b3e0211bf128b6125736cc76ef7b2",
    "THUOCL_car.txt": "58ffd756b89e8574852bc72c254276a1d7fa8821342eb3cbf3be73ca33ab921c",
    "THUOCL_animal.txt": "bcdc95a32fe713d4bc32957ae26174e3b464908e318e821c9abb295e90249145",
    "THUOCL_lishimingren.txt": "d0e5094016e6db8c55d363dc022f48f7b1753cf6d07e216f63cf522ce8e53605",
}

for _name, _sha in THUOCL_FILES.items():
    SOURCES[f"thuocl_{_name}"] = {
        "url": f"https://raw.githubusercontent.com/thunlp/THUOCL/{THUOCL_COMMIT}/data/{_name}",
        "sha256": _sha,
        "filename": f"thuocl/{_name}",
        "license": "MIT",
        "desc": f"THUOCL {_name} (commit {THUOCL_COMMIT[:12]})",
    }

# --- Canonical Mandarin Syllables & Initials ---

INITIALS = [
    "",
    "a",
    "b",
    "c",
    "ch",
    "d",
    "e",
    "f",
    "g",
    "h",
    "j",
    "k",
    "l",
    "m",
    "n",
    "o",
    "p",
    "q",
    "r",
    "s",
    "sh",
    "t",
    "w",
    "x",
    "y",
    "z",
    "zh",
]
INITIAL_TO_ID = {s: i for i, s in enumerate(INITIALS) if i > 0}

# Canonical sorted Mandarin syllables (v = ü; lue->lve, nue->nve, jv/qv/xv/yv->ju/qu/xu/yu).
CANONICAL_SYLLABLES = sorted(
    {
        "a",
        "ai",
        "an",
        "ang",
        "ao",
        "ba",
        "bai",
        "ban",
        "bang",
        "bao",
        "bei",
        "ben",
        "beng",
        "bi",
        "bian",
        "biao",
        "bie",
        "bin",
        "bing",
        "bo",
        "bu",
        "ca",
        "cai",
        "can",
        "cang",
        "cao",
        "ce",
        "cen",
        "ceng",
        "cha",
        "chai",
        "chan",
        "chang",
        "chao",
        "che",
        "chen",
        "cheng",
        "chi",
        "chong",
        "chou",
        "chu",
        "chua",
        "chuai",
        "chuan",
        "chuang",
        "chui",
        "chun",
        "chuo",
        "ci",
        "cong",
        "cou",
        "cu",
        "cuan",
        "cui",
        "cun",
        "cuo",
        "da",
        "dai",
        "dan",
        "dang",
        "dao",
        "de",
        "dei",
        "den",
        "deng",
        "di",
        "dia",
        "dian",
        "diao",
        "die",
        "ding",
        "diu",
        "dong",
        "dou",
        "du",
        "duan",
        "dui",
        "dun",
        "duo",
        "e",
        "ei",
        "en",
        "eng",
        "er",
        "fa",
        "fan",
        "fang",
        "fei",
        "fen",
        "feng",
        "fiao",
        "fo",
        "fou",
        "fu",
        "ga",
        "gai",
        "gan",
        "gang",
        "gao",
        "ge",
        "gei",
        "gen",
        "geng",
        "gong",
        "gou",
        "gu",
        "gua",
        "guai",
        "guan",
        "guang",
        "gui",
        "gun",
        "guo",
        "ha",
        "hai",
        "han",
        "hang",
        "hao",
        "he",
        "hei",
        "hen",
        "heng",
        "hm",
        "hng",
        "hong",
        "hou",
        "hu",
        "hua",
        "huai",
        "huan",
        "huang",
        "hui",
        "hun",
        "huo",
        "ji",
        "jia",
        "jian",
        "jiang",
        "jiao",
        "jie",
        "jin",
        "jing",
        "jiong",
        "jiu",
        "ju",
        "juan",
        "jue",
        "jun",
        "ka",
        "kai",
        "kan",
        "kang",
        "kao",
        "ke",
        "kei",
        "ken",
        "keng",
        "kong",
        "kou",
        "ku",
        "kua",
        "kuai",
        "kuan",
        "kuang",
        "kui",
        "kun",
        "kuo",
        "la",
        "lai",
        "lan",
        "lang",
        "lao",
        "le",
        "lei",
        "leng",
        "li",
        "lia",
        "lian",
        "liang",
        "liao",
        "lie",
        "lin",
        "ling",
        "liu",
        "lo",
        "long",
        "lou",
        "lu",
        "luan",
        "lun",
        "luo",
        "lv",
        "lve",
        "m",
        "ma",
        "mai",
        "man",
        "mang",
        "mao",
        "me",
        "mei",
        "men",
        "meng",
        "mi",
        "mian",
        "miao",
        "mie",
        "min",
        "ming",
        "miu",
        "mo",
        "mou",
        "mu",
        "n",
        "na",
        "nai",
        "nan",
        "nang",
        "nao",
        "ne",
        "nei",
        "nen",
        "neng",
        "ng",
        "ni",
        "nian",
        "niang",
        "niao",
        "nie",
        "nin",
        "ning",
        "niu",
        "nong",
        "nou",
        "nu",
        "nuan",
        "nun",
        "nuo",
        "nv",
        "nve",
        "o",
        "ou",
        "pa",
        "pai",
        "pan",
        "pang",
        "pao",
        "pei",
        "pen",
        "peng",
        "pi",
        "pian",
        "piao",
        "pie",
        "pin",
        "ping",
        "po",
        "pou",
        "pu",
        "qi",
        "qia",
        "qian",
        "qiang",
        "qiao",
        "qie",
        "qin",
        "qing",
        "qiong",
        "qiu",
        "qu",
        "quan",
        "que",
        "qun",
        "ran",
        "rang",
        "rao",
        "re",
        "ren",
        "reng",
        "ri",
        "rong",
        "rou",
        "ru",
        "rua",
        "ruan",
        "rui",
        "run",
        "ruo",
        "sa",
        "sai",
        "san",
        "sang",
        "sao",
        "se",
        "sen",
        "seng",
        "sha",
        "shai",
        "shan",
        "shang",
        "shao",
        "she",
        "shei",
        "shen",
        "sheng",
        "shi",
        "shou",
        "shu",
        "shua",
        "shuai",
        "shuan",
        "shuang",
        "shui",
        "shun",
        "shuo",
        "si",
        "song",
        "sou",
        "su",
        "suan",
        "sui",
        "sun",
        "suo",
        "ta",
        "tai",
        "tan",
        "tang",
        "tao",
        "te",
        "tei",
        "teng",
        "ti",
        "tian",
        "tiao",
        "tie",
        "ting",
        "tong",
        "tou",
        "tu",
        "tuan",
        "tui",
        "tun",
        "tuo",
        "wa",
        "wai",
        "wan",
        "wang",
        "wei",
        "wen",
        "weng",
        "wo",
        "wu",
        "xi",
        "xia",
        "xian",
        "xiang",
        "xiao",
        "xie",
        "xin",
        "xing",
        "xiong",
        "xiu",
        "xu",
        "xuan",
        "xue",
        "xun",
        "ya",
        "yan",
        "yang",
        "yao",
        "ye",
        "yi",
        "yin",
        "ying",
        "yo",
        "yong",
        "you",
        "yu",
        "yuan",
        "yue",
        "yun",
        "za",
        "zai",
        "zan",
        "zang",
        "zao",
        "ze",
        "zei",
        "zen",
        "zeng",
        "zha",
        "zhai",
        "zhan",
        "zhang",
        "zhao",
        "zhe",
        "zhei",
        "zhen",
        "zheng",
        "zhi",
        "zhong",
        "zhou",
        "zhu",
        "zhua",
        "zhuai",
        "zhuan",
        "zhuang",
        "zhui",
        "zhun",
        "zhuo",
        "zi",
        "zong",
        "zou",
        "zu",
        "zuan",
        "zui",
        "zun",
        "zuo",
    }
)

SYL_TO_ID = {s: i + 1 for i, s in enumerate(CANONICAL_SYLLABLES)}  # 1-based

SYL_ALIASES = {
    "lue": "lve",
    "nue": "nve",
    "jv": "ju",
    "jve": "jue",
    "jvan": "juan",
    "jvn": "jun",
    "qv": "qu",
    "qve": "que",
    "qvan": "quan",
    "qvn": "qun",
    "xv": "xu",
    "xve": "xue",
    "xvan": "xuan",
    "xvn": "xun",
    "yv": "yu",
    "yve": "yue",
    "yvan": "yuan",
    "yvn": "yun",
    "r": "er",
    "ê": "e",
}


def initial_of(syl: str) -> int:
    if len(syl) >= 2 and syl[:2] in ("zh", "ch", "sh"):
        return INITIAL_TO_ID[syl[:2]]
    return INITIAL_TO_ID.get(syl[:1], 0)


def final_of(syl: str) -> int:
    # 1=an, 2=ang, 3=en, 4=eng, 5=in, 6=ing, 7=ian, 8=iang, 9=uan, 10=uang
    if syl.endswith("iang"):
        return 8
    if syl.endswith("ian"):
        return 7
    if syl.endswith("uang"):
        return 10
    if syl.endswith("uan"):
        return 9
    if syl.endswith("ang"):
        return 2
    if syl.endswith("an"):
        return 1
    if syl.endswith("eng"):
        return 4
    if syl.endswith("en"):
        return 3
    if syl.endswith("ing"):
        return 6
    if syl.endswith("in"):
        return 5
    return 0


def strip_tone(p: str) -> str:
    """Convert tone-marked or tone-numbered pinyin syllable into canonical ASCII (ü -> v)."""
    p = p.strip().lower().replace("u:", "v").replace("ü", "v")
    # Handle accented ü variants before NFD decomposition
    for ch in ("ǖ", "ǘ", "ǚ", "ǜ"):
        p = p.replace(ch, "v")
    p = unicodedata.normalize("NFD", p)
    p = "".join(c for c in p if unicodedata.category(c) != "Mn")
    p = re.sub(r"[1-5]$", "", p)
    p = p.replace("'", "")
    p = SYL_ALIASES.get(p, p)
    return p if p in SYL_TO_ID else ""


def is_han(ch: str) -> bool:
    cp = ord(ch)
    return (
        (0x3400 <= cp <= 0x4DBF)
        or (0x4E00 <= cp <= 0x9FFF)
        or (0x20000 <= cp <= 0x3134F)
    )


def all_han(s: str) -> bool:
    return bool(s) and all(is_han(c) for c in s)


# --- Throttled, SHA-256-verified downloader ---


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def fetch_source(cache_dir: Path, spec: dict, offline: bool = False) -> Path:
    dest = cache_dir / spec["filename"]
    if dest.is_file() and sha256_file(dest) == spec["sha256"]:
        return dest
    if offline:
        raise FileNotFoundError(
            f"Offline mode: cached source missing or hash mismatch: {dest}"
        )
    dest.parent.mkdir(parents=True, exist_ok=True)
    part = dest.with_suffix(dest.suffix + ".part")
    url = spec["url"]
    # Capped at 35 MiB/s (<= 300 Mbit/s, tools/check-downloads.py).
    subprocess.run(
        ["curl", "--limit-rate", "35M", "-fsSL", "-o", str(part), url], check=True
    )
    got = sha256_file(part)
    if got != spec["sha256"]:
        part.unlink(missing_ok=True)
        raise RuntimeError(
            f"SHA-256 mismatch for {url}: got {got}, expected {spec['sha256']}"
        )
    part.replace(dest)
    return dest


# --- Curated Apache-2.0 emoji triggers, CN-EN hybrids, and pinned shortcuts ---

CURATED_EMOJI = [
    ("哈哈", "😂"),
    ("哈哈哈", "😂"),
    ("笑死", "😂"),
    ("笑哭", "😂"),
    ("搞笑", "😂"),
    ("开心", "😊"),
    ("高兴", "😊"),
    ("微笑", "🙂"),
    ("害羞", "😳"),
    ("尴尬", "😅"),
    ("哭", "😭"),
    ("大哭", "😭"),
    ("伤心", "😢"),
    ("难过", "😢"),
    ("委屈", "🥺"),
    ("生气", "😠"),
    ("愤怒", "😡"),
    ("无语", "😑"),
    ("翻白眼", "🙄"),
    ("冷漠", "😐"),
    ("惊讶", "😲"),
    ("震惊", "😱"),
    ("害怕", "😨"),
    ("思考", "🤔"),
    ("困惑", "😕"),
    ("困", "😴"),
    ("睡觉", "😴"),
    ("晚安", "🌙"),
    ("早安", "☀️"),
    ("加油", "💪"),
    ("好的", "👌"),
    ("收到", "🫡"),
    ("谢谢", "🙏"),
    ("感谢", "🙏"),
    ("拜托", "🙏"),
    ("再见", "👋"),
    ("拜拜", "👋"),
    ("你好", "👋"),
    ("点赞", "👍"),
    ("赞", "👍"),
    ("棒", "👍"),
    ("牛", "🐮"),
    ("厉害", "🔥"),
    ("火", "🔥"),
    ("爱", "❤️"),
    ("爱你", "❤️"),
    ("喜欢", "❤️"),
    ("心碎", "💔"),
    ("亲亲", "😘"),
    ("抱抱", "🤗"),
    ("鼓掌", "👏"),
    ("庆祝", "🎉"),
    ("恭喜", "🎉"),
    ("生日", "🎂"),
    ("礼物", "🎁"),
    ("钱", "💰"),
    ("发财", "🤑"),
    ("红包", "🧧"),
    ("咖啡", "☕"),
    ("奶茶", "🧋"),
    ("吃饭", "🍚"),
    ("火锅", "🍲"),
    ("啤酒", "🍺"),
    ("干杯", "🍻"),
    ("苹果", "🍎"),
    ("猫", "🐱"),
    ("狗", "🐶"),
    ("猪", "🐷"),
    ("太阳", "☀️"),
    ("下雨", "🌧️"),
    ("下雪", "❄️"),
    ("星星", "⭐"),
    ("月亮", "🌙"),
    ("花", "🌸"),
    ("玫瑰", "🌹"),
    ("手机", "📱"),
    ("电脑", "💻"),
    ("汽车", "🚗"),
    ("飞机", "✈️"),
    ("火箭", "🚀"),
    ("音乐", "🎵"),
    ("游戏", "🎮"),
    ("电影", "🎬"),
    ("书", "📖"),
    ("工作", "💼"),
    ("医院", "🏥"),
    ("药", "💊"),
    ("足球", "⚽"),
    ("篮球", "🏀"),
    ("游泳", "🏊"),
    ("鬼", "👻"),
    ("便便", "💩"),
    ("狗头", "🐶"),
    ("吃瓜", "🍉"),
    ("摸鱼", "🐟"),
    ("冲", "🚀"),
    ("稳", "👌"),
    ("绝了", "🔥"),
    ("可以", "👌"),
    ("没问题", "👌"),
]

CURATED_CN_EN = [
    ("agu", "A股"),
    ("bchao", "B超"),
    ("txu", "T恤"),
    ("kge", "K歌"),
    ("ptu", "P图"),
    ("cpan", "C盘"),
    ("dpan", "D盘"),
    ("upan", "U盘"),
    ("kfang", "K房"),
    ("ktv", "KTV"),
    ("aazhi", "AA制"),
    ("kxian", "K线"),
    ("xguang", "X光"),
    ("vxin", "V信"),
    ("qq", "QQ"),
    ("wifi", "WiFi"),
    ("iphone", "iPhone"),
    ("ipad", "iPad"),
    ("macos", "macOS"),
    ("ios", "iOS"),
    ("android", "Android"),
    ("linux", "Linux"),
    ("windows", "Windows"),
    ("github", "GitHub"),
    ("git", "Git"),
    ("python", "Python"),
    ("java", "Java"),
    ("rust", "Rust"),
    ("cpp", "C++"),
    ("golang", "Go"),
    ("gocheng", "Go程"),
    ("todo", "TODO"),
    ("code", "code"),
    ("api", "API"),
    ("sdk", "SDK"),
    ("cpu", "CPU"),
    ("gpu", "GPU"),
    ("ram", "RAM"),
    ("ssd", "SSD"),
    ("usb", "USB"),
    ("pdf", "PDF"),
    ("ppt", "PPT"),
    ("excel", "Excel"),
    ("word", "Word"),
    ("html", "HTML"),
    ("css", "CSS"),
    ("json", "JSON"),
    ("sql", "SQL"),
    ("http", "HTTP"),
    ("https", "HTTPS"),
    ("url", "URL"),
    ("dns", "DNS"),
    ("vpn", "VPN"),
    ("ssh", "SSH"),
    ("ai", "AI"),
    ("llm", "LLM"),
    ("app", "App"),
    ("vip", "VIP"),
    ("ceo", "CEO"),
    ("cto", "CTO"),
    ("hr", "HR"),
    ("pr", "PR"),
    ("ui", "UI"),
    ("ux", "UX"),
    ("ok", "OK"),
    ("vs", "VS"),
    ("pk", "PK"),
    ("gdp", "GDP"),
    ("cpi", "CPI"),
    ("dna", "DNA"),
    ("ct", "CT"),
    ("icu", "ICU"),
    ("nba", "NBA"),
    ("cba", "CBA"),
    ("ufc", "UFC"),
    ("f1", "F1"),
    ("4g", "4G"),
    ("5g", "5G"),
    ("chatgpt", "ChatGPT"),
    ("deepseek", "DeepSeek"),
    ("wechat", "WeChat"),
    ("bilibili", "B站"),
    ("bzhan", "B站"),
    ("upzhu", "UP主"),
    ("vlogger", "Vlog"),
    ("vlog", "Vlog"),
    ("bgm", "BGM"),
    ("cp", "CP"),
    ("npc", "NPC"),
    ("boss", "BOSS"),
    ("bug", "bug"),
    ("debug", "debug"),
    ("demo", "demo"),
    ("docker", "Docker"),
]

# Pinned short codes matching design.md Section 1.1 (kind=2 in LATN section)
PINNED_SHORTCUTS = [
    ("d", "的", -0.5),
    ("m", "吗", -0.5),
    ("m", "嘛", -1.2),
    ("hm", "后面", -0.5),
    ("u", "有", -0.5),
    ("u", "又", -1.2),
    ("u", "由", -1.8),
    ("i", "一", -0.5),
    ("i", "以", -1.2),
    ("i", "已", -1.6),
    ("i", "亦", -2.2),
    ("ig", "一个", -0.5),
    ("ug", "有个", -0.5),
    ("sig", "是一个", -0.5),
    ("umu", "有没有", -0.5),
]


# --- Section Packing Helpers ---


def align8(buf: bytearray) -> None:
    rem = len(buf) % 8
    if rem:
        buf.extend(b"\x00" * (8 - rem))


def clamp(v: int, lo: int, hi: int) -> int:
    return lo if v < lo else min(v, hi)


def pack_zh_dict(
    *,
    chars: list[tuple[int, list[int]]],
    words: list[tuple[list[int], int]],  # (char_ids, unigram_q8)
    postings_by_syls: list[
        tuple[tuple[int, ...], int, int]
    ],  # (syl_ids, word_id, penalty_q6)
    abbr_map: dict[int, list[int]],  # abbr_key -> list[word_id]
    bigrams: dict[
        int, list[tuple[int, int]]
    ],  # prev_word_id -> [(next_word_id, neg_logp_q6)]
    s2t_chars: list[tuple[int, int]],
    t2s_chars: list[tuple[int, int]],
    s2t_phrases: list[tuple[str, str]],
    t2s_phrases: list[tuple[str, str]],
    emoji_entries: list[tuple[str, str]],
    latn_entries: list[tuple[str, str, int, int]],  # (key, val, score_q8, kind)
) -> bytes:
    """Serialize all 10 sections into a deterministic, 8-byte-aligned SBZH v1 binary."""

    # 1. SYLB
    sylb_buf = bytearray()
    # index 0: empty sentinel
    sylb_buf.extend(struct.pack("<8sBBBB", b"", 0, 0, 0, 0))
    for s in CANONICAL_SYLLABLES:
        sb = s.encode("ascii")
        assert len(sb) <= 7
        sylb_buf.extend(
            struct.pack("<8sBBBB", sb, len(sb), initial_of(s), final_of(s), 0)
        )
    sylb_count = len(CANONICAL_SYLLABLES) + 1

    # 2. CHAR (must be sorted by ascending codepoint)
    chars_sorted = sorted(chars, key=lambda x: x[0])
    assert len(chars_sorted) <= 65535, f"charCount {len(chars_sorted)} exceeds uint16_t"
    reading_offsets = [0]
    reading_syls = []
    for _cp, rlist in chars_sorted:
        reading_syls.extend(rlist)
        reading_offsets.append(len(reading_syls))
    char_buf = bytearray()
    char_buf.extend(struct.pack("<4I", len(chars_sorted), len(reading_syls), 0, 0))
    for cp, _ in chars_sorted:
        char_buf.extend(struct.pack("<I", cp))
    for off in reading_offsets:
        char_buf.extend(struct.pack("<I", off))
    for sid in reading_syls:
        char_buf.extend(struct.pack("<H", sid))

    # 3. WORD
    assert len(words) < (1 << 20), f"wordCount {len(words)} exceeds 20-bit limit"
    word_meta = bytearray()
    word_chars = bytearray()
    char_off = 0
    for cids, uni_q8 in words:
        word_meta.extend(
            struct.pack("<IHh", char_off, len(cids), clamp(uni_q8, -32767, 0))
        )
        for cid in cids:
            word_chars.extend(struct.pack("<H", cid))
        char_off += len(cids)
    word_buf = bytearray()
    word_buf.extend(struct.pack("<4I", len(words), char_off, 0, 0))
    word_buf.extend(word_meta)
    word_buf.extend(word_chars)

    # 4 & 5. TRIE + POST (with MSB=1 direct-posting leaf optimization)
    nodes_children: list[dict[int, int]] = [{}]
    nodes_posts: list[list[tuple[float, int, int]]] = [
        []
    ]  # (-eff_score, word_id, pen_q6)
    for syls, wid, pen_q6 in postings_by_syls:
        if not syls:
            continue
        cur = 0
        for sid in syls:
            nxt = nodes_children[cur].get(sid)
            if nxt is None:
                nxt = len(nodes_children)
                nodes_children[cur][sid] = nxt
                nodes_children.append({})
                nodes_posts.append([])
            cur = nxt
        uni_q8 = words[wid][1]
        eff = uni_q8 / 256.0 - pen_q6 / 64.0
        nodes_posts[cur].append((-eff, wid, pen_q6))

    # Deduplicate postings on every node first
    clean_posts: list[list[int]] = []
    for nid in range(len(nodes_children)):
        posts = nodes_posts[nid]
        if len(posts) > 1:
            posts.sort(key=lambda x: (x[0], x[1]))
            dedup = []
            seen_w = set()
            for item in posts:
                if item[1] not in seen_w:
                    seen_w.add(item[1])
                    dedup.append(item)
            posts = dedup
        if len(posts) > 65535:
            posts = posts[:65535]
        clean_posts.append(
            [
                (wid & 0xFFFFF) | ((clamp(pen_q6, 0, 4095) & 0xFFF) << 20)
                for _neg_eff, wid, pen_q6 in posts
            ]
        )

    # Assign compact node IDs only to non-leaf nodes (root or has children or postCount != 1).
    # Pure single-posting leaves (nid > 0, no children, 1 posting) are encoded directly in parent's edgeTarget with MSB=1.
    old_to_new: dict[int, int] = {}
    kept_nodes: list[int] = []
    for nid in range(len(nodes_children)):
        if nid == 0 or nodes_children[nid] or len(clean_posts[nid]) != 1:
            old_to_new[nid] = len(kept_nodes)
            kept_nodes.append(nid)

    all_posts: list[int] = []
    leaf_post_idx: dict[int, int] = {}
    for nid in range(len(nodes_children)):
        if nid not in old_to_new:
            leaf_post_idx[nid] = len(all_posts)
            all_posts.append(clean_posts[nid][0])

    edge_targets: list[int] = []
    edge_syls: list[int] = []
    trie_nodes_buf = bytearray()
    for nid in kept_nodes:
        ch = nodes_children[nid]
        child_start = len(edge_targets)
        for sid in sorted(ch.keys()):
            child_old = ch[sid]
            edge_syls.append(sid)
            if child_old in old_to_new:
                edge_targets.append(old_to_new[child_old])
            else:
                edge_targets.append(0x80000000 | leaf_post_idx[child_old])
        child_count = len(ch)
        assert child_count <= 65535
        posts = clean_posts[nid]
        post_start = len(all_posts)
        all_posts.extend(posts)
        post_count = len(posts)
        trie_nodes_buf.extend(
            struct.pack("<IIHH", child_start, post_start, child_count, post_count)
        )

    node_count = len(kept_nodes)
    trie_buf = bytearray()
    trie_buf.extend(struct.pack("<4I", node_count, len(edge_targets), 0, 0))
    trie_buf.extend(trie_nodes_buf)
    if edge_targets:
        trie_buf.extend(struct.pack(f"<{len(edge_targets)}I", *edge_targets))
    if edge_syls:
        trie_buf.extend(struct.pack(f"<{len(edge_syls)}H", *edge_syls))

    post_buf = bytearray()
    if all_posts:
        post_buf.extend(struct.pack(f"<{len(all_posts)}I", *all_posts))

    # 6. ABBR
    abbr_keys_sorted = sorted(abbr_map.keys())
    abbr_entries_buf = bytearray()
    abbr_wids = []
    for key in abbr_keys_sorted:
        wids = abbr_map[key]
        if not wids:
            continue
        ref_start = len(abbr_wids)
        abbr_wids.extend(wids)
        abbr_entries_buf.extend(struct.pack("<III", key, ref_start, len(wids)))
    abbr_count = len(abbr_entries_buf) // 12
    abbr_buf = bytearray()
    abbr_buf.extend(struct.pack("<4I", abbr_count, len(abbr_wids), 0, 0))
    abbr_buf.extend(abbr_entries_buf)
    if abbr_wids:
        abbr_buf.extend(struct.pack(f"<{len(abbr_wids)}I", *abbr_wids))

    # 7. BIGR
    bigr_buf = bytearray()
    if bigrams:
        bigr_offsets = [0]
        bigr_entries = []
        for prev_wid in range(len(words)):
            row = bigrams.get(prev_wid)
            if row:
                row_sorted = sorted(row, key=lambda x: x[0])
                for nxt_wid, nlogp_q6 in row_sorted:
                    packed = (nxt_wid & 0xFFFFF) | (
                        (clamp(nlogp_q6, 0, 4095) & 0xFFF) << 20
                    )
                    bigr_entries.append(packed)
            bigr_offsets.append(len(bigr_entries))
        bigr_buf.extend(struct.pack("<4I", len(words), len(bigr_entries), 0, 0))
        bigr_buf.extend(struct.pack(f"<{len(bigr_offsets)}I", *bigr_offsets))
        if bigr_entries:
            bigr_buf.extend(struct.pack(f"<{len(bigr_entries)}I", *bigr_entries))
        bigr_count = len(bigr_entries)
    else:
        bigr_buf.extend(struct.pack("<4I", 0, 0, 0, 0))
        bigr_count = 0

    # 8. CONV
    s2t_chars_s = sorted(set(s2t_chars), key=lambda x: x[0])
    t2s_chars_s = sorted(set(t2s_chars), key=lambda x: x[0])
    s2t_ph_s = sorted(dict(s2t_phrases).items(), key=lambda x: x[0].encode("utf-8"))
    t2s_ph_s = sorted(dict(t2s_phrases).items(), key=lambda x: x[0].encode("utf-8"))
    conv_pool = bytearray()
    conv_s2t_ph_buf = bytearray()
    s2t_max_b = 0
    for k, v in s2t_ph_s:
        kb, vb = k.encode("utf-8"), v.encode("utf-8")
        s2t_max_b = max(s2t_max_b, len(kb))
        ko = len(conv_pool)
        conv_pool.extend(kb)
        vo = len(conv_pool)
        conv_pool.extend(vb)
        conv_s2t_ph_buf.extend(struct.pack("<IIHH", ko, vo, len(kb), len(vb)))
    conv_t2s_ph_buf = bytearray()
    t2s_max_b = 0
    for k, v in t2s_ph_s:
        kb, vb = k.encode("utf-8"), v.encode("utf-8")
        t2s_max_b = max(t2s_max_b, len(kb))
        ko = len(conv_pool)
        conv_pool.extend(kb)
        vo = len(conv_pool)
        conv_pool.extend(vb)
        conv_t2s_ph_buf.extend(struct.pack("<IIHH", ko, vo, len(kb), len(vb)))

    conv_buf = bytearray()
    conv_buf.extend(
        struct.pack(
            "<8I",
            len(s2t_chars_s),
            len(s2t_ph_s),
            len(t2s_chars_s),
            len(t2s_ph_s),
            s2t_max_b,
            t2s_max_b,
            len(conv_pool),
            0,
        )
    )
    for s_cp, d_cp in s2t_chars_s:
        conv_buf.extend(struct.pack("<II", s_cp, d_cp))
    for s_cp, d_cp in t2s_chars_s:
        conv_buf.extend(struct.pack("<II", s_cp, d_cp))
    conv_buf.extend(conv_s2t_ph_buf)
    conv_buf.extend(conv_t2s_ph_buf)
    conv_buf.extend(conv_pool)
    conv_count = len(s2t_chars_s) + len(s2t_ph_s) + len(t2s_chars_s) + len(t2s_ph_s)

    # 9. EMOJ
    emoj_sorted = sorted(
        dict(emoji_entries).items(), key=lambda x: x[0].encode("utf-8")
    )
    emoj_pool = bytearray()
    emoj_ent_buf = bytearray()
    for k, v in emoj_sorted:
        kb, vb = k.encode("utf-8"), v.encode("utf-8")
        ko = len(emoj_pool)
        emoj_pool.extend(kb)
        vo = len(emoj_pool)
        emoj_pool.extend(vb)
        emoj_ent_buf.extend(struct.pack("<IIHH", ko, vo, len(kb), len(vb)))
    emoj_buf = bytearray()
    emoj_buf.extend(struct.pack("<4I", len(emoj_sorted), len(emoj_pool), 0, 0))
    emoj_buf.extend(emoj_ent_buf)
    emoj_buf.extend(emoj_pool)

    # 10. LATN
    # Sort by (key bytes, descending score, kind descending, val bytes)
    latn_dedup = {}
    for k, v, sc, kind in latn_entries:
        kl = k.lower()
        prev = latn_dedup.get((kl, v))
        if prev is None or sc > prev[0] or (sc == prev[0] and kind > prev[1]):
            latn_dedup[(kl, v)] = (sc, kind)
    latn_sorted = sorted(
        [(k, v, sc, kind) for (k, v), (sc, kind) in latn_dedup.items()],
        key=lambda x: (x[0].encode("utf-8"), -x[2], -x[3], x[1].encode("utf-8")),
    )
    latn_pool = bytearray()
    latn_ent_buf = bytearray()
    for k, v, sc, kind in latn_sorted:
        kb, vb = k.encode("utf-8"), v.encode("utf-8")
        ko = len(latn_pool)
        latn_pool.extend(kb)
        vo = len(latn_pool)
        latn_pool.extend(vb)
        latn_ent_buf.extend(
            struct.pack(
                "<IIHHhBB", ko, vo, len(kb), len(vb), clamp(sc, -32767, 32767), kind, 0
            )
        )
    latn_buf = bytearray()
    latn_buf.extend(struct.pack("<4I", len(latn_sorted), len(latn_pool), 0, 0))
    latn_buf.extend(latn_ent_buf)
    latn_buf.extend(latn_pool)

    sections = [
        (b"SYLB", sylb_buf, sylb_count),
        (b"CHAR", char_buf, len(chars_sorted)),
        (b"WORD", word_buf, len(words)),
        (b"TRIE", trie_buf, node_count),
        (b"POST", post_buf, len(all_posts)),
        (b"ABBR", abbr_buf, abbr_count),
        (b"BIGR", bigr_buf, bigr_count),
        (b"CONV", conv_buf, conv_count),
        (b"EMOJ", emoj_buf, len(emoj_sorted)),
        (b"LATN", latn_buf, len(latn_sorted)),
    ]

    header_size = 24
    dir_size = len(sections) * 16
    body_start = ((header_size + dir_size + 7) // 8) * 8

    # Build directory + payloads
    dir_buf = bytearray()
    payload = bytearray()
    cur_off = body_start
    for tag, buf, cnt in sections:
        dir_buf.extend(struct.pack("<4sIII", tag, cur_off, len(buf), cnt))
        payload.extend(buf)
        align8(payload)
        cur_off = body_start + len(payload)

    dir_pad = b"\x00" * (body_start - (header_size + dir_size))
    after_header = bytes(dir_buf) + dir_pad + bytes(payload)
    file_size = header_size + len(after_header)
    crc = zlib.crc32(after_header) & 0xFFFFFFFF
    header = struct.pack("<4s5I", b"SBZH", 1, 0, file_size, crc, len(sections))
    return header + after_header


# --- Source Parsers ---


def load_pypinyin(wheel_path: Path):
    char_readings: dict[int, list[str]] = {}
    phrase_readings: dict[str, list[str]] = {}
    with zipfile.ZipFile(wheel_path) as z:
        pdict = json.loads(z.read("pypinyin/pinyin_dict.json").decode("utf-8"))
        for cp_str, val in pdict.items():
            cp = int(cp_str)
            if not is_han(chr(cp)):
                continue
            rlist = []
            for raw in val.split(","):
                s = strip_tone(raw)
                if s and s not in rlist:
                    rlist.append(s)
            if rlist:
                char_readings[cp] = rlist

        phdict = json.loads(z.read("pypinyin/phrases_dict.json").decode("utf-8"))
        for word, syl_lists in phdict.items():
            if not all_han(word) or len(word) != len(syl_lists):
                continue
            syls = []
            ok = True
            for item in syl_lists:
                s = strip_tone(item[0]) if item else ""
                if not s:
                    ok = False
                    break
                syls.append(s)
            if ok:
                phrase_readings[word] = syls
    return char_readings, phrase_readings


def load_overrides(path: Path):
    char_ov: dict[int, list[str]] = {}
    phrase_ov: dict[str, list[list[str]]] = {}
    if not path.is_file():
        return char_ov, phrase_ov
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) < 2:
            continue
        word = parts[0].strip()
        if not all_han(word):
            continue
        readings = []
        for col in parts[1:]:
            syls = [strip_tone(t) for t in col.strip().split()]
            if len(syls) == len(word) and all(syls):
                if syls not in readings:
                    readings.append(syls)
        if not readings:
            continue
        if len(word) == 1:
            char_ov[ord(word)] = [r[0] for r in readings]
        else:
            phrase_ov[word] = readings
    return char_ov, phrase_ov


def load_jieba(path: Path) -> dict[str, int]:
    out: dict[str, int] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        parts = line.split()
        if len(parts) < 2:
            continue
        w = parts[0]
        if not all_han(w) or len(w) > 8:
            continue
        try:
            freq = int(parts[1])
        except ValueError:
            continue
        if freq > out.get(w, 0):
            out[w] = freq
    return out


CEDICT_RE = re.compile(r"^(\S+)\s+(\S+)\s+\[([^\]]+)\]\s+/(.*)/$")
SKIP_CEDICT_DEF = (
    "old variant of",
    "archaic variant of",
    "variant of ",
    "(Tw)",
    "Japanese variant",
)


def load_cedict(path: Path):
    words: dict[str, list[list[str]]] = defaultdict(list)
    cn_en: list[tuple[str, str]] = []
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        if not line or line.startswith("#"):
            continue
        m = CEDICT_RE.match(line)
        if not m:
            continue
        _trad, simp, py_str, gloss = m.groups()
        if any(tag in gloss for tag in SKIP_CEDICT_DEF):
            continue
        if all_han(simp) and 1 <= len(simp) <= 8:
            syls = [strip_tone(t) for t in py_str.split()]
            if len(syls) == len(simp) and all(syls):
                if syls not in words[simp]:
                    words[simp].append(syls)
        elif (
            2 <= len(simp) <= 8
            and any(is_han(c) for c in simp)
            and any("A" <= c <= "Z" for c in simp)
        ):
            # Clean CN-EN hybrid like A股, B超, K歌, P图
            if all(
                is_han(c) or ("A" <= c <= "Z") or ("a" <= c <= "z") or ("0" <= c <= "9")
                for c in simp
            ):
                key_parts = []
                ok = True
                for tok in py_str.split():
                    if tok.isascii() and tok.isalpha() and len(tok) == 1:
                        key_parts.append(tok.lower())
                    else:
                        s = strip_tone(tok)
                        if s:
                            key_parts.append(s)
                        else:
                            ok = False
                            break
                if ok and key_parts:
                    cn_en.append(("".join(key_parts), simp))
    return words, cn_en


def load_thuocl(paths: list[Path]) -> dict[str, int]:
    out: dict[str, int] = {}
    for p in paths:
        is_idiom = "chengyu" in p.name
        min_freq = 1 if is_idiom else 10
        for line in p.read_text(encoding="utf-8", errors="replace").splitlines():
            parts = line.strip().split()
            if not parts:
                continue
            w = parts[0]
            if not all_han(w) or len(w) < 2 or len(w) > 8:
                continue
            freq = 100
            if len(parts) >= 2:
                try:
                    freq = int(parts[1])
                except ValueError:
                    freq = 10
            if freq < min_freq:
                continue
            out[w] = max(out.get(w, 0), freq)
    return out


def load_opencc_table(path: Path) -> tuple[dict[int, int], dict[str, str]]:
    chars: dict[int, int] = {}
    phrases: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#") or "\t" not in line:
            continue
        src, dsts = line.split("\t", 1)
        dst = dsts.split(" ")[0].strip()
        if not src or not dst:
            continue
        if len(src) == 1 and len(dst) == 1:
            if src != dst:
                chars[ord(src)] = ord(dst)
        else:
            # Keep identity phrase exceptions (e.g. 皇后 -> 皇后 in STPhrases.txt) so greedy longest-match
            # blocks single-character conversion (后 -> 後) inside those phrases.
            phrases[src] = dst
    return chars, phrases


def load_emoji(path: Path) -> list[tuple[str, str]]:
    mapping: dict[str, list[str]] = defaultdict(list)

    def add(key: str, emo: str):
        if not all_han(key) or len(key) > 6:
            return
        lst = mapping[key]
        if emo not in lst and len(lst) < 3:
            lst.append(emo)

    # Curated chat triggers first so they take priority
    for k, emo in CURATED_EMOJI:
        add(k, emo)

    if not path.is_file():
        raise FileNotFoundError(f"required emoji table not found: {path}")
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        if len(cols) < 3:
            continue
        emo = cols[0].strip()
        zh_name = cols[2].strip() if len(cols) > 2 else ""
        zh_kw = cols[6].strip() if len(cols) > 6 else ""
        if zh_name:
            add(zh_name, emo)
        if zh_kw:
            for kw in zh_kw.split("|"):
                kw = kw.strip()
                if kw:
                    add(kw, emo)

    return [(k, "\x1f".join(v)) for k, v in mapping.items()]


def load_en_words(
    en_dict_path: Path, max_words: int = 10000
) -> list[tuple[str, str, int, int]]:
    en_dir = ROOT / "data" / "en-dict"
    if not en_dict_path.is_file():
        raise FileNotFoundError(
            f"required English dictionary not found: {en_dict_path}"
        )
    if not (en_dir / "v202.py").is_file():
        raise FileNotFoundError(
            f"required English dictionary decoder not found: {en_dir / 'v202.py'}"
        )
    sys.path.insert(0, str(en_dir))
    try:
        import v202  # type: ignore

        _, words = v202.decode(en_dict_path.read_bytes())
    finally:
        sys.path.pop(0)

    ranked = []
    for w, (freq, not_a_word, offensive, _sc) in words.items():
        if not_a_word or offensive:
            continue
        if not w.isascii() or not w.isalpha() or len(w) < 2 or len(w) > 24:
            continue
        ranked.append((freq, w))
    ranked.sort(key=lambda x: (-x[0], x[1]))
    out = []
    for freq, w in ranked[:max_words]:
        # Demote short 2-4 letter English words slightly below exact Han words
        score = math.log((freq + 1) / 256.0) - (2.5 if len(w) <= 4 else 1.5)
        out.append((w.lower(), w, int(round(score * 256)), 0))
    return out


def load_corpus_counts(path: Path | None):
    raw_uni: dict[str, int] = {}
    raw_bi: dict[tuple[str, str], int] = {}
    mix_uni: dict[str, float] = {}
    mix_bi: dict[tuple[str, str], float] = {}
    meta: dict = {}
    has_mix = False
    if not path:
        return raw_uni, raw_bi, mix_uni, mix_bi, meta
    with open(path, "r", encoding="utf-8") as f:
        for line in f:
            if line.startswith("# meta:"):
                try:
                    parsed = json.loads(line[len("# meta:") :].strip())
                    if isinstance(parsed, dict):
                        meta.update(parsed)
                except json.JSONDecodeError:
                    pass
                continue
            parts = line.rstrip("\n").split("\t")
            if not parts:
                continue
            if parts[0] == "U" and len(parts) >= 3:
                w = parts[1]
                if all_han(w) and 1 <= len(w) <= 8:
                    raw_uni[w] = raw_uni.get(w, 0) + int(parts[2])
                    if len(parts) >= 4:
                        has_mix = True
                        mix_uni[w] = mix_uni.get(w, 0.0) + float(parts[3])
            elif parts[0] == "B" and len(parts) >= 4:
                w1, w2 = parts[1], parts[2]
                if all_han(w1) and all_han(w2):
                    raw_bi[(w1, w2)] = raw_bi.get((w1, w2), 0) + int(parts[3])
                    if len(parts) >= 5:
                        has_mix = True
                        mix_bi[(w1, w2)] = mix_bi.get((w1, w2), 0.0) + float(parts[4])
    if not has_mix:
        tot_u = float(sum(raw_uni.values())) or 1.0
        tot_b = float(sum(raw_bi.values())) or 1.0
        mix_uni = {w: c / tot_u for w, c in raw_uni.items()}
        mix_bi = {k: c / tot_b for k, c in raw_bi.items()}
    return raw_uni, raw_bi, mix_uni, mix_bi, meta


def write_manifests(
    out_dir: Path,
    corpus_counts: Path | None,
    stats: dict,
    corpus_meta: dict | None = None,
) -> None:
    lines = [
        "SebType Chinese Binary Lexicon (zh.dict) — Source Manifest",
        "==========================================================",
        "",
        "Output license: CC BY-SA 4.0 (0% GPL).",
        "Build script & reading_overrides.tsv license: Apache-2.0.",
        "",
        "Pinned upstream sources:",
    ]
    for key in sorted(SOURCES.keys()):
        s = SOURCES[key]
        lines.append(f"- {s['desc']}")
        lines.append(f"  License: {s['license']}")
        lines.append(f"  URL:     {s['url']}")
        lines.append(f"  SHA-256: {s['sha256']}")
    emoji_path = (
        ROOT / "android" / "app" / "src" / "main" / "assets" / "emoji" / "emoji.txt"
    )
    en_dict_path = ROOT / "data" / "en-dict" / "en_US.dict"
    ov_path = HERE / "reading_overrides.tsv"
    lines.extend(
        [
            f"- Unicode CLDR emoji.txt ({emoji_path.relative_to(ROOT)})",
            "  License: Unicode-3.0",
            f"  SHA-256: {sha256_file(emoji_path)}",
            f"- SebType en_US.dict ({en_dict_path.relative_to(ROOT)})",
            "  License: AOSP LatinIME en_US word list (Apache-2.0; Includes Dictionaries © Lexiteria LLC, used by permission) + wordfreq frequencies by Robyn Speer (CC BY-SA 4.0) + SCOWL en_US-large word check (Kevin Atkinson)",
            f"  SHA-256: {sha256_file(en_dict_path)}",
            f"- SebType reading_overrides.tsv ({ov_path.relative_to(ROOT)})",
            "  License: Apache-2.0",
            f"  SHA-256: {sha256_file(ov_path)}",
        ]
    )
    if corpus_counts:
        counts_sha = sha256_file(corpus_counts)
        params = (corpus_meta or {}).get("params") or {}
        disc = (corpus_meta or {}).get("discovery") or {}
        wiki_rev = params.get("wiki_parquet_revision")
        wiki_manifest = params.get("wiki_parquet_manifest_sha256")
        if wiki_rev and wiki_manifest:
            wiki_rev_str = f" (rev {wiki_rev}, manifest sha256 {wiki_manifest[:16]}...)"
        elif wiki_rev:
            wiki_rev_str = f" (rev {wiki_rev})"
        elif wiki_manifest:
            wiki_rev_str = f" (rev unverified, manifest sha256 {wiki_manifest[:16]}...)"
        else:
            wiki_rev_str = ""
        lines.extend(
            [
                f"- SebType non-LCCC Chinese LM train-split counts ({corpus_counts.name})",
                "  Generator: data/chinese/extract_counts.py (full-lexicon segmentation + Wikipedia train-title & PMI/entropy discovery) over tools/chinese-lm/corpus.py non-LCCC train splits",
                f"  Sources: Wikipedia 20231101.zh{wiki_rev_str} articles & train-split titles / Wikinews / Wikibooks / Wikiquote / Wikivoyage / Wikisource (vernacular) (CC BY-SA 4.0), Tatoeba (CC BY 2.0 FR), OpenAssistant oasst2 / KdConv / HundredCV-Chat / synthetic-colloquial (Apache-2.0), Chinese Meetings (CC BY-SA 4.0); see tools/chinese-lm/SOURCES.md",
                "  License: CC BY-SA 4.0 (aggregate, 0% GPL)",
                f"  SHA-256: {counts_sha}",
            ]
        )
        if params:
            param_str = ", ".join(
                f"{k}={params[k]}"
                for k in sorted(params.keys())
                if params[k] is not None
            )
            lines.append(f"  Extract params: {param_str}")
        if disc:
            disc_str = ", ".join(
                f"{k}={disc[k]}"
                for k in (
                    "wiki_titles_loaded",
                    "wiki_accepted",
                    "pmi_sfx_accepted",
                    "pmi_accepted",
                    "total_discovered",
                )
                if k in disc
            )
            if disc_str:
                lines.append(f"  Discovery: {disc_str}")
    lines.extend(
        [
            "",
            "Build summary:",
            *(f"  {k}: {v}" for k, v in stats.items()),
            "",
        ]
    )
    (out_dir / "SOURCE.txt").write_text("\n".join(lines), encoding="utf-8")

    lic = """SebType zh.dict License Notice
==============================

The compiled Chinese binary lexicon `zh.dict` is licensed under the
Creative Commons Attribution-ShareAlike 4.0 International License (CC BY-SA 4.0):
https://creativecommons.org/licenses/by-sa/4.0/

It contains zero GPL-licensed material. It is compiled from the following
openly licensed upstream works (see SOURCE.txt for exact pinned revisions
and SHA-256 checksums):

- jieba dict.txt — MIT License (Copyright Sun Junyi)
- pypinyin — MIT License (Copyright mozillazg; phrase data incorporates CC-CEDICT under CC BY-SA)
- THUOCL — MIT License (Copyright THUNLP, Tsinghua University)
- CC-CEDICT — Creative Commons Attribution-ShareAlike 4.0 International (MDBG, https://cc-cedict.org/wiki/, modified)
- OpenCC dictionaries — Apache License 2.0 (Copyright Carbo Kuo)
- Unicode CLDR emoji annotations — Unicode License v3
- SebType reading_overrides.tsv — Apache License 2.0
- SebType non-LCCC Chinese LM train-split corpus counts & lexical discovery (when --corpus-counts is passed; see SOURCE.txt and tools/chinese-lm/SOURCES.md): Wikimedia Chinese dumps & Wikipedia 20231101.zh train-split titles (CC BY-SA 4.0), Tatoeba (CC BY 2.0 FR), OpenAssistant oasst2 / KdConv / HundredCV-Chat / synthetic-colloquial (Apache-2.0), Chinese Meetings (CC BY-SA 4.0)
- SebType en_US.dict (data/en-dict/en_US.dict):
  - Words from AOSP LatinIME en_US word list (Copyright The Android Open Source Project, Apache-2.0;
    Includes Dictionaries © Lexiteria LLC. Used by permission.)
  - Word frequencies from wordfreq by Robyn Speer (https://github.com/rspeer/wordfreq), licensed under
    CC BY-SA 4.0 (https://creativecommons.org/licenses/by-sa/4.0/), containing data from Google Books Ngrams,
    the Leeds Internet Corpus, Wikipedia, ParaCrawl, OPUS OpenSubtitles 2018 (http://www.opensubtitles.org/),
    Twitter, and SUBTLEX (Marc Brysbaert et al.).
  - Added words checked against SCOWL en_US-large (https://wordlist.aspell.net):
      Copyright 2000-2026 by Kevin Atkinson
      Permission to use, copy, modify, distribute, and sell any part of SCOWLv2, or word lists created
      from it, is hereby granted without fee, provided that the above copyright notice appears in all
      copies and that both the above copyright notice and this notice appear in supporting documentation.
      Kevin Atkinson makes no representations about the suitability of this database for any purpose.
      It is provided "as is" without express or implied warranty.
"""
    (out_dir / "LICENSE").write_text(lic, encoding="utf-8")


def build(args) -> None:
    cache_dir = Path(args.cache).expanduser()
    out_dir = Path(args.out).expanduser()
    out_dir.mkdir(parents=True, exist_ok=True)

    # 1. Fetch & verify all pinned sources
    fetched = {
        k: fetch_source(cache_dir, spec, offline=args.offline)
        for k, spec in SOURCES.items()
    }

    # 2. Load readings, overrides, and lexicons
    char_readings, phrase_readings = load_pypinyin(fetched["pypinyin"])
    char_ov, phrase_ov = load_overrides(HERE / "reading_overrides.tsv")
    for cp, rlist in char_ov.items():
        existing = char_readings.get(cp, [])
        merged = list(rlist)
        for r in existing:
            if r not in merged:
                merged.append(r)
        char_readings[cp] = merged

    jieba_freq = load_jieba(fetched["jieba"])
    cedict_words, cedict_cn_en = load_cedict(fetched["cedict"])
    thuocl_freq = load_thuocl([fetched[f"thuocl_{n}"] for n in THUOCL_FILES])
    corpus_uni_raw, corpus_bi_raw, corpus_uni_mix, corpus_bi_mix, corpus_meta = (
        load_corpus_counts(Path(args.corpus_counts) if args.corpus_counts else None)
    )
    if args.extract_record:
        rec_path = Path(args.extract_record).expanduser()
        if rec_path.is_file():
            rec_data = json.loads(rec_path.read_text(encoding="utf-8"))
            if isinstance(rec_data, dict):
                for key in ("params", "discovery"):
                    if rec_data.get(key):
                        corpus_meta[key] = rec_data[key]

    # OpenCC tables
    st_ch, st_ph = load_opencc_table(fetched["opencc_st_chars"])
    st_ph_ch, st_ph_multi = load_opencc_table(fetched["opencc_st_phrases"])
    st_ch.update(st_ph_ch)
    st_ph.update(st_ph_multi)

    ts_ch, ts_ph = load_opencc_table(fetched["opencc_ts_chars"])
    ts_ph_ch, ts_ph_multi = load_opencc_table(fetched["opencc_ts_phrases"])
    ts_ch.update(ts_ph_ch)
    ts_ph.update(ts_ph_multi)

    # 3. Collect character set (prioritize all chars in vocab + pypinyin BMP Han up to 65000)
    used_chars: set[int] = set()
    for d in (jieba_freq, cedict_words, thuocl_freq, corpus_uni_raw, phrase_ov):
        for w in d:
            for ch in w:
                cp = ord(ch)
                if cp in char_readings:
                    used_chars.add(cp)
    # Also include all remaining BMP Han chars from pypinyin (fits easily under 65535!)
    for cp in sorted(char_readings.keys()):
        if len(used_chars) >= 65000:
            break
        if cp <= 0x9FFF:
            used_chars.add(cp)

    chars_sorted = sorted(used_chars)
    cp_to_cid = {cp: idx for idx, cp in enumerate(chars_sorted)}

    # 4. Blend vocabulary scores & select words
    has_corpus = bool(corpus_uni_raw)
    total_uni_mix = float(sum(corpus_uni_mix.values())) or 1.0

    all_vocab = (
        set(jieba_freq.keys())
        | set(cedict_words.keys())
        | set(thuocl_freq.keys())
        | set(phrase_ov.keys())
    )
    if has_corpus:
        # Include corpus-attested words (single chars >= 1; multi-char >= 3 from full-lexicon extraction)
        for w, c in corpus_uni_raw.items():
            if len(w) == 1 or c >= 3:
                all_vocab.add(w)
    # Guarantee all used single chars are present
    for cp in chars_sorted:
        all_vocab.add(chr(cp))

    total_jf = float(sum(jieba_freq.values())) or 1.0
    total_tf = float(sum(thuocl_freq.values())) or 1.0

    single_raw: dict[str, tuple[float, int, float, float, float]] = {}
    single_probs: dict[str, float] = {}
    multi_candidates: list[tuple[float, int, int, int, str, float]] = []
    for w in all_vocab:
        if not all(ord(c) in cp_to_cid for c in w):
            continue
        rc = corpus_uni_raw.get(w, 0)
        cm = corpus_uni_mix.get(w, 0.0)
        jf = jieba_freq.get(w, 0)
        tf = thuocl_freq.get(w, 0)
        in_cedict = w in cedict_words
        in_ov = w in phrase_ov
        p_j = jf / total_jf
        p_t = tf / total_tf
        # Gentle prior for CC-CEDICT so dictionary words survive without overpowering corpus-attested modern words
        p_dict = (1.0e-8 if in_cedict else 0.0) + (3.0e-6 if in_ov else 0.0)
        if has_corpus:
            p_c = cm / total_uni_mix
            prob = 0.68 * p_c + 0.26 * p_j + 0.06 * p_t + p_dict
        else:
            p_c = 0.0
            prob = 0.84 * p_j + 0.16 * p_t + p_dict
        if len(w) == 1:
            single_raw[w] = (p_c, rc, p_j, p_t, p_dict, in_cedict)
            single_probs[w] = max(prob, 1.0e-8)
        else:
            # Principled per-source survival cutoffs (#779):
            # - always keep overrides and CC-CEDICT
            # - keep THUOCL with tf >= 20 (or corpus-attested rc >= 3)
            # - keep jieba with jf >= 5 (or corpus-attested rc >= 3)
            # - keep discovered corpus words with rc >= 3 (already filtered by Wiki/PMI+entropy in extract_counts.py)
            survives = in_ov or in_cedict or tf >= 20 or jf >= 5 or rc >= 3
            if not survives:
                continue
            # Sort by true unclamped score + raw counts before applying the log-prob floor
            multi_candidates.append((prob, rc, jf, tf, w, max(prob, 2.0e-8)))

    # Keep all single chars + top max_words multi-char words
    max_multi = args.max_words
    multi_candidates.sort(key=lambda x: (-x[0], -x[1], -x[2], -x[3], x[4]))
    top_multi = [
        (w, floored) for _p, _rc, _jf, _tf, w, floored in multi_candidates[:max_multi]
    ]

    if has_corpus:
        # Calibrate single-char priors from corpus standalone + corpus in-word usage rather than 2012 jieba
        # single-char counts (which inflate rare/traditional chars like 簡, 僭, 鍏, 紟 over 健, 卫, 委, 肮).
        # Preserve the total single-char mass relative to multi-char words.
        tot_single_target = sum(single_probs.values()) or 1.0
        in_word_mass: dict[str, float] = defaultdict(float)
        for w, cm in corpus_uni_mix.items():
            if len(w) >= 2 and cm > 0.0:
                mass = cm / total_uni_mix
                for ch in w:
                    in_word_mass[ch] += mass
        tot_iw = sum(in_word_mass.values()) or 1.0
        tot_sc = sum(v[0] for v in single_raw.values()) or 1.0
        tot_jc = sum(v[2] for v in single_raw.values() if v[1] > 0) or 1.0
        for ch, (p_c, rc, p_j, p_t, p_dict, in_cedict) in single_raw.items():
            iw_ch = in_word_mass.get(ch, 0.0)
            f_c = p_c / tot_sc
            f_iw_raw = iw_ch / tot_iw
            # Smooth saturation prevents mega-frequent compound-glue chars (e.g. 进 in 进行)
            # from drowning out standalone #1 chars (今), while bound morphemes (健, 肮, 卫, 委) keep full rescue.
            f_iw = f_iw_raw / (1.0 + f_iw_raw / 1.0e-3)
            f_j = (p_j / tot_jc) if rc > 0 else 0.0
            # Add a small corpus-attested CC-CEDICT single-char prior so that, combined with the
            # standalone/in-word/jieba terms above, everyday bound-morpheme chars (e.g. 肮 in 肮脏)
            # stay above PinyinLattice's kCommonSingleCharFloor (-15.0) while unattested traditional chars stay buried.
            p_cedict_sc = 1.5e-7 if (in_cedict and (rc > 0 or iw_ch > 0.0)) else 0.0
            prob_ch = (
                tot_single_target * (0.68 * f_c + 0.27 * f_iw + 0.05 * f_j)
                + 0.01 * p_t
                + p_dict
                + p_cedict_sc
            )
            single_probs[ch] = max(prob_ch, 1.0e-8)

    kept_words: list[tuple[str, float]] = (
        sorted(single_probs.items(), key=lambda x: (-x[1], x[0])) + top_multi
    )

    raw_weights = [p for _, p in kept_words]
    total_mass = sum(raw_weights) or 1.0
    word_probs: list[float] = []
    words_out: list[tuple[list[int], int]] = []
    word_to_id: dict[str, int] = {}
    for (w, _sc), mass in zip(kept_words, raw_weights):
        wid = len(words_out)
        word_to_id[w] = wid
        cids = [cp_to_cid[ord(c)] for c in w]
        prob = mass / total_mass
        word_probs.append(prob)
        logp = math.log(max(prob, 1e-12))
        words_out.append((cids, int(round(logp * 256))))

    # 5. Resolve readings for multi-char words & estimate per-(char, syl) weights
    char_syl_mass: dict[tuple[int, int], float] = defaultdict(float)

    # Subword reading table for segmentation-aware polyphonic fallback composition
    # (priority: phrase_ov > phrase_readings > cedict_words)
    subword_readings: dict[str, list[int]] = {}
    for _sw, _rlist in cedict_words.items():
        if len(_sw) >= 2 and _rlist:
            subword_readings[_sw] = [SYL_TO_ID[s] for s in _rlist[0]]
    for _sw, _syls in phrase_readings.items():
        if len(_sw) >= 2:
            subword_readings[_sw] = [SYL_TO_ID[s] for s in _syls]
    for _sw, _rlist in phrase_ov.items():
        if len(_sw) >= 2 and _rlist:
            subword_readings[_sw] = [SYL_TO_ID[s] for s in _rlist[0]]

    word_logp: dict[str, float] = {
        w: words_out[wid][1] / 256.0 for w, wid in word_to_id.items()
    }
    _LEFT_BRANCH_SUFFIXES = frozenset(
        "期区化性度率者员机费站馆店院厂室局部委会网器仪表卡码法学论史界派式型"
    )
    compose_cache: dict[str, list[list[int]]] = {}

    def compose_subword_readings(
        w: str, top_k: int = 3, margin: float = 3.5
    ) -> list[list[int]]:
        """Top-K Viterbi word-boundary-respecting segmentation over lexicon log-probs.

        Prefers well-attested multi-char constituent subwords and left-branching [2+1]
        noun-suffix splits (e.g. 成长+期, 都市+区, 还本+付息), and collects distinct readings
        from top alternative segmentations within `margin` log-prob of the best split.
        """
        if top_k == 3 and margin == 3.5:
            cached = compose_cache.get(w)
            if cached is not None:
                return cached
        n = len(w)
        token_penalty = -0.6
        dp: list[list[tuple[float, tuple[str, ...]]]] = [[] for _ in range(n + 1)]
        dp[0] = [(0.0, ())]
        for i in range(n):
            if not dp[i]:
                continue
            max_j = min(n, i + 6)
            for j in range(i + 1, max_j + 1):
                if i == 0 and j == n:
                    continue
                sub = w[i:j]
                sc = word_logp.get(sub)
                if sc is None:
                    if j == i + 1:
                        sc = -18.5
                    else:
                        continue
                bonus = 0.0
                if j - i >= 2 and sub in subword_readings and sc >= -16.0:
                    bonus += 1.0
                    # Left-branching 2+1 noun-suffix compounds (e.g. 成长+期, 都市+区)
                    if n == 3 and i == 0 and j == 2 and w[2] in _LEFT_BRANCH_SUFFIXES:
                        bonus += 1.0
                step = sc + token_penalty + bonus
                for base_sc, segs in dp[i]:
                    dp[j].append((base_sc + step, segs + (sub,)))
            for j in range(i + 1, max_j + 1):
                if len(dp[j]) > top_k:
                    dp[j].sort(key=lambda x: (-x[0], x[1]))
                    dp[j] = dp[j][:top_k]
        dp[n].sort(key=lambda x: (-x[0], x[1]))
        best_sc = dp[n][0][0]
        readings: list[list[int]] = []
        for sc, segs in dp[n]:
            if best_sc - sc > margin:
                break
            composed: list[int] = []
            for s in segs:
                if len(s) >= 2:
                    sr = subword_readings.get(s)
                    if sr is not None:
                        composed.extend(sr)
                    else:
                        composed.extend(
                            compose_subword_readings(s, top_k=1, margin=0.0)[0]
                        )
                else:
                    composed.append(SYL_TO_ID[char_readings[ord(s)][0]])
            if composed not in readings:
                readings.append(composed)
        if top_k == 3 and margin == 3.5:
            compose_cache[w] = readings
        return readings

    def resolve_multi_readings(w: str) -> list[list[int]]:
        if w in phrase_ov:
            return [[SYL_TO_ID[s] for s in r] for r in phrase_ov[w]]
        out: list[list[int]] = []
        if w in phrase_readings:
            out.append([SYL_TO_ID[s] for s in phrase_readings[w]])
        if w in cedict_words:
            for r in cedict_words[w]:
                sids = [SYL_TO_ID[s] for s in r]
                if sids not in out:
                    # Only keep secondary CEDICT reading if each char actually has that reading
                    if all(
                        r[i] in char_readings.get(ord(w[i]), ()) for i in range(len(w))
                    ):
                        out.append(sids)
        if not out:
            char_fb = [SYL_TO_ID[char_readings[ord(c)][0]] for c in w]
            for composed in compose_subword_readings(w):
                if composed not in out:
                    out.append(composed)
            if char_fb not in out:
                # Preserve character-fallback reading as secondary whenever composition changes it
                out.append(char_fb)
        return out[:3]  # primary + up to 2 alternative/fallback readings

    postings_by_syls: list[tuple[tuple[int, ...], int, int]] = []
    abbr_candidates: dict[int, list[tuple[int, int]]] = defaultdict(
        list
    )  # abbr_key -> [(uni_q8, wid)]

    # Multi-char words first (so they accumulate char_syl_mass!)
    for (w, _sc), mass in zip(kept_words, raw_weights):
        if len(w) < 2:
            continue
        wid = word_to_id[w]
        uni_q8 = words_out[wid][1]
        rlists = resolve_multi_readings(w)
        for idx, sids in enumerate(rlists):
            pen_q6 = (
                0 if idx == 0 else 96
            )  # ~1.5 log-prob penalty for secondary phrase reading
            postings_by_syls.append((tuple(sids), wid, pen_q6))
            if idx == 0:
                for ch, sid in zip(w, sids):
                    char_syl_mass[(ord(ch), sid)] += mass
        # Abbreviation index for 2..4 char words using primary reading
        if 2 <= len(w) <= 4:
            sids = rlists[0]
            inits = [initial_of(CANONICAL_SYLLABLES[sid - 1]) for sid in sids]
            if all(inits):
                key = len(inits) << 25
                for i, iid in enumerate(inits):
                    key |= iid << (20 - i * 5)
                abbr_candidates[key].append((uni_q8, wid))

    # Single-char postings with per-(char, syl) ratio penalties
    for cp in chars_sorted:
        ch = chr(cp)
        wid = word_to_id[ch]
        rlist = char_readings[cp]
        sids = [SYL_TO_ID[r] for r in rlist if r in SYL_TO_ID]
        if not sids:
            continue
        masses = [char_syl_mass.get((cp, sid), 0.0) for sid in sids]
        # Credit standalone single-char occurrences to the primary reading so function-word polyphones
        # (了/le vs liao, 的/de vs di, 和/he vs huo, 都/dou vs du, 着/zhe vs zhao) do not over-weight rare readings.
        masses[0] += 0.5 * single_probs.get(ch, 0.0)
        # Structural adverbial particle 地 (de, e.g. 慢慢地) occurs standalone rather than inside 2-char words,
        # so credit a modest share of standalone mass to its overridden `de` reading (keeps 地 top-4 on `de`).
        if ch == "地" and len(sids) >= 2 and sids[1] == SYL_TO_ID["de"]:
            masses[1] += 0.15 * single_probs.get(ch, 0.0)
        # Give the override/primary reading a floor so it stays primary unless strongly contradicted
        max_m = max(masses) if masses else 0.0
        if cp in char_ov:
            masses[0] = max(masses[0], max_m * 1.5 + 1.0e-12)
        elif masses[0] == 0.0 and max_m == 0.0:
            masses[0] = 1.0
        best_m = max(masses) or 1.0
        for i, (sid, m) in enumerate(zip(sids, masses)):
            if i == 0:
                pen_q6 = 0
            else:
                ratio = m / best_m if best_m > 0 else 0.0
                if ratio < 0.002 and cp not in char_ov:
                    # Keep reading in CHAR for charReadings(), skip bogus low-ratio posting unless overridden
                    if i > 1:
                        continue
                    pen_q6 = 384  # -6.0 log-prob penalty
                else:
                    pen_q6 = int(round(max(0.0, -math.log(max(ratio, 1e-4))) * 64))
            postings_by_syls.append(((sid,), wid, pen_q6))

    # Prune ABBR top-K (24 for 2-init, 16 for 3-init, 12 for 4-init)
    abbr_map: dict[int, list[int]] = {}
    for key, items in abbr_candidates.items():
        length = key >> 25
        cap = 24 if length == 2 else 16 if length == 3 else 12
        items.sort(key=lambda x: (-x[0], x[1]))
        abbr_map[key] = [wid for _, wid in items[:cap]]

    # 6. Word Bigrams (from --corpus-counts if provided), using true raw counts for filtering and
    #    empirical-Bayes shrinkage with domain-balanced conditional probabilities for ranking & scoring.
    bigr_map: dict[int, list[tuple[int, int]]] = defaultdict(list)
    if corpus_bi_raw:
        prev_bi_raw_totals: dict[int, int] = defaultdict(int)
        prev_bi_mix_totals: dict[int, float] = defaultdict(float)
        candidates_bi: list[tuple[int, float, int, int, str]] = []
        for (w1, w2), cnt in corpus_bi_raw.items():
            if cnt < 3:
                continue
            id1 = word_to_id.get(w1)
            id2 = word_to_id.get(w2)
            if id1 is not None and id2 is not None:
                bmix = corpus_bi_mix.get((w1, w2), 0.0)
                prev_bi_raw_totals[id1] += cnt
                prev_bi_mix_totals[id1] += bmix
                candidates_bi.append((cnt, bmix, id1, id2, w1))
        scored_bi: list[tuple[float, int, int, int]] = []
        for cnt, bmix, id1, id2, w1 in candidates_bi:
            raw_denom = max(corpus_uni_raw.get(w1, 0), prev_bi_raw_totals[id1])
            mix_denom = max(corpus_uni_mix.get(w1, 0.0), prev_bi_mix_totals[id1])
            # Shrink low raw-count bigrams using unweighted raw count, applied to domain-balanced P(w2|w1)
            shrink = max(cnt - 0.75, 0.25) / (cnt + 5.0)
            p_raw = max(cnt - 0.75, 0.25) / (raw_denom + 5.0)
            p_mix = (bmix / mix_denom) * shrink if mix_denom > 0.0 else p_raw
            p_bi = min(0.99, max(p_mix, 1e-12))
            p_u2 = word_probs[id2]
            # Only keep bigrams that meaningfully lift over unigram backoff (exp(-1.5) ≈ 0.223; filter below 0.30)
            lift = p_bi / max(p_u2, 1e-12)
            if lift < 0.30 and cnt < 20:
                continue
            info_score = bmix * max(0.25, math.log(max(lift, 1.0)))
            nlogp_q6 = int(round(max(0.0, -math.log(max(p_bi, 1e-12))) * 64))
            scored_bi.append((info_score, id1, id2, nlogp_q6))
        scored_bi.sort(key=lambda x: (-x[0], x[1], x[2]))
        for _sc, id1, id2, nlogp_q6 in scored_bi[: args.max_bigrams]:
            bigr_map[id1].append((id2, nlogp_q6))

    # 7. Emoji & Latin / CN-EN / Pinned
    emoji_entries = load_emoji(
        ROOT / "android" / "app" / "src" / "main" / "assets" / "emoji" / "emoji.txt"
    )
    latn_entries: list[tuple[str, str, int, int]] = []
    latn_entries.extend(
        load_en_words(ROOT / "data" / "en-dict" / "en_US.dict", max_words=10000)
    )
    for k, v in cedict_cn_en[:500]:
        latn_entries.append((k, v, round(-4.0 * 256), 1))
    for k, v in CURATED_CN_EN:
        latn_entries.append((k, v, round(-2.0 * 256), 1))
    for k, v, sc in PINNED_SHORTCUTS:
        latn_entries.append((k, v, int(round(sc * 256)), 2))

    # 8. Pack binary
    char_table = [
        (cp, [SYL_TO_ID[r] for r in char_readings[cp] if r in SYL_TO_ID])
        for cp in chars_sorted
    ]
    data = pack_zh_dict(
        chars=char_table,
        words=words_out,
        postings_by_syls=postings_by_syls,
        abbr_map=abbr_map,
        bigrams=bigr_map,
        s2t_chars=list(st_ch.items()),
        t2s_chars=list(ts_ch.items()),
        s2t_phrases=list(st_ph.items()),
        t2s_phrases=list(ts_ph.items()),
        emoji_entries=emoji_entries,
        latn_entries=latn_entries,
    )

    out_path = out_dir / "zh.dict"
    tmp_path = out_dir / "zh.dict.tmp"
    tmp_path.write_bytes(data)
    tmp_path.replace(out_path)

    stats = {
        "file_bytes": len(data),
        "file_mb": f"{len(data) / (1024 * 1024):.2f} MB",
        "sha256": hashlib.sha256(data).hexdigest(),
        "syllables": len(CANONICAL_SYLLABLES),
        "chars": len(char_table),
        "words": len(words_out),
        "postings": len(postings_by_syls),
        "abbr_keys": len(abbr_map),
        "bigrams": sum(len(v) for v in bigr_map.values()),
        "s2t_phrases": len(st_ph),
        "t2s_phrases": len(ts_ph),
        "emoji_keys": len(emoji_entries),
        "latn_entries": len(latn_entries),
    }
    write_manifests(
        out_dir,
        Path(args.corpus_counts) if args.corpus_counts else None,
        stats,
        corpus_meta=corpus_meta,
    )
    print(f"Built {out_path} ({stats['file_mb']}, sha256={stats['sha256'][:16]}...)")
    for k, v in stats.items():
        if k not in ("file_bytes", "file_mb", "sha256"):
            print(f"  {k}: {v}")


def main() -> int:
    ap = argparse.ArgumentParser(
        description="Build SebType's openly licensed zh.dict binary lexicon"
    )
    ap.add_argument(
        "--out",
        default=str(ROOT / "build" / "zh-dict"),
        help="Output directory",
    )
    ap.add_argument(
        "--cache",
        default=str(Path.home() / "scratch/SebType/cache"),
        help="Download cache directory",
    )
    ap.add_argument(
        "--corpus-counts",
        default=None,
        help="Optional TSV of train-split unigram/bigram counts",
    )
    ap.add_argument(
        "--extract-record",
        default=None,
        help="Optional JSON provenance record from extract_counts.py",
    )
    ap.add_argument(
        "--max-words", type=int, default=800000, help="Maximum multi-char words to keep"
    )
    ap.add_argument(
        "--max-bigrams", type=int, default=2000000, help="Maximum word bigrams to keep"
    )
    ap.add_argument(
        "--offline",
        action="store_true",
        help="Fail instead of downloading missing cache files",
    )
    args = ap.parse_args()
    build(args)
    return 0


if __name__ == "__main__":
    sys.exit(main())
