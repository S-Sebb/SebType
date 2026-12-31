//! Builds SebType's openly licensed Chinese binary lexicon (`zh.dict`, SBZH v1) — zero GPL.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::Value;

use crate::util::{
    align8, crc32, default_home_cache, expand_tilde, fetch_source, load_opencc_table,
    pack_conv_section, repo_root, sha256_bytes, sha256_file, SourceSpec,
};
use crate::v202;

pub const SOURCES: &[SourceSpec] = &[
    SourceSpec {
        key: "jieba",
        url: "https://raw.githubusercontent.com/fxsjy/jieba/67fa2e36e72f69d9134b8a1037b83fbb070b9775/jieba/dict.txt",
        sha256: "7197c3211ddd98962b036cdf40324d1ea2bfaa12bd028e68faa70111a88e12a8",
        filename: "7197c3211ddd98962b036cdf40324d1ea2bfaa12bd028e68faa70111a88e12a8-dict.txt",
        license: "MIT",
        desc: "jieba dict.txt (commit 67fa2e36e72f)",
    },
    SourceSpec {
        key: "pypinyin",
        url: "https://files.pythonhosted.org/packages/b9/7b/4cabc76fcc21c3c7d5c671d8783984d30ac9d3bb387c4ba784fca3cdfa3a/pypinyin-0.55.0-py2.py3-none-any.whl",
        sha256: "d53b1e8ad2cdb815fb2cb604ed3123372f5a28c6f447571244aca36fc62a286f",
        filename: "wheels/pypinyin-0.55.0-py2.py3-none-any.whl",
        license: "MIT",
        desc: "pypinyin 0.55.0 (pinyin_dict.json, phrases_dict.json)",
    },
    SourceSpec {
        key: "cedict",
        url: "https://raw.githubusercontent.com/krmanik/cedict-json/63c2569948629323b515833930fdd10f285401b6/cedict_ts.u8",
        sha256: "8e2c8bf1086cce7d3a66341d24b1151555fc9751b08dbf92a61706348e1cdacc",
        filename: "cedict_ts.u8",
        license: "CC BY-SA 4.0",
        desc: "CC-CEDICT pinned snapshot (commit 63c256994862)",
    },
    SourceSpec {
        key: "opencc_st_phrases",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/STPhrases.txt",
        sha256: "17fece21a28f3db2dc32397abd73d21ae73261c3f295fa6a3fe64b5e8d8b554b",
        filename: "17fece21a28f3db2dc32397abd73d21ae73261c3f295fa6a3fe64b5e8d8b554b-STPhrases.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 STPhrases.txt",
    },
    SourceSpec {
        key: "opencc_st_chars",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/STCharacters.txt",
        sha256: "ed1d268e0ad028511dcf5b0089faed0a980ad332449ec11d481ceefde6879f41",
        filename: "ed1d268e0ad028511dcf5b0089faed0a980ad332449ec11d481ceefde6879f41-STCharacters.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 STCharacters.txt",
    },
    SourceSpec {
        key: "opencc_ts_phrases",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/TSPhrases.txt",
        sha256: "504169029c43f7f234b8e2ae470720af3657675c5574ff8aa0feb257e1dc5ce2",
        filename: "504169029c43f7f234b8e2ae470720af3657675c5574ff8aa0feb257e1dc5ce2-TSPhrases.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 TSPhrases.txt",
    },
    SourceSpec {
        key: "opencc_ts_chars",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/TSCharacters.txt",
        sha256: "6b5a0a799bea2bb22c001f635eaa3fc2904310f0c08addbff275477a80ecf09a",
        filename: "6b5a0a799bea2bb22c001f635eaa3fc2904310f0c08addbff275477a80ecf09a-TSCharacters.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 TSCharacters.txt",
    },
    SourceSpec {
        key: "opencc_tw_variants",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/TWVariants.txt",
        sha256: "30e6f8395edbfdd74e293fd8b9c62105d787c849fbb208d2a7832eac696734d7",
        filename: "30e6f8395edbfdd74e293fd8b9c62105d787c849fbb208d2a7832eac696734d7-TWVariants.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 TWVariants.txt",
    },
    SourceSpec {
        key: "opencc_jp_variants",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/JPVariants.txt",
        sha256: "db09543db11ffd42a2556070f3d0a8e2c0168726463bd5f8d530f3e54a5afab8",
        filename: "db09543db11ffd42a2556070f3d0a8e2c0168726463bd5f8d530f3e54a5afab8-JPVariants.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 JPVariants.txt",
    },
    SourceSpec {
        key: "thuocl_THUOCL_chengyu.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_chengyu.txt",
        sha256: "c339d5d6e37d4f8ecdcb82f2a02b7fdfc66796f0a5215155f2aff8a77e89a7eb",
        filename: "thuocl/THUOCL_chengyu.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_chengyu.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_IT.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_IT.txt",
        sha256: "e8cd42c9f5559735fa3bfb91515cbe051f991efd4a803038a1d5c0da85af3526",
        filename: "thuocl/THUOCL_IT.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_IT.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_caijing.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_caijing.txt",
        sha256: "68e63d2009e59c6f388eeaa789d19b6a681657de3e8e56cc3479b21cd8548542",
        filename: "thuocl/THUOCL_caijing.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_caijing.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_diming.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_diming.txt",
        sha256: "ca5574399da5750a2c36dc373f36e31a66ed1f8a4b21646df6ca44ec0b888d89",
        filename: "thuocl/THUOCL_diming.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_diming.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_food.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_food.txt",
        sha256: "084caa96ad4f976720003e9420097ba7cb5ddbb17f9f8c8f76bc4b8e0cc777fd",
        filename: "thuocl/THUOCL_food.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_food.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_medical.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_medical.txt",
        sha256: "a01f39f1677af0b6a620bbc68bf293e8e436f06248b74adb625cd61d9ad7bbcd",
        filename: "thuocl/THUOCL_medical.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_medical.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_law.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_law.txt",
        sha256: "8ef1a5f41052ac95dedde88b167c5031a43b3e0211bf128b6125736cc76ef7b2",
        filename: "thuocl/THUOCL_law.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_law.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_car.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_car.txt",
        sha256: "58ffd756b89e8574852bc72c254276a1d7fa8821342eb3cbf3be73ca33ab921c",
        filename: "thuocl/THUOCL_car.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_car.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_animal.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_animal.txt",
        sha256: "bcdc95a32fe713d4bc32957ae26174e3b464908e318e821c9abb295e90249145",
        filename: "thuocl/THUOCL_animal.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_animal.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_lishimingren.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_lishimingren.txt",
        sha256: "d0e5094016e6db8c55d363dc022f48f7b1753cf6d07e216f63cf522ce8e53605",
        filename: "thuocl/THUOCL_lishimingren.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_lishimingren.txt (commit a30ce79d895d)",
    },
];

pub const CANONICAL_SYLLABLES: &[&str] = &[
    "a", "ai", "an", "ang", "ao", "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng", "bi",
    "bian", "biao", "bie", "bin", "bing", "bo", "bu", "ca", "cai", "can", "cang", "cao", "ce",
    "cen", "ceng", "cha", "chai", "chan", "chang", "chao", "che", "chen", "cheng", "chi", "chong",
    "chou", "chu", "chua", "chuai", "chuan", "chuang", "chui", "chun", "chuo", "ci", "cong", "cou",
    "cu", "cuan", "cui", "cun", "cuo", "da", "dai", "dan", "dang", "dao", "de", "dei", "den",
    "deng", "di", "dia", "dian", "diao", "die", "ding", "diu", "dong", "dou", "du", "duan", "dui",
    "dun", "duo", "e", "ei", "en", "eng", "er", "fa", "fan", "fang", "fei", "fen", "feng", "fiao",
    "fo", "fou", "fu", "ga", "gai", "gan", "gang", "gao", "ge", "gei", "gen", "geng", "gong",
    "gou", "gu", "gua", "guai", "guan", "guang", "gui", "gun", "guo", "ha", "hai", "han", "hang",
    "hao", "he", "hei", "hen", "heng", "hm", "hng", "hong", "hou", "hu", "hua", "huai", "huan",
    "huang", "hui", "hun", "huo", "ji", "jia", "jian", "jiang", "jiao", "jie", "jin", "jing",
    "jiong", "jiu", "ju", "juan", "jue", "jun", "ka", "kai", "kan", "kang", "kao", "ke", "kei",
    "ken", "keng", "kong", "kou", "ku", "kua", "kuai", "kuan", "kuang", "kui", "kun", "kuo", "la",
    "lai", "lan", "lang", "lao", "le", "lei", "leng", "li", "lia", "lian", "liang", "liao", "lie",
    "lin", "ling", "liu", "lo", "long", "lou", "lu", "luan", "lun", "luo", "lv", "lve", "m", "ma",
    "mai", "man", "mang", "mao", "me", "mei", "men", "meng", "mi", "mian", "miao", "mie", "min",
    "ming", "miu", "mo", "mou", "mu", "n", "na", "nai", "nan", "nang", "nao", "ne", "nei", "nen",
    "neng", "ng", "ni", "nian", "niang", "niao", "nie", "nin", "ning", "niu", "nong", "nou", "nu",
    "nuan", "nun", "nuo", "nv", "nve", "o", "ou", "pa", "pai", "pan", "pang", "pao", "pei", "pen",
    "peng", "pi", "pian", "piao", "pie", "pin", "ping", "po", "pou", "pu", "qi", "qia", "qian",
    "qiang", "qiao", "qie", "qin", "qing", "qiong", "qiu", "qu", "quan", "que", "qun", "ran",
    "rang", "rao", "re", "ren", "reng", "ri", "rong", "rou", "ru", "rua", "ruan", "rui", "run",
    "ruo", "sa", "sai", "san", "sang", "sao", "se", "sen", "seng", "sha", "shai", "shan", "shang",
    "shao", "she", "shei", "shen", "sheng", "shi", "shou", "shu", "shua", "shuai", "shuan",
    "shuang", "shui", "shun", "shuo", "si", "song", "sou", "su", "suan", "sui", "sun", "suo", "ta",
    "tai", "tan", "tang", "tao", "te", "tei", "teng", "ti", "tian", "tiao", "tie", "ting", "tong",
    "tou", "tu", "tuan", "tui", "tun", "tuo", "wa", "wai", "wan", "wang", "wei", "wen", "weng",
    "wo", "wu", "xi", "xia", "xian", "xiang", "xiao", "xie", "xin", "xing", "xiong", "xiu", "xu",
    "xuan", "xue", "xun", "ya", "yan", "yang", "yao", "ye", "yi", "yin", "ying", "yo", "yong",
    "you", "yu", "yuan", "yue", "yun", "za", "zai", "zan", "zang", "zao", "ze", "zei", "zen",
    "zeng", "zha", "zhai", "zhan", "zhang", "zhao", "zhe", "zhei", "zhen", "zheng", "zhi", "zhong",
    "zhou", "zhu", "zhua", "zhuai", "zhuan", "zhuang", "zhui", "zhun", "zhuo", "zi", "zong", "zou",
    "zu", "zuan", "zui", "zun", "zuo",
];

pub fn syl_to_id(s: &str) -> Option<u16> {
    CANONICAL_SYLLABLES
        .binary_search(&s)
        .ok()
        .map(|i| (i + 1) as u16)
}

pub fn initial_of(syl: &str) -> u8 {
    if let Some(prefix) = syl.get(..2) {
        match prefix {
            "zh" => return 26,
            "ch" => return 4,
            "sh" => return 20,
            _ => {}
        }
    }
    match syl.as_bytes().first().copied().unwrap_or(0) {
        b'a' => 1,
        b'b' => 2,
        b'c' => 3,
        b'd' => 5,
        b'e' => 6,
        b'f' => 7,
        b'g' => 8,
        b'h' => 9,
        b'j' => 10,
        b'k' => 11,
        b'l' => 12,
        b'm' => 13,
        b'n' => 14,
        b'o' => 15,
        b'p' => 16,
        b'q' => 17,
        b'r' => 18,
        b's' => 19,
        b't' => 21,
        b'w' => 22,
        b'x' => 23,
        b'y' => 24,
        b'z' => 25,
        _ => 0,
    }
}

pub fn final_of(syl: &str) -> u8 {
    if syl.ends_with("iang") {
        8
    } else if syl.ends_with("ian") {
        7
    } else if syl.ends_with("uang") {
        10
    } else if syl.ends_with("uan") {
        9
    } else if syl.ends_with("ang") {
        2
    } else if syl.ends_with("an") {
        1
    } else if syl.ends_with("eng") {
        4
    } else if syl.ends_with("en") {
        3
    } else if syl.ends_with("ing") {
        6
    } else if syl.ends_with("in") {
        5
    } else {
        0
    }
}

fn syl_alias(s: &str) -> &str {
    match s {
        "lue" => "lve",
        "nue" => "nve",
        "jv" => "ju",
        "jve" => "jue",
        "jvan" => "juan",
        "jvn" => "jun",
        "qv" => "qu",
        "qve" => "que",
        "qvan" => "quan",
        "qvn" => "qun",
        "xv" => "xu",
        "xve" => "xue",
        "xvan" => "xuan",
        "xvn" => "xun",
        "yv" => "yu",
        "yve" => "yue",
        "yvan" => "yuan",
        "yvn" => "yun",
        "r" => "er",
        "ê" => "e",
        other => other,
    }
}

/// Convert tone-marked or tone-numbered pinyin syllable into canonical ASCII (`ü -> v`).
pub fn strip_tone(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_lowercase().replace("u:", "v");
    let mut cleaned = String::with_capacity(lower.len());
    for ch in lower.chars() {
        let mapped = match ch {
            'ü' | 'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' => 'v',
            'ā' | 'á' | 'ǎ' | 'à' => 'a',
            'ē' | 'é' | 'ě' | 'è' | 'ê' | 'ế' | 'ề' => 'e',
            'ī' | 'í' | 'ǐ' | 'ì' => 'i',
            'ō' | 'ó' | 'ǒ' | 'ò' => 'o',
            'ū' | 'ú' | 'ǔ' | 'ù' => 'u',
            'ń' | 'ň' | 'ǹ' => 'n',
            'ḿ' => 'm',
            '\'' => continue,
            c if ('\u{0300}'..='\u{036F}').contains(&c) => continue,
            c => c,
        };
        cleaned.push(mapped);
    }
    if matches!(cleaned.as_bytes().last(), Some(b'1'..=b'5')) {
        cleaned.pop();
    }
    let aliased = syl_alias(&cleaned);
    syl_to_id(aliased).map(|id| CANONICAL_SYLLABLES[(id - 1) as usize])
}

pub fn is_han(ch: char) -> bool {
    let cp = ch as u32;
    (0x3400..=0x4DBF).contains(&cp)
        || (0x4E00..=0x9FFF).contains(&cp)
        || (0x20000..=0x3134F).contains(&cp)
}

pub fn all_han(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_han)
}

const CURATED_EMOJI: &[(&str, &str)] = &[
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
];

const CURATED_CN_EN: &[(&str, &str)] = &[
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
];

const PINNED_SHORTCUTS: &[(&str, &str, f64)] = &[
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
];

pub struct ZhPackInput<'a> {
    pub chars: &'a [(u32, Vec<u16>)],
    pub words: &'a [(Vec<u16>, i32)],
    pub postings_by_syls: &'a [(Vec<u16>, u32, i32)],
    pub abbr_map: &'a BTreeMap<u32, Vec<u32>>,
    pub bigrams: &'a BTreeMap<u32, Vec<(u32, i32)>>,
    pub s2t_chars: &'a [(u32, u32)],
    pub t2s_chars: &'a [(u32, u32)],
    pub s2t_phrases: &'a [(String, String)],
    pub t2s_phrases: &'a [(String, String)],
    pub emoji_entries: &'a [(String, String)],
    pub latn_entries: &'a [(String, String, i32, u8)],
}

/// Serializes all 10 sections into a deterministic, 8-byte-aligned SBZH v1 binary.
pub fn pack_zh_dict(inp: &ZhPackInput<'_>) -> Vec<u8> {
    // 1. SYLB
    let mut sylb_buf = Vec::with_capacity((CANONICAL_SYLLABLES.len() + 1) * 12);
    sylb_buf.extend_from_slice(&[0u8; 12]); // index 0: empty sentinel
    for &s in CANONICAL_SYLLABLES {
        let sb = s.as_bytes();
        assert!(sb.len() <= 7);
        let mut arr = [0u8; 8];
        arr[..sb.len()].copy_from_slice(sb);
        sylb_buf.extend_from_slice(&arr);
        sylb_buf.push(sb.len() as u8);
        sylb_buf.push(initial_of(s));
        sylb_buf.push(final_of(s));
        sylb_buf.push(0);
    }
    let sylb_count = (CANONICAL_SYLLABLES.len() + 1) as u32;

    // 2. CHAR (sorted by ascending codepoint)
    let mut chars_sorted: Vec<(u32, &[u16])> = inp
        .chars
        .iter()
        .map(|(cp, r)| (*cp, r.as_slice()))
        .collect();
    chars_sorted.sort_by_key(|x| x.0);
    assert!(chars_sorted.len() <= 65535);
    let mut reading_offsets: Vec<u32> = Vec::with_capacity(chars_sorted.len() + 1);
    let mut reading_syls: Vec<u16> = Vec::new();
    reading_offsets.push(0);
    for (_, rlist) in &chars_sorted {
        reading_syls.extend_from_slice(rlist);
        reading_offsets.push(reading_syls.len() as u32);
    }
    let mut char_buf = Vec::new();
    for v in [
        chars_sorted.len() as u32,
        reading_syls.len() as u32,
        0u32,
        0u32,
    ] {
        char_buf.extend_from_slice(&v.to_le_bytes());
    }
    for (cp, _) in &chars_sorted {
        char_buf.extend_from_slice(&cp.to_le_bytes());
    }
    for off in &reading_offsets {
        char_buf.extend_from_slice(&off.to_le_bytes());
    }
    for sid in &reading_syls {
        char_buf.extend_from_slice(&sid.to_le_bytes());
    }

    // 3. WORD
    assert!(inp.words.len() < (1 << 20));
    let mut word_meta = Vec::with_capacity(inp.words.len() * 8);
    let mut word_chars = Vec::new();
    let mut char_off = 0u32;
    for (cids, uni_q8) in inp.words {
        word_meta.extend_from_slice(&char_off.to_le_bytes());
        word_meta.extend_from_slice(&(cids.len() as u16).to_le_bytes());
        let clamped = (*uni_q8).clamp(-32767, 0) as i16;
        word_meta.extend_from_slice(&clamped.to_le_bytes());
        for &cid in cids {
            word_chars.extend_from_slice(&cid.to_le_bytes());
        }
        char_off += cids.len() as u32;
    }
    let mut word_buf = Vec::with_capacity(16 + word_meta.len() + word_chars.len());
    for v in [inp.words.len() as u32, char_off, 0u32, 0u32] {
        word_buf.extend_from_slice(&v.to_le_bytes());
    }
    word_buf.extend_from_slice(&word_meta);
    word_buf.extend_from_slice(&word_chars);

    // 4 & 5. TRIE + POST (with MSB=1 direct-posting leaf optimization)
    let mut nodes_children: Vec<BTreeMap<u16, usize>> = vec![BTreeMap::new()];
    let mut nodes_posts: Vec<Vec<(f64, u32, i32)>> = vec![Vec::new()];
    for (syls, wid, pen_q6) in inp.postings_by_syls {
        if syls.is_empty() {
            continue;
        }
        let mut cur = 0usize;
        for &sid in syls {
            let nxt = if let Some(&id) = nodes_children[cur].get(&sid) {
                id
            } else {
                let id = nodes_children.len();
                nodes_children[cur].insert(sid, id);
                nodes_children.push(BTreeMap::new());
                nodes_posts.push(Vec::new());
                id
            };
            cur = nxt;
        }
        let uni_q8 = inp.words[*wid as usize].1;
        let eff = uni_q8 as f64 / 256.0 - *pen_q6 as f64 / 64.0;
        nodes_posts[cur].push((-eff, *wid, *pen_q6));
    }

    let mut clean_posts: Vec<Vec<u32>> = Vec::with_capacity(nodes_children.len());
    for posts in &mut nodes_posts {
        if posts.len() > 1 {
            posts.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut dedup = Vec::with_capacity(posts.len());
            let mut seen_w = HashSet::new();
            for item in posts.iter() {
                if seen_w.insert(item.1) {
                    dedup.push(*item);
                }
            }
            *posts = dedup;
        }
        if posts.len() > 65535 {
            posts.truncate(65535);
        }
        clean_posts.push(
            posts
                .iter()
                .map(|&(_neg_eff, wid, pen_q6)| {
                    (wid & 0xF_FFFF) | (((pen_q6.clamp(0, 4095) as u32) & 0xFFF) << 20)
                })
                .collect(),
        );
    }

    let mut old_to_new: Vec<usize> = vec![usize::MAX; nodes_children.len()];
    let mut kept_nodes: Vec<usize> = Vec::new();
    for nid in 0..nodes_children.len() {
        if nid == 0 || !nodes_children[nid].is_empty() || clean_posts[nid].len() != 1 {
            old_to_new[nid] = kept_nodes.len();
            kept_nodes.push(nid);
        }
    }

    let mut all_posts: Vec<u32> = Vec::new();
    let mut leaf_post_idx: HashMap<usize, u32> = HashMap::new();
    for nid in 0..nodes_children.len() {
        if old_to_new[nid] == usize::MAX {
            leaf_post_idx.insert(nid, all_posts.len() as u32);
            all_posts.push(clean_posts[nid][0]);
        }
    }

    let mut edge_targets: Vec<u32> = Vec::new();
    let mut edge_syls: Vec<u16> = Vec::new();
    let mut trie_nodes_buf = Vec::with_capacity(kept_nodes.len() * 12);
    for &nid in &kept_nodes {
        let ch = &nodes_children[nid];
        let child_start = edge_targets.len() as u32;
        for (&sid, &child_old) in ch {
            edge_syls.push(sid);
            if old_to_new[child_old] != usize::MAX {
                edge_targets.push(old_to_new[child_old] as u32);
            } else {
                edge_targets.push(0x8000_0000 | leaf_post_idx[&child_old]);
            }
        }
        let child_count = ch.len();
        assert!(child_count <= 65535);
        let posts = &clean_posts[nid];
        let post_start = all_posts.len() as u32;
        all_posts.extend_from_slice(posts);
        let post_count = posts.len();

        trie_nodes_buf.extend_from_slice(&child_start.to_le_bytes());
        trie_nodes_buf.extend_from_slice(&post_start.to_le_bytes());
        trie_nodes_buf.extend_from_slice(&(child_count as u16).to_le_bytes());
        trie_nodes_buf.extend_from_slice(&(post_count as u16).to_le_bytes());
    }

    let node_count = kept_nodes.len() as u32;
    let mut trie_buf = Vec::new();
    for v in [node_count, edge_targets.len() as u32, 0u32, 0u32] {
        trie_buf.extend_from_slice(&v.to_le_bytes());
    }
    trie_buf.extend_from_slice(&trie_nodes_buf);
    for t in &edge_targets {
        trie_buf.extend_from_slice(&t.to_le_bytes());
    }
    for s in &edge_syls {
        trie_buf.extend_from_slice(&s.to_le_bytes());
    }

    let mut post_buf = Vec::with_capacity(all_posts.len() * 4);
    for p in &all_posts {
        post_buf.extend_from_slice(&p.to_le_bytes());
    }

    // 6. ABBR
    let mut abbr_entries_buf = Vec::new();
    let mut abbr_wids: Vec<u32> = Vec::new();
    for (&key, wids) in inp.abbr_map {
        if wids.is_empty() {
            continue;
        }
        let ref_start = abbr_wids.len() as u32;
        abbr_wids.extend_from_slice(wids);
        abbr_entries_buf.extend_from_slice(&key.to_le_bytes());
        abbr_entries_buf.extend_from_slice(&ref_start.to_le_bytes());
        abbr_entries_buf.extend_from_slice(&(wids.len() as u32).to_le_bytes());
    }
    let abbr_count = (abbr_entries_buf.len() / 12) as u32;
    let mut abbr_buf = Vec::new();
    for v in [abbr_count, abbr_wids.len() as u32, 0u32, 0u32] {
        abbr_buf.extend_from_slice(&v.to_le_bytes());
    }
    abbr_buf.extend_from_slice(&abbr_entries_buf);
    for w in &abbr_wids {
        abbr_buf.extend_from_slice(&w.to_le_bytes());
    }

    // 7. BIGR
    let mut bigr_buf = Vec::new();
    let bigr_count: u32;
    if !inp.bigrams.is_empty() {
        let mut bigr_offsets: Vec<u32> = Vec::with_capacity(inp.words.len() + 1);
        let mut bigr_entries: Vec<u32> = Vec::new();
        bigr_offsets.push(0);
        for prev_wid in 0..(inp.words.len() as u32) {
            if let Some(row) = inp.bigrams.get(&prev_wid) {
                let mut row_sorted = row.clone();
                row_sorted.sort_by_key(|x| x.0);
                for (nxt_wid, nlogp_q6) in row_sorted {
                    let packed =
                        (nxt_wid & 0xF_FFFF) | (((nlogp_q6.clamp(0, 4095) as u32) & 0xFFF) << 20);
                    bigr_entries.push(packed);
                }
            }
            bigr_offsets.push(bigr_entries.len() as u32);
        }
        bigr_count = bigr_entries.len() as u32;
        for v in [inp.words.len() as u32, bigr_count, 0u32, 0u32] {
            bigr_buf.extend_from_slice(&v.to_le_bytes());
        }
        for off in &bigr_offsets {
            bigr_buf.extend_from_slice(&off.to_le_bytes());
        }
        for e in &bigr_entries {
            bigr_buf.extend_from_slice(&e.to_le_bytes());
        }
    } else {
        bigr_count = 0;
        for v in [0u32; 4] {
            bigr_buf.extend_from_slice(&v.to_le_bytes());
        }
    }

    // 8. CONV (zh.dict does not deduplicate conv_pool)
    let conv_buf = pack_conv_section(
        inp.s2t_chars,
        inp.t2s_chars,
        inp.s2t_phrases,
        inp.t2s_phrases,
        false,
    );
    let s2t_c_cnt = u32::from_le_bytes(conv_buf[0..4].try_into().unwrap());
    let s2t_p_cnt = u32::from_le_bytes(conv_buf[4..8].try_into().unwrap());
    let t2s_c_cnt = u32::from_le_bytes(conv_buf[8..12].try_into().unwrap());
    let t2s_p_cnt = u32::from_le_bytes(conv_buf[12..16].try_into().unwrap());
    let conv_count = s2t_c_cnt + s2t_p_cnt + t2s_c_cnt + t2s_p_cnt;

    // 9. EMOJ
    let mut emoj_map: BTreeMap<&str, &str> = BTreeMap::new();
    for (k, v) in inp.emoji_entries {
        emoj_map.insert(k.as_str(), v.as_str());
    }
    let mut emoj_pool = Vec::new();
    let mut emoj_ent_buf = Vec::with_capacity(emoj_map.len() * 12);
    for (k, v) in &emoj_map {
        let kb = k.as_bytes();
        let vb = v.as_bytes();
        let ko = emoj_pool.len() as u32;
        emoj_pool.extend_from_slice(kb);
        let vo = emoj_pool.len() as u32;
        emoj_pool.extend_from_slice(vb);
        emoj_ent_buf.extend_from_slice(&ko.to_le_bytes());
        emoj_ent_buf.extend_from_slice(&vo.to_le_bytes());
        emoj_ent_buf.extend_from_slice(&(kb.len() as u16).to_le_bytes());
        emoj_ent_buf.extend_from_slice(&(vb.len() as u16).to_le_bytes());
    }
    let mut emoj_buf = Vec::new();
    for v in [emoj_map.len() as u32, emoj_pool.len() as u32, 0u32, 0u32] {
        emoj_buf.extend_from_slice(&v.to_le_bytes());
    }
    emoj_buf.extend_from_slice(&emoj_ent_buf);
    emoj_buf.extend_from_slice(&emoj_pool);

    // 10. LATN
    let mut latn_dedup: HashMap<(String, String), (i32, u8)> = HashMap::new();
    for (k, v, sc, kind) in inp.latn_entries {
        let kl = k.to_lowercase();
        let key = (kl, v.clone());
        match latn_dedup.get(&key) {
            Some(&(psc, pkind)) if *sc < psc || (*sc == psc && *kind <= pkind) => {}
            _ => {
                latn_dedup.insert(key, (*sc, *kind));
            }
        }
    }
    let mut latn_sorted: Vec<(String, String, i32, u8)> = latn_dedup
        .into_iter()
        .map(|((k, v), (sc, kind))| (k, v, sc, kind))
        .collect();
    latn_sorted.sort_by(|a, b| {
        a.0.as_bytes()
            .cmp(b.0.as_bytes())
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.1.as_bytes().cmp(b.1.as_bytes()))
    });

    let mut latn_pool = Vec::new();
    let mut latn_ent_buf = Vec::with_capacity(latn_sorted.len() * 16);
    for (k, v, sc, kind) in &latn_sorted {
        let kb = k.as_bytes();
        let vb = v.as_bytes();
        let ko = latn_pool.len() as u32;
        latn_pool.extend_from_slice(kb);
        let vo = latn_pool.len() as u32;
        latn_pool.extend_from_slice(vb);
        latn_ent_buf.extend_from_slice(&ko.to_le_bytes());
        latn_ent_buf.extend_from_slice(&vo.to_le_bytes());
        latn_ent_buf.extend_from_slice(&(kb.len() as u16).to_le_bytes());
        latn_ent_buf.extend_from_slice(&(vb.len() as u16).to_le_bytes());
        latn_ent_buf.extend_from_slice(&((*sc).clamp(-32767, 32767) as i16).to_le_bytes());
        latn_ent_buf.push(*kind);
        latn_ent_buf.push(0);
    }
    let mut latn_buf = Vec::new();
    for v in [latn_sorted.len() as u32, latn_pool.len() as u32, 0u32, 0u32] {
        latn_buf.extend_from_slice(&v.to_le_bytes());
    }
    latn_buf.extend_from_slice(&latn_ent_buf);
    latn_buf.extend_from_slice(&latn_pool);

    let sections: [(&[u8; 4], Vec<u8>, u32); 10] = [
        (b"SYLB", sylb_buf, sylb_count),
        (b"CHAR", char_buf, chars_sorted.len() as u32),
        (b"WORD", word_buf, inp.words.len() as u32),
        (b"TRIE", trie_buf, node_count),
        (b"POST", post_buf, all_posts.len() as u32),
        (b"ABBR", abbr_buf, abbr_count),
        (b"BIGR", bigr_buf, bigr_count),
        (b"CONV", conv_buf, conv_count),
        (b"EMOJ", emoj_buf, emoj_map.len() as u32),
        (b"LATN", latn_buf, latn_sorted.len() as u32),
    ];

    let header_size = 24usize;
    let dir_size = sections.len() * 16;
    let body_start = (header_size + dir_size).div_ceil(8) * 8;

    let mut dir_buf = Vec::with_capacity(dir_size);
    let mut payload = Vec::new();
    let mut cur_off = body_start;
    for (tag, buf, cnt) in &sections {
        dir_buf.extend_from_slice(*tag);
        dir_buf.extend_from_slice(&(cur_off as u32).to_le_bytes());
        dir_buf.extend_from_slice(&(buf.len() as u32).to_le_bytes());
        dir_buf.extend_from_slice(&cnt.to_le_bytes());
        payload.extend_from_slice(buf);
        align8(&mut payload);
        cur_off = body_start + payload.len();
    }

    let mut after_header =
        Vec::with_capacity(dir_buf.len() + (body_start - header_size - dir_size) + payload.len());
    after_header.extend_from_slice(&dir_buf);
    after_header.resize(body_start - header_size, 0);
    after_header.extend_from_slice(&payload);

    let file_size = (header_size + after_header.len()) as u32;
    let crc = crc32(&after_header);
    let mut out = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(b"SBZH");
    for v in [1u32, 0u32, file_size, crc, sections.len() as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&after_header);
    out
}

type CharReadingsMap = HashMap<u32, Vec<&'static str>>;
type PhraseReadingsMap = HashMap<String, Vec<&'static str>>;
type MultiPhraseReadingsMap = HashMap<String, Vec<Vec<&'static str>>>;

fn load_pypinyin(wheel_path: &Path) -> Result<(CharReadingsMap, PhraseReadingsMap), String> {
    let mut char_readings: HashMap<u32, Vec<&'static str>> = HashMap::new();
    let mut phrase_readings: HashMap<String, Vec<&'static str>> = HashMap::new();

    let wheel_bytes =
        fs::read(wheel_path).map_err(|e| format!("read({}): {e}", wheel_path.display()))?;
    let (_, pdict_bytes) =
        crate::util::zip_read_entry(&wheel_bytes, Some("pypinyin/pinyin_dict.json"))?;
    let pdict: Value =
        serde_json::from_slice(&pdict_bytes).map_err(|e| format!("pinyin_dict.json: {e}"))?;
    if let Some(map) = pdict.as_object() {
        for (cp_str, val) in map {
            let Ok(cp) = cp_str.parse::<u32>() else {
                continue;
            };
            let Some(ch) = char::from_u32(cp) else {
                continue;
            };
            if !is_han(ch) {
                continue;
            }
            let Some(val_s) = val.as_str() else {
                continue;
            };
            let mut rlist: Vec<&'static str> = Vec::new();
            for raw in val_s.split(',') {
                if let Some(s) = strip_tone(raw) {
                    if !rlist.contains(&s) {
                        rlist.push(s);
                    }
                }
            }
            if !rlist.is_empty() {
                char_readings.insert(cp, rlist);
            }
        }
    }

    let (_, phdict_bytes) =
        crate::util::zip_read_entry(&wheel_bytes, Some("pypinyin/phrases_dict.json"))?;
    let phdict: Value =
        serde_json::from_slice(&phdict_bytes).map_err(|e| format!("phrases_dict.json: {e}"))?;
    if let Some(map) = phdict.as_object() {
        for (word, syl_lists) in map {
            let Some(arr) = syl_lists.as_array() else {
                continue;
            };
            if !all_han(word) || word.chars().count() != arr.len() {
                continue;
            }
            let mut syls = Vec::with_capacity(arr.len());
            let mut ok = true;
            for item in arr {
                let first = item
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if let Some(s) = strip_tone(first) {
                    syls.push(s);
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                phrase_readings.insert(word.clone(), syls);
            }
        }
    }

    Ok((char_readings, phrase_readings))
}

fn load_overrides(path: &Path) -> Result<(CharReadingsMap, MultiPhraseReadingsMap), String> {
    let mut char_ov: HashMap<u32, Vec<&'static str>> = HashMap::new();
    let mut phrase_ov: HashMap<String, Vec<Vec<&'static str>>> = HashMap::new();
    if !path.is_file() {
        return Ok((char_ov, phrase_ov));
    }
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }
        let word = parts[0].trim();
        if !all_han(word) {
            continue;
        }
        let wlen = word.chars().count();
        let mut readings: Vec<Vec<&'static str>> = Vec::new();
        for col in &parts[1..] {
            let syls: Option<Vec<&'static str>> = col.split_whitespace().map(strip_tone).collect();
            if let Some(s) = syls {
                if s.len() == wlen && !readings.contains(&s) {
                    readings.push(s);
                }
            }
        }
        if readings.is_empty() {
            continue;
        }
        if wlen == 1 {
            let cp = word.chars().next().unwrap() as u32;
            char_ov.insert(cp, readings.into_iter().map(|r| r[0]).collect());
        } else {
            phrase_ov.insert(word.to_string(), readings);
        }
    }
    Ok((char_ov, phrase_ov))
}

fn load_jieba(path: &Path) -> Result<HashMap<String, i64>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let mut out: HashMap<String, i64> = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(w), Some(f_s)) = (parts.next(), parts.next()) else {
            continue;
        };
        if !all_han(w) || w.chars().count() > 8 {
            continue;
        }
        let Ok(freq) = f_s.parse::<i64>() else {
            continue;
        };
        let cur = out.entry(w.to_string()).or_insert(0);
        if freq > *cur {
            *cur = freq;
        }
    }
    Ok(out)
}

const SKIP_CEDICT_DEF: &[&str] = &[
    "old variant of",
    "archaic variant of",
    "variant of ",
    "(Tw)",
    "Japanese variant",
];

fn load_cedict(path: &Path) -> Result<(MultiPhraseReadingsMap, Vec<(String, String)>), String> {
    let bytes = fs::read(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let re = Regex::new(r"^(\S+)\s+(\S+)\s+\[([^\]]+)\]\s+/(.*)/$").unwrap();
    let mut words: HashMap<String, Vec<Vec<&'static str>>> = HashMap::new();
    let mut cn_en: Vec<(String, String)> = Vec::new();

    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(caps) = re.captures(line) else {
            continue;
        };
        let simp = &caps[2];
        let py_str = &caps[3];
        let gloss = &caps[4];
        if SKIP_CEDICT_DEF.iter().any(|tag| gloss.contains(tag)) {
            continue;
        }
        let slen = simp.chars().count();
        if all_han(simp) && (1..=8).contains(&slen) {
            let syls: Option<Vec<&'static str>> =
                py_str.split_whitespace().map(strip_tone).collect();
            if let Some(s) = syls {
                if s.len() == slen {
                    let entry = words.entry(simp.to_string()).or_default();
                    if !entry.contains(&s) {
                        entry.push(s);
                    }
                }
            }
        } else if (2..=8).contains(&slen)
            && simp.chars().any(is_han)
            && simp.chars().any(|c| c.is_ascii_uppercase())
            && simp.chars().all(|c| is_han(c) || c.is_ascii_alphanumeric())
        {
            let mut key_parts: Vec<String> = Vec::new();
            let mut ok = true;
            for tok in py_str.split_whitespace() {
                if tok.len() == 1 && tok.as_bytes()[0].is_ascii_alphabetic() {
                    key_parts.push(tok.to_ascii_lowercase());
                } else if let Some(s) = strip_tone(tok) {
                    key_parts.push(s.to_string());
                } else {
                    ok = false;
                    break;
                }
            }
            if ok && !key_parts.is_empty() {
                cn_en.push((key_parts.concat(), simp.to_string()));
            }
        }
    }
    Ok((words, cn_en))
}

/// Maximum probability share any single word may take within one THUOCL file before
/// per-file renormalization, preventing extreme single-file outliers (e.g. `版权` at ~9.6% of
/// `THUOCL_law.txt` or `信鸽` at ~12% of `THUOCL_animal.txt`) from skewing the lexicon.
pub const THUOCL_PER_FILE_WORD_CAP: f64 = 4.0e-3;

/// Bounded THUOCL prior weight and per-word cap used when corpus counts are present so THUOCL
/// provides lexicon admission and a realistic domain prior for concrete nouns, idioms, and
/// unseen/low-count domain words without overwhelming balanced general corpus frequencies.
pub const THUOCL_CORPUS_PRIOR_WEIGHT: f64 = 0.05;
pub const THUOCL_CORPUS_PRIOR_CAP: f64 = 3.0e-5;

pub type ThuoclLexicon = (HashMap<String, i64>, HashMap<String, f64>);
pub type ModernVocabData = (HashMap<String, f64>, MultiPhraseReadingsMap);

/// Loads THUOCL domain wordlists, stripping any leading UTF-8 BOM (`\u{feff}`), and returns both:
/// 1. Raw maximum per-word counts across files (for admission thresholds / `dump-static-lexicon`)
/// 2. Per-file normalized, per-word-capped probability distribution averaged equally across files
///    (summing to 1.0 over non-empty files).
pub fn load_thuocl_normalized(paths: &[PathBuf]) -> Result<ThuoclLexicon, String> {
    let mut raw_out: HashMap<String, i64> = HashMap::new();
    let mut norm_accum: HashMap<String, f64> = HashMap::new();
    let mut non_empty_files = 0usize;

    for p in paths {
        let is_idiom = p
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.contains("chengyu"));
        let min_freq = if is_idiom { 1 } else { 10 };
        let bytes = fs::read(p).map_err(|e| format!("read({}): {e}", p.display()))?;
        let text_owned = String::from_utf8_lossy(&bytes);
        let text = text_owned.strip_prefix('\u{feff}').unwrap_or(&text_owned);
        let mut file_counts: HashMap<String, i64> = HashMap::new();
        for raw in crate::util::split_lines(text) {
            let mut parts = raw.split_whitespace();
            let Some(raw_w) = parts.next() else {
                continue;
            };
            let w = raw_w.trim_start_matches('\u{feff}');
            let wlen = w.chars().count();
            if !all_han(w) || !(2..=8).contains(&wlen) {
                continue;
            }
            let freq = match parts.next() {
                Some(s) => s.parse::<i64>().unwrap_or(10),
                None => 100,
            };
            if freq < min_freq {
                continue;
            }
            let fcur = file_counts.entry(w.to_string()).or_insert(0);
            if freq > *fcur {
                *fcur = freq;
            }
            let cur = raw_out.entry(w.to_string()).or_insert(0);
            if freq > *cur {
                *cur = freq;
            }
        }

        let file_sum: f64 = file_counts.values().map(|&v| v as f64).sum();
        if file_sum <= 0.0 {
            continue;
        }
        let capped_sum: f64 = file_counts
            .values()
            .map(|&v| (v as f64 / file_sum).min(THUOCL_PER_FILE_WORD_CAP))
            .sum();
        if capped_sum <= 0.0 {
            continue;
        }
        non_empty_files += 1;
        for (w, freq) in file_counts {
            let p_capped = (freq as f64 / file_sum).min(THUOCL_PER_FILE_WORD_CAP);
            *norm_accum.entry(w).or_insert(0.0) += p_capped / capped_sum;
        }
    }

    if non_empty_files > 0 {
        let denom = non_empty_files as f64;
        for v in norm_accum.values_mut() {
            *v /= denom;
        }
    }
    Ok((raw_out, norm_accum))
}

fn load_thuocl(paths: &[PathBuf]) -> Result<HashMap<String, i64>, String> {
    load_thuocl_normalized(paths).map(|(raw, _)| raw)
}

/// Probability floor associated with each tier in `data/chinese/modern_vocab.tsv`.
pub fn modern_vocab_tier_floor(tier: u8) -> Option<f64> {
    match tier {
        1 => Some(2.5e-5),
        2 => Some(1.2e-5),
        3 => Some(5.0e-6),
        4 => Some(1.0e-6),
        _ => None,
    }
}

/// Loads curated Apache-2.0 modern mainland Mandarin vocabulary (`word<TAB>tier[<TAB>reading...]`)
/// returning per-word probability floors and explicit pinyin readings.
pub fn load_modern_vocab(path: &Path) -> Result<ModernVocabData, String> {
    let mut floors: HashMap<String, f64> = HashMap::new();
    let mut readings: MultiPhraseReadingsMap = HashMap::new();
    if !path.is_file() {
        return Ok((floors, readings));
    }
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim().strip_prefix('\u{feff}').unwrap_or(raw.trim());
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 2 {
            return Err(format!(
                "{}:{}: expected word<TAB>tier[<TAB>reading...]",
                path.display(),
                idx + 1
            ));
        }
        let word = parts[0].trim();
        let wlen = word.chars().count();
        if !all_han(word) || !(2..=8).contains(&wlen) {
            return Err(format!(
                "{}:{}: invalid modern_vocab word {:?}",
                path.display(),
                idx + 1,
                word
            ));
        }
        let tier: u8 = parts[1].trim().parse().map_err(|e| {
            format!(
                "{}:{}: invalid tier {:?}: {e}",
                path.display(),
                idx + 1,
                parts[1]
            )
        })?;
        let floor = modern_vocab_tier_floor(tier).ok_or_else(|| {
            format!(
                "{}:{}: unsupported tier {} for {:?}",
                path.display(),
                idx + 1,
                tier,
                word
            )
        })?;
        if floors.contains_key(word) {
            return Err(format!(
                "{}:{}: duplicate modern_vocab word {:?}",
                path.display(),
                idx + 1,
                word
            ));
        }
        floors.insert(word.to_string(), floor);
        let mut rlist: Vec<Vec<&'static str>> = Vec::new();
        for col in &parts[2..] {
            let col = col.trim();
            if col.is_empty() {
                continue;
            }
            let syls: Option<Vec<&'static str>> = col.split_whitespace().map(strip_tone).collect();
            match syls {
                Some(s) if s.len() == wlen => {
                    if !rlist.contains(&s) {
                        rlist.push(s);
                    }
                }
                _ => {
                    return Err(format!(
                        "{}:{}: invalid pinyin reading {:?} for {:?}",
                        path.display(),
                        idx + 1,
                        col,
                        word
                    ));
                }
            }
        }
        if !rlist.is_empty() {
            readings.insert(word.to_string(), rlist);
        }
    }
    Ok((floors, readings))
}

/// Suffix characters heavily over-represented in noisy low-count `pmi_sfx` tail compounds
/// (e.g. `轮作费`, `迁坟款`, `违章费`, `价位表`, `单质证`).
const NOISY_CORPUS_ONLY_SUFFIXES: &str = "费款税证牌表箱单册卡券票";

/// Admission filter for corpus-only multi-character phrases (not backed by `reading_overrides`,
/// `modern_vocab`, `CC-CEDICT`, `THUOCL`, or `jieba`), pruning noisy low-evidence `pmi_sfx` and
/// single-source tail bloat while keeping well-attested everyday compounds and proper nouns.
pub fn corpus_only_multi_survives(
    word: &str,
    char_len: usize,
    raw_count: i64,
    corpus_prob: f64,
) -> bool {
    if !(2..=8).contains(&char_len) {
        return false;
    }
    match char_len {
        2 => {
            (raw_count >= 12 && corpus_prob >= 1.2e-8) || (raw_count >= 5 && corpus_prob >= 8.0e-8)
        }
        3 => {
            let noisy_sfx = word
                .chars()
                .last()
                .is_some_and(|c| NOISY_CORPUS_ONLY_SUFFIXES.contains(c));
            (raw_count >= 20 && corpus_prob >= 2.0e-8)
                || (raw_count >= 5 && corpus_prob >= 8.0e-8)
                || (!noisy_sfx
                    && ((raw_count >= 7 && corpus_prob >= 5.0e-9)
                        || (raw_count >= 10 && corpus_prob >= 7.0e-10)))
        }
        4 => {
            (raw_count >= 20 && corpus_prob >= 2.0e-8) || (raw_count >= 8 && corpus_prob >= 1.0e-7)
        }
        _ => {
            (raw_count >= 25 && corpus_prob >= 2.5e-8) || (raw_count >= 10 && corpus_prob >= 1.0e-7)
        }
    }
}

fn load_emoji(path: &Path) -> Result<Vec<(String, String)>, String> {
    let mut mapping: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut add = |key: &str, emo: &str| {
        if !all_han(key) || key.chars().count() > 6 {
            return;
        }
        let lst = mapping.entry(key.to_string()).or_default();
        if !lst.iter().any(|x| x == emo) && lst.len() < 3 {
            lst.push(emo.to_string());
        }
    };

    for &(k, emo) in CURATED_EMOJI {
        add(k, emo);
    }

    if !path.is_file() {
        return Err(format!(
            "required emoji table not found: {}",
            path.display()
        ));
    }
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 3 {
            continue;
        }
        let emo = cols[0].trim();
        let zh_name = cols.get(2).copied().unwrap_or("").trim();
        let zh_kw = cols.get(6).copied().unwrap_or("").trim();
        if !zh_name.is_empty() {
            add(zh_name, emo);
        }
        if !zh_kw.is_empty() {
            for kw in zh_kw.split('|') {
                let kw = kw.trim();
                if !kw.is_empty() {
                    add(kw, emo);
                }
            }
        }
    }
    Ok(mapping
        .into_iter()
        .map(|(k, v)| (k, v.join("\x1f")))
        .collect())
}

fn load_en_words(
    en_dict_path: &Path,
    max_words: usize,
) -> Result<Vec<(String, String, i32, u8)>, String> {
    if !en_dict_path.is_file() {
        return Err(format!(
            "required English dictionary not found: {}",
            en_dict_path.display()
        ));
    }
    let data =
        fs::read(en_dict_path).map_err(|e| format!("read({}): {e}", en_dict_path.display()))?;
    let (_, words) = v202::decode(&data)?;
    let mut ranked: Vec<(u8, String)> = words
        .into_iter()
        .filter_map(|(w, e)| {
            if e.not_a_word || e.offensive {
                return None;
            }
            if !w.is_ascii()
                || !w.bytes().all(|b| b.is_ascii_alphabetic())
                || !(2..=24).contains(&w.len())
            {
                return None;
            }
            Some((e.freq, w))
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = Vec::with_capacity(ranked.len().min(max_words));
    for (freq, w) in ranked.into_iter().take(max_words) {
        let score = ((freq as f64 + 1.0) / 256.0).ln() - if w.len() <= 4 { 2.5 } else { 1.5 };
        out.push((
            w.to_ascii_lowercase(),
            w,
            (score * 256.0).round_ties_even() as i32,
            0,
        ));
    }
    Ok(out)
}

#[derive(Default)]
struct ZhCorpusCounts {
    raw_uni: HashMap<String, i64>,
    raw_bi: HashMap<(String, String), i64>,
    mix_uni: BTreeMap<String, f64>,
    mix_bi: HashMap<(String, String), f64>,
    meta: serde_json::Map<String, Value>,
}

fn load_corpus_counts(path: Option<&Path>) -> Result<ZhCorpusCounts, String> {
    let mut out = ZhCorpusCounts::default();
    let Some(p) = path else {
        return Ok(out);
    };
    let text = fs::read_to_string(p).map_err(|e| format!("read({}): {e}", p.display()))?;
    let mut has_mix = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# meta:") {
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(rest.trim()) {
                for (k, v) in map {
                    out.meta.insert(k, v);
                }
            }
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.is_empty() {
            continue;
        }
        if parts[0] == "U" && parts.len() >= 3 {
            let w = parts[1];
            let wlen = w.chars().count();
            if all_han(w) && (1..=8).contains(&wlen) {
                let c: i64 = parts[2].parse().map_err(|e| format!("corpus U cnt: {e}"))?;
                *out.raw_uni.entry(w.to_string()).or_insert(0) += c;
                if parts.len() >= 4 {
                    has_mix = true;
                    let m: f64 = parts[3].parse().map_err(|e| format!("corpus U mix: {e}"))?;
                    *out.mix_uni.entry(w.to_string()).or_insert(0.0) += m;
                }
            }
        } else if parts[0] == "B" && parts.len() >= 4 {
            let (w1, w2) = (parts[1], parts[2]);
            if all_han(w1) && all_han(w2) {
                let c: i64 = parts[3].parse().map_err(|e| format!("corpus B cnt: {e}"))?;
                *out.raw_bi
                    .entry((w1.to_string(), w2.to_string()))
                    .or_insert(0) += c;
                if parts.len() >= 5 {
                    has_mix = true;
                    let m: f64 = parts[4].parse().map_err(|e| format!("corpus B mix: {e}"))?;
                    *out.mix_bi
                        .entry((w1.to_string(), w2.to_string()))
                        .or_insert(0.0) += m;
                }
            }
        }
    }
    if !has_mix {
        let tot_u = (out.raw_uni.values().sum::<i64>() as f64).max(1.0);
        let tot_b = (out.raw_bi.values().sum::<i64>() as f64).max(1.0);
        out.mix_uni = out
            .raw_uni
            .iter()
            .map(|(w, &c)| (w.clone(), c as f64 / tot_u))
            .collect();
        out.mix_bi = out
            .raw_bi
            .iter()
            .map(|(k, &c)| (k.clone(), c as f64 / tot_b))
            .collect();
    }
    Ok(out)
}

const LEFT_BRANCH_SUFFIXES: &str =
    "期区化性度率者员机费站馆店院厂室局部委会网器仪表卡码法学论史界派式型";

fn compose_subword_readings(
    w: &str,
    top_k: usize,
    margin: f64,
    word_logp: &HashMap<String, f64>,
    subword_readings: &HashMap<String, Vec<u16>>,
    char_readings: &HashMap<u32, Vec<&'static str>>,
    cache: &mut HashMap<String, Vec<Vec<u16>>>,
) -> Vec<Vec<u16>> {
    if top_k == 3 && (margin - 3.5).abs() < 1e-12 {
        if let Some(cached) = cache.get(w) {
            return cached.clone();
        }
    }
    let chars: Vec<char> = w.chars().collect();
    let n = chars.len();
    let token_penalty = -0.6f64;
    let mut dp: Vec<Vec<(f64, Vec<String>)>> = vec![Vec::new(); n + 1];
    dp[0].push((0.0, Vec::new()));

    for i in 0..n {
        if dp[i].is_empty() {
            continue;
        }
        let max_j = n.min(i + 6);
        let base_states = dp[i].clone();
        for j in (i + 1)..=max_j {
            if i == 0 && j == n {
                continue;
            }
            let sub: String = chars[i..j].iter().collect();
            let sc = match word_logp.get(&sub) {
                Some(&v) => v,
                None if j == i + 1 => -18.5,
                None => continue,
            };
            let mut bonus = 0.0f64;
            if j - i >= 2 && subword_readings.contains_key(&sub) && sc >= -16.0 {
                bonus += 1.0;
                if n == 3 && i == 0 && j == 2 && LEFT_BRANCH_SUFFIXES.contains(chars[2]) {
                    bonus += 1.0;
                }
            }
            let step = sc + token_penalty + bonus;
            for (base_sc, segs) in &base_states {
                let mut next_segs = segs.clone();
                next_segs.push(sub.clone());
                dp[j].push((base_sc + step, next_segs));
            }
        }
        for slot in &mut dp[(i + 1)..=max_j] {
            if slot.len() > top_k {
                slot.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                slot.truncate(top_k);
            }
        }
    }

    dp[n].sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let best_sc = dp[n][0].0;
    let mut readings: Vec<Vec<u16>> = Vec::new();
    for (sc, segs) in &dp[n] {
        if best_sc - *sc > margin {
            break;
        }
        let mut composed: Vec<u16> = Vec::new();
        for s in segs {
            if s.chars().count() >= 2 {
                if let Some(sr) = subword_readings.get(s) {
                    composed.extend_from_slice(sr);
                } else {
                    let sub_res = compose_subword_readings(
                        s,
                        1,
                        0.0,
                        word_logp,
                        subword_readings,
                        char_readings,
                        cache,
                    );
                    composed.extend_from_slice(&sub_res[0]);
                }
            } else {
                let cp = s.chars().next().unwrap() as u32;
                let syl = char_readings[&cp][0];
                composed.push(syl_to_id(syl).unwrap());
            }
        }
        if !readings.contains(&composed) {
            readings.push(composed);
        }
    }

    if top_k == 3 && (margin - 3.5).abs() < 1e-12 {
        cache.insert(w.to_string(), readings.clone());
    }
    readings
}

struct ZhBuildStats {
    file_bytes: usize,
    sha256: String,
    syllables: usize,
    chars: usize,
    words: usize,
    postings: usize,
    abbr_keys: usize,
    bigrams: usize,
    s2t_phrases: usize,
    t2s_phrases: usize,
    emoji_keys: usize,
    latn_entries: usize,
}

fn write_manifests(
    out_dir: &Path,
    corpus_counts: Option<&Path>,
    stats: &ZhBuildStats,
    corpus_meta: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    let root = repo_root();
    let mut lines = vec![
        "SebType Chinese Binary Lexicon (zh.dict) — Source Manifest".to_string(),
        "==========================================================".to_string(),
        String::new(),
        "Output license: CC BY-SA 4.0 (0% GPL).".to_string(),
        "Build script, reading_overrides.tsv & modern_vocab.tsv license: Apache-2.0.".to_string(),
        String::new(),
        "Pinned upstream sources:".to_string(),
    ];
    let mut sorted_specs: Vec<&SourceSpec> = SOURCES.iter().collect();
    sorted_specs.sort_by_key(|s| s.key);
    for s in sorted_specs {
        lines.push(format!("- {}", s.desc));
        lines.push(format!("  License: {}", s.license));
        lines.push(format!("  URL:     {}", s.url));
        lines.push(format!("  SHA-256: {}", s.sha256));
    }

    let emoji_path = root.join("android/app/src/main/assets/emoji/emoji.txt");
    let en_dict_path = root.join("data/en-dict/en_US.dict");
    let ov_path = root.join("data/chinese/reading_overrides.tsv");
    let modern_path = root.join("data/chinese/modern_vocab.tsv");
    let emoji_sha = sha256_file(&emoji_path).map_err(|e| format!("sha256 emoji.txt: {e}"))?;
    let en_sha = sha256_file(&en_dict_path).map_err(|e| format!("sha256 en_US.dict: {e}"))?;
    let ov_sha = sha256_file(&ov_path).map_err(|e| format!("sha256 reading_overrides.tsv: {e}"))?;

    lines.extend([
        "- Unicode CLDR emoji.txt (android/app/src/main/assets/emoji/emoji.txt)".into(),
        "  License: Unicode-3.0".into(),
        format!("  SHA-256: {emoji_sha}"),
        "- SebType en_US.dict (data/en-dict/en_US.dict)".into(),
        "  License: AOSP LatinIME en_US word list (Apache-2.0; Includes Dictionaries © Lexiteria LLC, used by permission) + wordfreq frequencies by Robyn Speer (CC BY-SA 4.0) + SCOWL en_US-large word check (Kevin Atkinson)".into(),
        format!("  SHA-256: {en_sha}"),
        "- SebType reading_overrides.tsv (data/chinese/reading_overrides.tsv)".into(),
        "  License: Apache-2.0".into(),
        format!("  SHA-256: {ov_sha}"),
    ]);
    if modern_path.is_file() {
        let modern_sha =
            sha256_file(&modern_path).map_err(|e| format!("sha256 modern_vocab.tsv: {e}"))?;
        lines.extend([
            "- SebType modern_vocab.tsv (data/chinese/modern_vocab.tsv)".into(),
            "  License: Apache-2.0".into(),
            format!("  SHA-256: {modern_sha}"),
        ]);
    }

    if let Some(cc) = corpus_counts {
        let counts_sha = sha256_file(cc).map_err(|e| format!("sha256({}): {e}", cc.display()))?;
        let params = corpus_meta.get("params").and_then(|v| v.as_object());
        let disc = corpus_meta.get("discovery").and_then(|v| v.as_object());
        let wiki_rev = params
            .and_then(|p| p.get("wiki_parquet_revision"))
            .and_then(|v| v.as_str());
        let wiki_manifest = params
            .and_then(|p| p.get("wiki_parquet_manifest_sha256"))
            .and_then(|v| v.as_str());
        let wiki_rev_str = match (wiki_rev, wiki_manifest) {
            (Some(r), Some(m)) => {
                format!(" (rev {r}, manifest sha256 {}...)", &m[..m.len().min(16)])
            }
            (Some(r), None) => format!(" (rev {r})"),
            (None, Some(m)) => format!(
                " (rev unverified, manifest sha256 {}...)",
                &m[..m.len().min(16)]
            ),
            (None, None) => String::new(),
        };
        let cc_name = cc
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("corpus-counts.tsv");
        lines.extend([
            format!("- SebType non-LCCC Chinese LM train-split counts ({cc_name})"),
            "  Generator: data/chinese/extract_counts.py (full-lexicon segmentation + Wikipedia train-title & PMI/entropy discovery) over tools/chinese-lm/corpus.py non-LCCC train splits".into(),
            format!("  Sources: Wikipedia 20231101.zh{wiki_rev_str} articles & train-split titles / Wikinews / Wikibooks / Wikiquote / Wikivoyage / Wikisource (vernacular) (CC BY-SA 4.0), Tatoeba (CC BY 2.0 FR), OpenAssistant oasst2 / KdConv / HundredCV-Chat / synthetic-colloquial (Apache-2.0), Chinese Meetings (CC BY-SA 4.0); see tools/chinese-lm/SOURCES.md"),
            "  License: CC BY-SA 4.0 (aggregate, 0% GPL)".into(),
            format!("  SHA-256: {counts_sha}"),
        ]);
        if let Some(note) = corpus_meta
            .get("corpus_note")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            lines.push(format!("  Corpus note: {note}"));
        }
        if let Some(p) = params {
            let mut keys: Vec<&String> = p.keys().collect();
            keys.sort();
            let param_str = keys
                .into_iter()
                .filter_map(|k| {
                    let v = &p[k];
                    if v.is_null() {
                        None
                    } else if let Some(b) = v.as_bool() {
                        Some(format!("{k}={}", if b { "True" } else { "False" }))
                    } else if let Some(s) = v.as_str() {
                        Some(format!("{k}={s}"))
                    } else {
                        Some(format!("{k}={v}"))
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            if !param_str.is_empty() {
                lines.push(format!("  Extract params: {param_str}"));
            }
        }
        if let Some(d) = disc {
            let disc_str = [
                "wiki_titles_loaded",
                "wiki_accepted",
                "pmi_sfx_accepted",
                "pmi_accepted",
                "total_discovered",
            ]
            .iter()
            .filter_map(|&k| d.get(k).map(|v| format!("{k}={v}")))
            .collect::<Vec<_>>()
            .join(", ");
            if !disc_str.is_empty() {
                lines.push(format!("  Discovery: {disc_str}"));
            }
        }
    }

    let file_mb = format!("{:.2} MB", stats.file_bytes as f64 / (1024.0 * 1024.0));
    lines.extend([
        String::new(),
        "Build summary:".into(),
        format!("  file_bytes: {}", stats.file_bytes),
        format!("  file_mb: {file_mb}"),
        format!("  sha256: {}", stats.sha256),
        format!("  syllables: {}", stats.syllables),
        format!("  chars: {}", stats.chars),
        format!("  words: {}", stats.words),
        format!("  postings: {}", stats.postings),
        format!("  abbr_keys: {}", stats.abbr_keys),
        format!("  bigrams: {}", stats.bigrams),
        format!("  s2t_phrases: {}", stats.s2t_phrases),
        format!("  t2s_phrases: {}", stats.t2s_phrases),
        format!("  emoji_keys: {}", stats.emoji_keys),
        format!("  latn_entries: {}", stats.latn_entries),
        String::new(),
    ]);
    fs::write(out_dir.join("SOURCE.txt"), lines.join("\n"))
        .map_err(|e| format!("write SOURCE.txt: {e}"))?;

    let lic = r#"SebType zh.dict License Notice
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
- SebType modern_vocab.tsv — Apache License 2.0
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
"#;
    fs::write(out_dir.join("LICENSE"), lic).map_err(|e| format!("write LICENSE: {e}"))
}

/// Valid Simplified Chinese (GB2312) characters that also appear as target values in OpenCC
/// `JPVariants.txt` without appearing as `STCharacters.txt` keys or `TSCharacters.txt` values.
const JP_VARIANTS_VALID_SIMP: &[char] = &['予', '弁', '欠', '浜', '疏', '糸', '缶', '醋'];

/// Strictly Japan-only Shinjitai characters that appear in OpenCC `STCharacters.txt` keys or
/// `TSCharacters.txt` values as legacy compatibility entries (not GB2312 Simplified Chinese).
const JP_VARIANTS_NON_SIMP_FORCE: &[char] = &['戯', '麹', '麺'];

/// Valid Simplified Chinese (GB2312) characters that `TSCharacters.txt` maps to another
/// Simplified character (e.g. `乾` in `乾坤`/`乾隆`, `吒` in `哪吒`, `徵` in `宫商角徵羽`,
/// `薹` in `蒜薹`, surnames `於`/`甯`/`麴`) and must not be demoted as Traditional-only.
const TRAD_ONLY_SIMP_EXEMPT: &[char] = &[
    '乾', '吒', '夥', '徵', '捱', '摺', '於', '榘', '甯', '菸', '薹', '醣', '麴',
];

/// Composes OpenCC `TWVariants` onto `STCharacters` and `STPhrases` outputs so modern Traditional
/// Chinese forms (`吃`, `為`, `麵`, `裡`, `眾`, `峰`, `群`, `啟`, `痺`, etc.) are emitted instead
/// of archaic Kangxi Orthodox forms (`喫`, `爲`, `麪`, `裏`, `衆`, `峯`, `羣`, `啓`).
///
/// Only applies character replacements that preserve `t2s` round-tripping via `ts_ch` and stay
/// consistent between single-character and phrase conversion:
/// - In `STCharacters`, rewrites archaic Traditional targets via `TWVariants` when `t2s` still
///   returns the same Simplified character.
/// - Also adds the round-trip-safe `痹 <-> 痺` Traditional variant pair (present in `TWVariants`
///   and absent from OpenCC `STCharacters`/`TSCharacters`) so `麻痹` <-> `麻痺` works cleanly in
///   Traditional mode.
/// - In `STPhrases`, skips `TWVariants` entries whose keys are already valid Simplified characters
///   not mapped by `st_ch` (`污 -> 汙`, `泄 -> 洩`, `棱 -> 稜`, `踊 -> 踴`) so phrases stay
///   consistent with single-character `s2t` output, while still rewriting `痹 -> 痺` and `擡 -> 抬`.
pub fn compose_tw_variants(
    st_ch: &mut BTreeMap<u32, u32>,
    st_ph: &mut BTreeMap<String, String>,
    tw_ch: &BTreeMap<u32, u32>,
    ts_ch: &mut BTreeMap<u32, u32>,
) {
    // Enable `痹 <-> 痺` (`TWVariants.txt`) symmetrically so `麻痹` -> `麻痺` round-trips cleanly.
    if tw_ch.get(&('痹' as u32)) == Some(&('痺' as u32)) {
        st_ch.entry('痹' as u32).or_insert('痺' as u32);
        ts_ch.entry('痺' as u32).or_insert('痹' as u32);
    }

    let t2s_of = |cp: u32| ts_ch.get(&cp).copied().unwrap_or(cp);

    let mut updated_ch: BTreeMap<u32, u32> = BTreeMap::new();
    for (&src, &dst) in st_ch.iter() {
        let mapped = match tw_ch.get(&dst) {
            Some(&tw) if t2s_of(tw) == t2s_of(dst) || t2s_of(tw) == src => tw,
            _ => dst,
        };
        if mapped != src {
            updated_ch.insert(src, mapped);
        }
    }
    *st_ch = updated_ch;

    for (src, dst) in st_ph.iter_mut() {
        let src_chars: Vec<char> = src.chars().collect();
        let dst_chars: Vec<char> = dst.chars().collect();
        let same_len = src_chars.len() == dst_chars.len();
        let mut changed = false;
        let mut out = String::with_capacity(dst.len());
        for (i, &dc) in dst_chars.iter().enumerate() {
            let dcp = dc as u32;
            let mapped = if let Some(&tw) = tw_ch.get(&dcp) {
                let normalizes_trad = ts_ch.contains_key(&dcp) && t2s_of(tw) == t2s_of(dcp);
                let matches_char_map = st_ch.get(&dcp) == Some(&tw);
                let restores_src =
                    same_len && src_chars[i] != dc && t2s_of(tw) == src_chars[i] as u32;
                if normalizes_trad || matches_char_map || restores_src {
                    changed = true;
                    char::from_u32(tw).unwrap_or(dc)
                } else {
                    dc
                }
            } else {
                dc
            };
            out.push(mapped);
        }
        if changed {
            *dst = out;
        }
    }
}

/// Returns the set of strictly non-Simplified Japanese Shinjitai characters from `JPVariants.txt`
/// (i.e. `jp != trad` entries that are not valid Simplified Chinese).
pub fn strict_jp_shinjitai_chars(
    jp_ch: &BTreeMap<u32, u32>,
    st_ch_raw: &BTreeMap<u32, u32>,
    ts_ch: &BTreeMap<u32, u32>,
) -> HashSet<u32> {
    let ts_values: HashSet<u32> = ts_ch.values().copied().collect();
    let valid_simp: HashSet<u32> = JP_VARIANTS_VALID_SIMP.iter().map(|&c| c as u32).collect();
    let force_jp: HashSet<u32> = JP_VARIANTS_NON_SIMP_FORCE
        .iter()
        .map(|&c| c as u32)
        .collect();

    let mut out = HashSet::new();
    for (&trad, &jp) in jp_ch {
        if jp == trad || valid_simp.contains(&jp) {
            continue;
        }
        if force_jp.contains(&jp) || (!st_ch_raw.contains_key(&jp) && !ts_values.contains(&jp)) {
            out.insert(jp);
        }
    }
    out
}

/// Returns the set of strictly Traditional-only characters: characters that `ts_ch` maps to a
/// different Simplified character, are not themselves Simplified keys in `st_ch_raw`, and are not
/// valid GB2312 Simplified characters with distinct Simplified usage.
pub fn strict_traditional_only_chars(
    st_ch_raw: &BTreeMap<u32, u32>,
    ts_ch: &BTreeMap<u32, u32>,
) -> HashSet<u32> {
    let exempt: HashSet<u32> = TRAD_ONLY_SIMP_EXEMPT.iter().map(|&c| c as u32).collect();
    ts_ch
        .iter()
        .filter_map(|(&trad, &simp)| {
            if trad != simp && !st_ch_raw.contains_key(&trad) && !exempt.contains(&trad) {
                Some(trad)
            } else {
                None
            }
        })
        .collect()
}

/// Inputs for computing a single-character secondary-reading penalty in Q6 log-prob units.
pub struct SecondaryPenaltyInput {
    pub reading_idx: usize,
    pub mass: f64,
    pub best_mass: f64,
    pub multi_mass: f64,
    pub single_prob: f64,
    pub tot_single_target: f64,
    pub tot_char_syl_mass: f64,
    pub in_char_ov: bool,
    pub has_corpus: bool,
    pub is_standalone_secondary: bool,
}

/// Computes the secondary-reading penalty (in Q6 log-prob units) for a single-character posting
/// with `reading_idx > 0`, ensuring compound-only secondary readings do not inherit the primary
/// reading's standalone prior and zero-evidence secondary readings are properly buried.
pub fn single_char_secondary_penalty_q6(inp: &SecondaryPenaltyInput) -> Option<i32> {
    if inp.reading_idx == 0 {
        return Some(0);
    }
    let ratio = if inp.best_mass > 0.0 {
        inp.mass / inp.best_mass
    } else {
        0.0
    };
    let mut pen_q6 = if ratio < 0.002 && !inp.in_char_ov {
        if inp.reading_idx > 1 {
            return None;
        }
        512
    } else {
        ((-ratio.max(1e-4).ln()).max(0.0) * 64.0).round_ties_even() as i32
    };
    // Bound compound-only secondary readings on standalone-dominated high-frequency chars
    // (`single_prob > tot_single_target * 1e-3`, above the `f_iw` saturation ceiling) so a primary
    // reading's massive standalone prior (e.g. 给=gei, 的=de, 着=zhe, 说=shuo) cannot push the
    // secondary reading ahead of common primary single chars without hurting normal polyphones
    // like 嚼=jiao or 囤=tun.
    if inp.has_corpus
        && inp.multi_mass > 0.0
        && !inp.is_standalone_secondary
        && inp.single_prob > inp.tot_single_target * 1.0e-3
    {
        let f_iw_raw = inp.multi_mass / inp.tot_char_syl_mass.max(1.0);
        let f_iw = f_iw_raw / (1.0 + f_iw_raw / 1.0e-3);
        let p_iw_only = (inp.tot_single_target * 0.27 * f_iw).max(1.0e-8);
        if inp.single_prob > p_iw_only {
            let pen_iw_q6 = ((inp.single_prob / p_iw_only).ln() * 64.0).round_ties_even() as i32;
            pen_q6 = pen_q6.max(pen_iw_q6);
        }
    }
    Some(pen_q6)
}

pub struct ZhBuildOptions {
    pub out_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub corpus_counts: Option<PathBuf>,
    pub extract_record: Option<PathBuf>,
    pub max_words: usize,
    pub max_bigrams: usize,
    pub offline: bool,
}

pub fn build_chinese(opts: &ZhBuildOptions) -> Result<(), String> {
    fs::create_dir_all(&opts.out_dir)
        .map_err(|e| format!("create_dir_all({}): {e}", opts.out_dir.display()))?;
    let root = repo_root();

    // 1. Fetch & verify pinned sources
    let mut fetched: HashMap<&'static str, PathBuf> = HashMap::new();
    for spec in SOURCES {
        let p = fetch_source(&opts.cache_dir, spec, opts.offline)?;
        fetched.insert(spec.key, p);
    }

    // 2. Load readings, overrides, and lexicons
    let (mut char_readings, phrase_readings) = load_pypinyin(&fetched["pypinyin"])?;
    let (char_ov, phrase_ov) = load_overrides(&root.join("data/chinese/reading_overrides.tsv"))?;
    for (&cp, rlist) in &char_ov {
        let mut merged = rlist.clone();
        if let Some(existing) = char_readings.get(&cp) {
            for &r in existing {
                if !merged.contains(&r) {
                    merged.push(r);
                }
            }
        }
        char_readings.insert(cp, merged);
    }

    let jieba_freq = load_jieba(&fetched["jieba"])?;
    let (cedict_words, cedict_cn_en) = load_cedict(&fetched["cedict"])?;
    let thuocl_paths: Vec<PathBuf> = SOURCES
        .iter()
        .filter(|s| s.key.starts_with("thuocl_"))
        .map(|s| fetched[s.key].clone())
        .collect();
    let (thuocl_freq, thuocl_norm) = load_thuocl_normalized(&thuocl_paths)?;
    let (modern_floors, modern_readings) =
        load_modern_vocab(&root.join("data/chinese/modern_vocab.tsv"))?;

    let mut corpus = load_corpus_counts(opts.corpus_counts.as_deref())?;
    if let Some(ref rec_path) = opts.extract_record {
        if rec_path.is_file() {
            let txt = fs::read_to_string(rec_path)
                .map_err(|e| format!("read({}): {e}", rec_path.display()))?;
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&txt) {
                for key in ["params", "discovery", "corpus_note"] {
                    if let Some(val) = map.get(key) {
                        if !val.is_null() && val.as_object().is_none_or(|o| !o.is_empty()) {
                            corpus.meta.insert(key.to_string(), val.clone());
                        }
                    }
                }
            }
        }
    }

    let (mut st_ch, mut st_ph) = load_opencc_table(&fetched["opencc_st_chars"])?;
    let (st_ph_ch, st_ph_multi) = load_opencc_table(&fetched["opencc_st_phrases"])?;
    st_ch.extend(st_ph_ch);
    st_ph.extend(st_ph_multi);

    let (mut ts_ch, mut ts_ph) = load_opencc_table(&fetched["opencc_ts_chars"])?;
    let (ts_ph_ch, ts_ph_multi) = load_opencc_table(&fetched["opencc_ts_phrases"])?;
    ts_ch.extend(ts_ph_ch);
    ts_ph.extend(ts_ph_multi);

    let (tw_ch, _) = load_opencc_table(&fetched["opencc_tw_variants"])?;
    let (jp_ch, _) = load_opencc_table(&fetched["opencc_jp_variants"])?;

    let st_ch_raw = st_ch.clone();
    let strict_jp_shinjitai = strict_jp_shinjitai_chars(&jp_ch, &st_ch_raw, &ts_ch);
    compose_tw_variants(&mut st_ch, &mut st_ph, &tw_ch, &mut ts_ch);
    let strict_trad_only = strict_traditional_only_chars(&st_ch_raw, &ts_ch);

    // 3. Collect character set
    let mut used_chars: BTreeSet<u32> = BTreeSet::new();
    let collect_from = |keys: Vec<&String>, used: &mut BTreeSet<u32>| {
        for w in keys {
            for ch in w.chars() {
                let cp = ch as u32;
                if char_readings.contains_key(&cp) {
                    used.insert(cp);
                }
            }
        }
    };
    collect_from(jieba_freq.keys().collect(), &mut used_chars);
    collect_from(cedict_words.keys().collect(), &mut used_chars);
    collect_from(thuocl_freq.keys().collect(), &mut used_chars);
    collect_from(corpus.raw_uni.keys().collect(), &mut used_chars);
    collect_from(phrase_ov.keys().collect(), &mut used_chars);
    collect_from(modern_floors.keys().collect(), &mut used_chars);

    let mut all_cr_cps: Vec<u32> = char_readings.keys().copied().collect();
    all_cr_cps.sort_unstable();
    for cp in all_cr_cps {
        if used_chars.len() >= 65_000 {
            break;
        }
        if cp <= 0x9FFF {
            used_chars.insert(cp);
        }
    }
    let chars_sorted: Vec<u32> = used_chars.into_iter().collect();
    let cp_to_cid: HashMap<u32, u16> = chars_sorted
        .iter()
        .enumerate()
        .map(|(idx, &cp)| (cp, idx as u16))
        .collect();

    // 4. Blend vocabulary scores & select words
    let has_corpus = !corpus.raw_uni.is_empty();
    let total_uni_mix = {
        let s: f64 = corpus.mix_uni.values().sum();
        if s == 0.0 {
            1.0
        } else {
            s
        }
    };

    let mut all_vocab: HashSet<String> = HashSet::new();
    all_vocab.extend(jieba_freq.keys().cloned());
    all_vocab.extend(cedict_words.keys().cloned());
    all_vocab.extend(thuocl_freq.keys().cloned());
    all_vocab.extend(phrase_ov.keys().cloned());
    all_vocab.extend(modern_floors.keys().cloned());
    if has_corpus {
        for (w, &c) in &corpus.raw_uni {
            if w.chars().count() == 1 || c >= 3 {
                all_vocab.insert(w.clone());
            }
        }
    }
    for &cp in &chars_sorted {
        if let Some(ch) = char::from_u32(cp) {
            all_vocab.insert(ch.to_string());
        }
    }

    let total_jf = {
        let s = jieba_freq.values().sum::<i64>() as f64;
        if s == 0.0 {
            1.0
        } else {
            s
        }
    };

    let mut single_raw: BTreeMap<String, (f64, i64, f64, f64, f64, bool)> = BTreeMap::new();
    let mut single_probs: BTreeMap<String, f64> = BTreeMap::new();
    let mut multi_candidates: Vec<(f64, i64, i64, i64, String, f64)> = Vec::new();

    for w in all_vocab {
        if !w.chars().all(|c| cp_to_cid.contains_key(&(c as u32))) {
            continue;
        }
        let wlen = w.chars().count();
        let rc = corpus.raw_uni.get(&w).copied().unwrap_or(0);
        let cm = corpus.mix_uni.get(&w).copied().unwrap_or(0.0);
        let jf = jieba_freq.get(&w).copied().unwrap_or(0);
        let tf = thuocl_freq.get(&w).copied().unwrap_or(0);
        let in_cedict = cedict_words.contains_key(&w);
        let in_ov = phrase_ov.contains_key(&w);
        let modern_floor = modern_floors.get(&w).copied();
        let p_j = jf as f64 / total_jf;
        let p_t = thuocl_norm.get(&w).copied().unwrap_or(0.0);
        let p_dict = (if in_cedict { 1.0e-8 } else { 0.0 }) + (if in_ov { 3.0e-6 } else { 0.0 });
        let (p_c, mut prob) = if has_corpus {
            let pc = cm / total_uni_mix;
            let p_t_prior = (THUOCL_CORPUS_PRIOR_WEIGHT * p_t).min(THUOCL_CORPUS_PRIOR_CAP);
            (pc, 0.70 * pc + 0.26 * p_j + p_t_prior + p_dict)
        } else {
            (0.0, 0.88 * p_j + 0.12 * p_t + p_dict)
        };
        if let Some(floor) = modern_floor {
            if prob < floor {
                prob = floor;
            }
        }
        if wlen == 1 {
            single_raw.insert(w.clone(), (p_c, rc, p_j, p_t, p_dict, in_cedict));
            single_probs.insert(w, prob.max(1.0e-8));
        } else {
            if w.chars().any(|c| strict_jp_shinjitai.contains(&(c as u32))) {
                continue;
            }
            let backed = in_ov || modern_floor.is_some() || in_cedict || tf >= 20 || jf >= 5;
            let survives = backed || corpus_only_multi_survives(&w, wlen, rc, p_c);
            if !survives {
                continue;
            }
            multi_candidates.push((prob, rc, jf, tf, w, prob.max(2.0e-8)));
        }
    }

    multi_candidates.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.4.cmp(&b.4))
    });
    let top_multi: Vec<(String, f64)> = multi_candidates
        .into_iter()
        .take(opts.max_words)
        .map(|(_, _, _, _, w, floored)| (w, floored))
        .collect();

    let tot_single_target = {
        let s: f64 = single_probs.values().sum();
        if s == 0.0 {
            1.0
        } else {
            s
        }
    };
    if has_corpus {
        let mut in_word_mass: BTreeMap<char, f64> = BTreeMap::new();
        for (w, &cm) in &corpus.mix_uni {
            if w.chars().count() >= 2 && cm > 0.0 {
                let mass = cm / total_uni_mix;
                for ch in w.chars() {
                    *in_word_mass.entry(ch).or_insert(0.0) += mass;
                }
            }
        }
        let tot_iw = {
            let s: f64 = in_word_mass.values().sum();
            if s == 0.0 {
                1.0
            } else {
                s
            }
        };
        let tot_sc = {
            let s: f64 = single_raw.values().map(|v| v.0).sum();
            if s == 0.0 {
                1.0
            } else {
                s
            }
        };
        let tot_jc = {
            let s: f64 = single_raw.values().filter(|v| v.1 > 0).map(|v| v.2).sum();
            if s == 0.0 {
                1.0
            } else {
                s
            }
        };
        for (ch_str, &(p_c, rc, p_j, p_t, p_dict, in_cedict)) in &single_raw {
            let ch = ch_str.chars().next().unwrap();
            let iw_ch = in_word_mass.get(&ch).copied().unwrap_or(0.0);
            let f_c = p_c / tot_sc;
            let f_iw_raw = iw_ch / tot_iw;
            let f_iw = f_iw_raw / (1.0 + f_iw_raw / 1.0e-3);
            let f_j = if rc > 0 { p_j / tot_jc } else { 0.0 };
            let p_cedict_sc = if in_cedict && (rc > 0 || iw_ch > 0.0) {
                1.5e-7
            } else {
                0.0
            };
            let prob_ch = tot_single_target * (0.68 * f_c + 0.27 * f_iw + 0.05 * f_j)
                + 0.01 * p_t
                + p_dict
                + p_cedict_sc;
            single_probs.insert(ch_str.clone(), prob_ch.max(1.0e-8));
        }
    }

    // Demote strictly Traditional-only and strictly Japan-only Shinjitai single characters below
    // the Simplified floor (1e-8) so Simplified single-char lists always prefer Simplified chars,
    // while Traditional mode still maps Simplified -> Traditional via `s2t`.
    for (ch_str, prob) in &mut single_probs {
        let cp = ch_str.chars().next().unwrap() as u32;
        if strict_trad_only.contains(&cp) || strict_jp_shinjitai.contains(&cp) {
            *prob = (*prob).min(1.0e-9);
        }
    }

    let mut singles_sorted: Vec<(String, f64)> =
        single_probs.iter().map(|(k, &v)| (k.clone(), v)).collect();
    singles_sorted.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut kept_words = singles_sorted;
    kept_words.extend(top_multi);

    let total_mass = {
        let s: f64 = kept_words.iter().map(|(_, p)| *p).sum();
        if s == 0.0 {
            1.0
        } else {
            s
        }
    };
    let mut word_probs: Vec<f64> = Vec::with_capacity(kept_words.len());
    let mut words_out: Vec<(Vec<u16>, i32)> = Vec::with_capacity(kept_words.len());
    let mut word_to_id: HashMap<String, u32> = HashMap::with_capacity(kept_words.len());
    for (w, mass) in &kept_words {
        let wid = words_out.len() as u32;
        word_to_id.insert(w.clone(), wid);
        let cids: Vec<u16> = w.chars().map(|c| cp_to_cid[&(c as u32)]).collect();
        let prob = *mass / total_mass;
        word_probs.push(prob);
        let logp = prob.max(1e-12).ln();
        words_out.push((cids, (logp * 256.0).round_ties_even() as i32));
    }

    // 5. Resolve readings for multi-char words & estimate per-(char, syl) weights
    let mut char_syl_mass: BTreeMap<(u32, u16), f64> = BTreeMap::new();
    let mut subword_readings: HashMap<String, Vec<u16>> = HashMap::new();
    for (sw, rlist) in &cedict_words {
        if sw.chars().count() >= 2 && !rlist.is_empty() {
            subword_readings.insert(
                sw.clone(),
                rlist[0].iter().map(|s| syl_to_id(s).unwrap()).collect(),
            );
        }
    }
    for (sw, syls) in &phrase_readings {
        if sw.chars().count() >= 2 {
            subword_readings.insert(
                sw.clone(),
                syls.iter().map(|s| syl_to_id(s).unwrap()).collect(),
            );
        }
    }
    for (sw, rlist) in &modern_readings {
        if sw.chars().count() >= 2 && !rlist.is_empty() {
            subword_readings.insert(
                sw.clone(),
                rlist[0].iter().map(|s| syl_to_id(s).unwrap()).collect(),
            );
        }
    }
    for (sw, rlist) in &phrase_ov {
        if sw.chars().count() >= 2 && !rlist.is_empty() {
            subword_readings.insert(
                sw.clone(),
                rlist[0].iter().map(|s| syl_to_id(s).unwrap()).collect(),
            );
        }
    }

    let word_logp: HashMap<String, f64> = word_to_id
        .iter()
        .map(|(w, &wid)| (w.clone(), words_out[wid as usize].1 as f64 / 256.0))
        .collect();
    let mut compose_cache: HashMap<String, Vec<Vec<u16>>> = HashMap::new();

    let mut postings_by_syls: Vec<(Vec<u16>, u32, i32)> = Vec::new();
    let mut abbr_candidates: BTreeMap<u32, Vec<(i32, u32)>> = BTreeMap::new();

    for (w, mass) in &kept_words {
        let wlen = w.chars().count();
        if wlen < 2 {
            continue;
        }
        let wid = word_to_id[w];
        let uni_q8 = words_out[wid as usize].1;

        let rlists: Vec<Vec<u16>> = if let Some(ov) = phrase_ov.get(w) {
            ov.iter()
                .map(|r| r.iter().map(|s| syl_to_id(s).unwrap()).collect())
                .collect()
        } else if let Some(mr) = modern_readings.get(w) {
            mr.iter()
                .map(|r| r.iter().map(|s| syl_to_id(s).unwrap()).collect())
                .collect()
        } else {
            let mut out: Vec<Vec<u16>> = Vec::new();
            if let Some(pr) = phrase_readings.get(w) {
                out.push(pr.iter().map(|s| syl_to_id(s).unwrap()).collect());
            }
            if let Some(cr) = cedict_words.get(w) {
                let w_chars: Vec<char> = w.chars().collect();
                for r in cr {
                    let sids: Vec<u16> = r.iter().map(|s| syl_to_id(s).unwrap()).collect();
                    if !out.contains(&sids) {
                        let ok = r.iter().enumerate().all(|(i, &syl)| {
                            char_readings
                                .get(&(w_chars[i] as u32))
                                .is_some_and(|list| list.contains(&syl))
                        });
                        if ok {
                            out.push(sids);
                        }
                    }
                }
            }
            if out.is_empty() {
                let char_fb: Vec<u16> = w
                    .chars()
                    .map(|c| syl_to_id(char_readings[&(c as u32)][0]).unwrap())
                    .collect();
                for composed in compose_subword_readings(
                    w,
                    3,
                    3.5,
                    &word_logp,
                    &subword_readings,
                    &char_readings,
                    &mut compose_cache,
                ) {
                    if !out.contains(&composed) {
                        out.push(composed);
                    }
                }
                if !out.contains(&char_fb) {
                    out.push(char_fb);
                }
            }
            out.truncate(3);
            out
        };

        for (idx, sids) in rlists.iter().enumerate() {
            let pen_q6 = if idx == 0 { 0 } else { 96 };
            postings_by_syls.push((sids.clone(), wid, pen_q6));
            if idx == 0 {
                for (ch, &sid) in w.chars().zip(sids.iter()) {
                    *char_syl_mass.entry((ch as u32, sid)).or_insert(0.0) += *mass;
                }
            }
        }

        if (2..=4).contains(&wlen) {
            let sids = &rlists[0];
            let inits: Vec<u8> = sids
                .iter()
                .map(|&sid| initial_of(CANONICAL_SYLLABLES[(sid - 1) as usize]))
                .collect();
            if inits.iter().all(|&iid| iid != 0) {
                let mut key = (inits.len() as u32) << 25;
                for (i, &iid) in inits.iter().enumerate() {
                    key |= (iid as u32) << (20 - i * 5);
                }
                abbr_candidates.entry(key).or_default().push((uni_q8, wid));
            }
        }
    }

    // Single-char postings
    let de_sid = syl_to_id("de").unwrap();
    let shui_sid = syl_to_id("shui").unwrap();
    let huan_sid = syl_to_id("huan").unwrap();
    let zhao_sid = syl_to_id("zhao").unwrap();
    let tot_char_syl_mass = char_syl_mass.values().sum::<f64>().max(1.0);
    for &cp in &chars_sorted {
        let ch = char::from_u32(cp).unwrap();
        let ch_str = ch.to_string();
        let wid = word_to_id[&ch_str];
        let sids: Vec<u16> = char_readings[&cp]
            .iter()
            .filter_map(|r| syl_to_id(r))
            .collect();
        if sids.is_empty() {
            continue;
        }
        let raw_multi_masses: Vec<f64> = sids
            .iter()
            .map(|&sid| char_syl_mass.get(&(cp, sid)).copied().unwrap_or(0.0))
            .collect();
        let mut masses = raw_multi_masses.clone();
        let sp = single_probs.get(&ch_str).copied().unwrap_or(0.0);
        masses[0] += sp;
        if ch == '地' && sids.len() >= 2 && sids[1] == de_sid {
            masses[1] += 0.15 * sp;
        } else if ch == '谁' && sids.len() >= 2 && sids[1] == shui_sid {
            masses[1] += 0.08 * sp;
        } else if ch == '还' && sids.len() >= 2 && sids[1] == huan_sid {
            masses[1] += 0.025 * sp;
        } else if ch == '着' && sids.len() >= 2 && sids[1] == zhao_sid {
            masses[1] += 0.07 * sp;
        }
        let max_m = masses.iter().copied().fold(0.0f64, f64::max);
        let in_char_ov = char_ov.contains_key(&cp);
        if in_char_ov {
            masses[0] = masses[0].max(max_m * 1.5 + 1.0e-12);
        } else if masses[0] == 0.0 && max_m == 0.0 {
            masses[0] = 1.0;
        }
        let best_m = {
            let m = masses.iter().copied().fold(0.0f64, f64::max);
            if m == 0.0 {
                1.0
            } else {
                m
            }
        };
        for (i, ((&sid, &m), &m_multi)) in sids
            .iter()
            .zip(masses.iter())
            .zip(raw_multi_masses.iter())
            .enumerate()
        {
            let is_standalone_secondary = (ch == '地' && sid == de_sid)
                || (ch == '谁' && sid == shui_sid)
                || (ch == '还' && sid == huan_sid)
                || (ch == '着' && sid == zhao_sid);
            if let Some(pen_q6) = single_char_secondary_penalty_q6(&SecondaryPenaltyInput {
                reading_idx: i,
                mass: m,
                best_mass: best_m,
                multi_mass: m_multi,
                single_prob: sp,
                tot_single_target,
                tot_char_syl_mass,
                in_char_ov,
                has_corpus,
                is_standalone_secondary,
            }) {
                postings_by_syls.push((vec![sid], wid, pen_q6));
            }
        }
    }

    // Prune ABBR top-K
    let mut abbr_map: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (key, mut items) in abbr_candidates {
        let len = key >> 25;
        let cap = if len == 2 {
            24
        } else if len == 3 {
            16
        } else {
            12
        };
        items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        abbr_map.insert(key, items.into_iter().take(cap).map(|(_, w)| w).collect());
    }

    // 6. Word Bigrams
    let mut bigr_map: BTreeMap<u32, Vec<(u32, i32)>> = BTreeMap::new();
    if !corpus.raw_bi.is_empty() {
        let mut prev_bi_raw_totals: HashMap<u32, i64> = HashMap::new();
        let mut prev_bi_mix_totals: HashMap<u32, f64> = HashMap::new();
        let mut candidates_bi: Vec<(i64, f64, u32, u32, &String)> = Vec::new();
        for ((w1, w2), &cnt) in &corpus.raw_bi {
            if cnt < 3 {
                continue;
            }
            if let (Some(&id1), Some(&id2)) = (word_to_id.get(w1), word_to_id.get(w2)) {
                let bmix = corpus
                    .mix_bi
                    .get(&(w1.clone(), w2.clone()))
                    .copied()
                    .unwrap_or(0.0);
                *prev_bi_raw_totals.entry(id1).or_insert(0) += cnt;
                *prev_bi_mix_totals.entry(id1).or_insert(0.0) += bmix;
                candidates_bi.push((cnt, bmix, id1, id2, w1));
            }
        }
        let mut scored_bi: Vec<(f64, u32, u32, i32)> = Vec::new();
        for (cnt, bmix, id1, id2, w1) in candidates_bi {
            let raw_denom = corpus
                .raw_uni
                .get(w1)
                .copied()
                .unwrap_or(0)
                .max(prev_bi_raw_totals[&id1]);
            let mix_denom = corpus
                .mix_uni
                .get(w1)
                .copied()
                .unwrap_or(0.0)
                .max(prev_bi_mix_totals[&id1]);
            let shrink = (cnt as f64 - 0.75).max(0.25) / (cnt as f64 + 5.0);
            let p_raw = (cnt as f64 - 0.75).max(0.25) / (raw_denom as f64 + 5.0);
            let p_mix = if mix_denom > 0.0 {
                (bmix / mix_denom) * shrink
            } else {
                p_raw
            };
            // Preserve NaN -> 1e-12 mapping (`f64::clamp` preserves NaN).
            #[allow(clippy::manual_clamp)]
            let p_bi = p_mix.max(1e-12).min(0.99);
            let p_u2 = word_probs[id2 as usize];
            let lift = p_bi / p_u2.max(1e-12);
            if lift < 0.30 && cnt < 20 {
                continue;
            }
            let info_score = bmix * lift.max(1.0).ln().max(0.25);
            let nlogp_q6 = ((-p_bi.max(1e-12).ln()).max(0.0) * 64.0).round_ties_even() as i32;
            scored_bi.push((info_score, id1, id2, nlogp_q6));
        }
        scored_bi.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        for (_, id1, id2, nlogp_q6) in scored_bi.into_iter().take(opts.max_bigrams) {
            bigr_map.entry(id1).or_default().push((id2, nlogp_q6));
        }
    }

    // 7. Emoji & Latin / CN-EN / Pinned
    let emoji_entries = load_emoji(&root.join("android/app/src/main/assets/emoji/emoji.txt"))?;
    let mut latn_entries: Vec<(String, String, i32, u8)> =
        load_en_words(&root.join("data/en-dict/en_US.dict"), 10_000)?;
    for (k, v) in cedict_cn_en.into_iter().take(500) {
        latn_entries.push((k, v, (-4.0f64 * 256.0).round_ties_even() as i32, 1));
    }
    for &(k, v) in CURATED_CN_EN {
        latn_entries.push((
            k.to_string(),
            v.to_string(),
            (-2.0f64 * 256.0).round_ties_even() as i32,
            1,
        ));
    }
    for &(k, v, sc) in PINNED_SHORTCUTS {
        latn_entries.push((
            k.to_string(),
            v.to_string(),
            (sc * 256.0).round_ties_even() as i32,
            2,
        ));
    }

    // 8. Pack binary
    let char_table: Vec<(u32, Vec<u16>)> = chars_sorted
        .iter()
        .map(|&cp| {
            let sids = char_readings[&cp]
                .iter()
                .filter_map(|r| syl_to_id(r))
                .collect();
            (cp, sids)
        })
        .collect();

    let s2t_chars: Vec<(u32, u32)> = st_ch.into_iter().collect();
    let t2s_chars: Vec<(u32, u32)> = ts_ch.into_iter().collect();
    let s2t_phrases: Vec<(String, String)> = st_ph.into_iter().collect();
    let t2s_phrases: Vec<(String, String)> = ts_ph.into_iter().collect();

    let data = pack_zh_dict(&ZhPackInput {
        chars: &char_table,
        words: &words_out,
        postings_by_syls: &postings_by_syls,
        abbr_map: &abbr_map,
        bigrams: &bigr_map,
        s2t_chars: &s2t_chars,
        t2s_chars: &t2s_chars,
        s2t_phrases: &s2t_phrases,
        t2s_phrases: &t2s_phrases,
        emoji_entries: &emoji_entries,
        latn_entries: &latn_entries,
    });

    let out_path = opts.out_dir.join("zh.dict");
    let tmp_path = opts.out_dir.join("zh.dict.tmp");
    fs::write(&tmp_path, &data).map_err(|e| format!("write({}): {e}", tmp_path.display()))?;
    fs::rename(&tmp_path, &out_path).map_err(|e| format!("rename({}): {e}", out_path.display()))?;

    let digest = sha256_bytes(&data);
    let stats = ZhBuildStats {
        file_bytes: data.len(),
        sha256: digest.clone(),
        syllables: CANONICAL_SYLLABLES.len(),
        chars: char_table.len(),
        words: words_out.len(),
        postings: postings_by_syls.len(),
        abbr_keys: abbr_map.len(),
        bigrams: bigr_map.values().map(|v| v.len()).sum(),
        s2t_phrases: s2t_phrases.len(),
        t2s_phrases: t2s_phrases.len(),
        emoji_keys: emoji_entries.len(),
        latn_entries: latn_entries.len(),
    };
    write_manifests(
        &opts.out_dir,
        opts.corpus_counts.as_deref(),
        &stats,
        &corpus.meta,
    )?;

    let mb = data.len() as f64 / (1024.0 * 1024.0);
    println!(
        "Built {} ({mb:.2} MB, sha256={}...)",
        out_path.display(),
        &digest[..16]
    );
    println!("  syllables: {}", stats.syllables);
    println!("  chars: {}", stats.chars);
    println!("  words: {}", stats.words);
    println!("  postings: {}", stats.postings);
    println!("  abbr_keys: {}", stats.abbr_keys);
    println!("  bigrams: {}", stats.bigrams);
    println!("  s2t_phrases: {}", stats.s2t_phrases);
    println!("  t2s_phrases: {}", stats.t2s_phrases);
    println!("  emoji_keys: {}", stats.emoji_keys);
    println!("  latn_entries: {}", stats.latn_entries);
    Ok(())
}

fn source_spec_by_key(key: &str) -> Result<&'static SourceSpec, String> {
    SOURCES
        .iter()
        .find(|s| s.key == key)
        .ok_or_else(|| format!("unknown Chinese source key: {key}"))
}

fn dump_opencc_t2s_json(cache_dir: &Path) -> Result<(), String> {
    let ts_chars_path = cache_dir.join(source_spec_by_key("opencc_ts_chars")?.filename);
    let ts_phrases_path = cache_dir.join(source_spec_by_key("opencc_ts_phrases")?.filename);
    let tw_variants_path = cache_dir.join(source_spec_by_key("opencc_tw_variants")?.filename);
    let (mut ts_ch, mut ts_ph) = load_opencc_table(&ts_chars_path)?;
    let (ts_ph_ch, ts_ph_m) = load_opencc_table(&ts_phrases_path)?;
    ts_ch.extend(ts_ph_ch);
    ts_ph.extend(ts_ph_m);
    if tw_variants_path.is_file() {
        let (tw_ch, _) = load_opencc_table(&tw_variants_path)?;
        if tw_ch.get(&('痹' as u32)) == Some(&('痺' as u32)) {
            ts_ch.entry('痺' as u32).or_insert('痹' as u32);
        }
    }

    let chars_obj: serde_json::Map<String, Value> = ts_ch
        .into_iter()
        .map(|(k, v)| (k.to_string(), Value::from(v)))
        .collect();
    let phrases_obj: serde_json::Map<String, Value> = ts_ph
        .into_iter()
        .map(|(k, v)| (k, Value::from(v)))
        .collect();
    let out = serde_json::json!({
        "chars": Value::Object(chars_obj),
        "phrases": Value::Object(phrases_obj),
    });
    let stdout = std::io::stdout();
    let mut lock = std::io::BufWriter::new(stdout.lock());
    serde_json::to_writer(&mut lock, &out).map_err(|e| format!("dump-opencc-t2s write failed: {e}"))
}

fn dump_static_lexicon_json(cache_dir: &Path) -> Result<(), String> {
    let jieba_path = cache_dir.join(source_spec_by_key("jieba")?.filename);
    let cedict_path = cache_dir.join(source_spec_by_key("cedict")?.filename);
    let st_chars_path = cache_dir.join(source_spec_by_key("opencc_st_chars")?.filename);
    let st_phrases_path = cache_dir.join(source_spec_by_key("opencc_st_phrases")?.filename);
    let ts_chars_path = cache_dir.join(source_spec_by_key("opencc_ts_chars")?.filename);
    let ts_phrases_path = cache_dir.join(source_spec_by_key("opencc_ts_phrases")?.filename);
    let jp_variants_path = cache_dir.join(source_spec_by_key("opencc_jp_variants")?.filename);
    let thuocl_paths: Vec<PathBuf> = SOURCES
        .iter()
        .filter(|s| s.key.starts_with("thuocl_"))
        .map(|s| cache_dir.join(s.filename))
        .collect();
    for p in [
        &jieba_path,
        &cedict_path,
        &st_chars_path,
        &st_phrases_path,
        &ts_chars_path,
        &ts_phrases_path,
        &jp_variants_path,
    ]
    .into_iter()
    .chain(thuocl_paths.iter())
    {
        if !p.is_file() {
            return Err(format!(
                "Missing pinned dictionary cache file: {}",
                p.display()
            ));
        }
    }

    let jieba_freq = load_jieba(&jieba_path)?;
    let (cedict_words, _) = load_cedict(&cedict_path)?;
    let thuocl_freq = load_thuocl(&thuocl_paths)?;
    let (_, phrase_ov) = load_overrides(&repo_root().join("data/chinese/reading_overrides.tsv"))?;

    let (mut st_ch, _) = load_opencc_table(&st_chars_path)?;
    let (st_ph_ch, _) = load_opencc_table(&st_phrases_path)?;
    st_ch.extend(st_ph_ch);
    let (mut ts_ch, _) = load_opencc_table(&ts_chars_path)?;
    let (ts_ph_ch, _) = load_opencc_table(&ts_phrases_path)?;
    ts_ch.extend(ts_ph_ch);
    let (jp_ch, _) = load_opencc_table(&jp_variants_path)?;
    let mut jp_shinjitai: Vec<String> = strict_jp_shinjitai_chars(&jp_ch, &st_ch, &ts_ch)
        .into_iter()
        .filter_map(|cp| char::from_u32(cp).map(|c| c.to_string()))
        .collect();
    jp_shinjitai.sort();

    let mut cedict_keys: Vec<String> = cedict_words.into_keys().collect();
    cedict_keys.sort();
    let mut phrase_ov_keys: Vec<String> = phrase_ov.into_keys().collect();
    phrase_ov_keys.sort();

    let jieba_obj: serde_json::Map<String, Value> = jieba_freq
        .into_iter()
        .map(|(k, v)| (k, Value::from(v)))
        .collect();
    let thuocl_obj: serde_json::Map<String, Value> = thuocl_freq
        .into_iter()
        .map(|(k, v)| (k, Value::from(v)))
        .collect();
    let out = serde_json::json!({
        "jieba_path": jieba_path.to_string_lossy(),
        "jieba_freq": Value::Object(jieba_obj),
        "cedict_words": cedict_keys,
        "thuocl_freq": Value::Object(thuocl_obj),
        "phrase_overrides": phrase_ov_keys,
        "jp_shinjitai": jp_shinjitai,
    });
    let stdout = std::io::stdout();
    let mut lock = std::io::BufWriter::new(stdout.lock());
    serde_json::to_writer(&mut lock, &out)
        .map_err(|e| format!("dump-static-lexicon write failed: {e}"))
}

pub fn run_cli(args: &[String]) -> Result<(), String> {
    if let Some(sub @ ("dump-opencc-t2s" | "dump-static-lexicon")) =
        args.first().map(|s| s.as_str())
    {
        let mut cache_dir = default_home_cache();
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--cache" => {
                    i += 1;
                    cache_dir = expand_tilde(args.get(i).ok_or("--cache requires a path")?);
                }
                other => {
                    return Err(format!(
                        "unknown argument for chinese {sub}: {other}\nusage: sebtype-data chinese {sub} [--cache DIR]"
                    ));
                }
            }
            i += 1;
        }
        return match sub {
            "dump-opencc-t2s" => dump_opencc_t2s_json(&cache_dir),
            "dump-static-lexicon" => dump_static_lexicon_json(&cache_dir),
            _ => unreachable!(),
        };
    }

    let mut out_dir = repo_root().join("build/zh-dict");
    let mut cache_dir = default_home_cache();
    let mut corpus_counts: Option<PathBuf> = None;
    let mut extract_record: Option<PathBuf> = None;
    let mut max_words = 800_000usize;
    let mut max_bigrams = 2_000_000usize;
    let mut offline = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                out_dir = expand_tilde(args.get(i).ok_or("--out requires a path")?);
            }
            "--cache" => {
                i += 1;
                cache_dir = expand_tilde(args.get(i).ok_or("--cache requires a path")?);
            }
            "--corpus-counts" => {
                i += 1;
                corpus_counts = Some(expand_tilde(
                    args.get(i).ok_or("--corpus-counts requires a path")?,
                ));
            }
            "--extract-record" => {
                i += 1;
                extract_record = Some(expand_tilde(
                    args.get(i).ok_or("--extract-record requires a path")?,
                ));
            }
            "--max-words" => {
                i += 1;
                max_words = args
                    .get(i)
                    .ok_or("--max-words requires an int")?
                    .parse()
                    .map_err(|e| format!("invalid --max-words: {e}"))?;
            }
            "--max-bigrams" => {
                i += 1;
                max_bigrams = args
                    .get(i)
                    .ok_or("--max-bigrams requires an int")?
                    .parse()
                    .map_err(|e| format!("invalid --max-bigrams: {e}"))?;
            }
            "--offline" => offline = true,
            other => {
                return Err(format!(
                    "unknown argument for chinese: {other}\nusage: sebtype-data chinese [--out DIR] [--cache DIR] [--corpus-counts FILE] [--extract-record FILE] [--max-words N] [--max-bigrams N] [--offline]"
                ));
            }
        }
        i += 1;
    }

    build_chinese(&ZhBuildOptions {
        out_dir,
        cache_dir,
        corpus_counts,
        extract_record,
        max_words,
        max_bigrams,
        offline,
    })
}
