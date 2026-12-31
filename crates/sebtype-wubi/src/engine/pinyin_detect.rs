//! Canonical Mandarin syllable detector used to distinguish Pinyin fallback / 混输
//! queries from pure Wubi 86 root codes and `'z'` wildcard patterns.

/// Sorted canonical Mandarin syllables (`lv`/`lve`/`nv`/`nve` use `v` = ü; non-standard
/// `j/q/x/y` + `v` aliases are excluded so Wubi codes like `tuxv` aren't misread as Pinyin).
pub(super) const PINYIN_SYLLABLES: &[&str] = &[
    "a", "ai", "an", "ang", "ao", "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng", "bi",
    "bian", "biao", "bie", "bin", "bing", "bo", "bu", "ca", "cai", "can", "cang", "cao", "ce",
    "cen", "ceng", "cha", "chai", "chan", "chang", "chao", "che", "chen", "cheng", "chi", "chong",
    "chou", "chu", "chua", "chuai", "chuan", "chuang", "chui", "chun", "chuo", "ci", "cong", "cou",
    "cu", "cuan", "cui", "cun", "cuo", "da", "dai", "dan", "dang", "dao", "de", "dei", "den",
    "deng", "di", "dia", "dian", "diao", "die", "ding", "diu", "dong", "dou", "du", "duan", "dui",
    "dun", "duo", "e", "ei", "en", "eng", "er", "fa", "fan", "fang", "fei", "fen", "feng", "fiao",
    "fo", "fou", "fu", "ga", "gai", "gan", "gang", "gao", "ge", "gei", "gen", "geng", "gong",
    "gou", "gu", "gua", "guai", "guan", "guang", "gui", "gun", "guo", "ha", "hai", "han", "hang",
    "hao", "he", "hei", "hen", "heng", "hong", "hou", "hu", "hua", "huai", "huan", "huang", "hui",
    "hun", "huo", "ji", "jia", "jian", "jiang", "jiao", "jie", "jin", "jing", "jiong", "jiu", "ju",
    "juan", "jue", "jun", "ka", "kai", "kan", "kang", "kao", "ke", "kei", "ken", "keng", "kong",
    "kou", "ku", "kua", "kuai", "kuan", "kuang", "kui", "kun", "kuo", "la", "lai", "lan", "lang",
    "lao", "le", "lei", "leng", "li", "lia", "lian", "liang", "liao", "lie", "lin", "ling", "liu",
    "lo", "long", "lou", "lu", "luan", "lue", "lun", "luo", "lv", "lve", "ma", "mai", "man",
    "mang", "mao", "me", "mei", "men", "meng", "mi", "mian", "miao", "mie", "min", "ming", "miu",
    "mo", "mou", "mu", "na", "nai", "nan", "nang", "nao", "ne", "nei", "nen", "neng", "ni", "nian",
    "niang", "niao", "nie", "nin", "ning", "niu", "nong", "nou", "nu", "nuan", "nue", "nun", "nuo",
    "nv", "nve", "o", "ou", "pa", "pai", "pan", "pang", "pao", "pei", "pen", "peng", "pi", "pian",
    "piao", "pie", "pin", "ping", "po", "pou", "pu", "qi", "qia", "qian", "qiang", "qiao", "qie",
    "qin", "qing", "qiong", "qiu", "qu", "quan", "que", "qun", "ran", "rang", "rao", "re", "ren",
    "reng", "ri", "rong", "rou", "ru", "rua", "ruan", "rui", "run", "ruo", "sa", "sai", "san",
    "sang", "sao", "se", "sen", "seng", "sha", "shai", "shan", "shang", "shao", "she", "shei",
    "shen", "sheng", "shi", "shou", "shu", "shua", "shuai", "shuan", "shuang", "shui", "shun",
    "shuo", "si", "song", "sou", "su", "suan", "sui", "sun", "suo", "ta", "tai", "tan", "tang",
    "tao", "te", "tei", "teng", "ti", "tian", "tiao", "tie", "ting", "tong", "tou", "tu", "tuan",
    "tui", "tun", "tuo", "wa", "wai", "wan", "wang", "wei", "wen", "weng", "wo", "wu", "xi", "xia",
    "xian", "xiang", "xiao", "xie", "xin", "xing", "xiong", "xiu", "xu", "xuan", "xue", "xun",
    "ya", "yan", "yang", "yao", "ye", "yi", "yin", "ying", "yo", "yong", "you", "yu", "yuan",
    "yue", "yun", "za", "zai", "zan", "zang", "zao", "ze", "zei", "zen", "zeng", "zha", "zhai",
    "zhan", "zhang", "zhao", "zhe", "zhei", "zhen", "zheng", "zhi", "zhong", "zhou", "zhu", "zhua",
    "zhuai", "zhuan", "zhuang", "zhui", "zhun", "zhuo", "zi", "zong", "zou", "zu", "zuan", "zui",
    "zun", "zuo",
];

fn is_pinyin_syllable(s: &str) -> bool {
    PINYIN_SYLLABLES.binary_search(&s).is_ok()
}

fn has_syllable_with_prefix(pfx: &str) -> bool {
    if pfx.is_empty() {
        return false;
    }
    let idx = PINYIN_SYLLABLES.partition_point(|&syl| syl < pfx);
    PINYIN_SYLLABLES
        .get(idx)
        .is_some_and(|syl| syl.starts_with(pfx))
}

fn is_bare_vowel_syllable(s: &str) -> bool {
    matches!(s, "a" | "e" | "o")
}

fn is_vowel_initial(s: &str) -> bool {
    matches!(s.as_bytes().first(), Some(b'a' | b'e' | b'o'))
}

fn match_pinyin(s: &str, allow_trailing_prefix: bool) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut chunks = s.split('\'').peekable();
    while let Some(chunk) = chunks.next() {
        let last_chunk = chunks.peek().is_none();
        if chunk.is_empty() {
            return last_chunk && allow_trailing_prefix;
        }
        let n = chunk.len();
        let mut dp_normal = vec![false; n + 1];
        let mut dp_bare = vec![false; n + 1];
        dp_normal[0] = true;
        for i in 0..n {
            if !dp_normal[i] && !dp_bare[i] {
                continue;
            }
            for j in (i + 1)..=n.min(i + 6) {
                let sub = &chunk[i..j];
                if !is_pinyin_syllable(sub) {
                    continue;
                }
                // Without an apostrophe separator, disallow bare-vowel (`a`/`e`/`o`)
                // transitioning into any vowel-initial syllable (`aao`, `eao`, `oai`, `eai`, etc.).
                if is_vowel_initial(sub) && !dp_normal[i] {
                    continue;
                }
                if is_bare_vowel_syllable(sub) {
                    dp_bare[j] = true;
                } else {
                    dp_normal[j] = true;
                }
            }
        }
        if dp_normal[n] || dp_bare[n] {
            continue;
        }
        if !last_chunk || !allow_trailing_prefix {
            return false;
        }
        let prefix_ok = (0..n).any(|i| {
            if !dp_normal[i] && !dp_bare[i] {
                return false;
            }
            let tail = &chunk[i..];
            tail.len() <= 6
                && !(is_vowel_initial(tail) && !dp_normal[i])
                && has_syllable_with_prefix(tail)
        });
        if !prefix_ok {
            return false;
        }
    }
    true
}

/// Returns `true` if `s` is a single canonical Mandarin Pinyin syllable of length >= 2
/// (used to decide whether 4th-key unique Wubi auto-commit should defer for Pinyin 混输).
pub(super) fn is_single_pinyin_syllable(s: &str) -> bool {
    s.len() >= 2 && is_pinyin_syllable(s)
}

pub(super) fn is_exact_pinyin(s: &str) -> bool {
    s.len() >= 2 && match_pinyin(s, false)
}

pub(super) fn is_plausible_pinyin_prefix(s: &str) -> bool {
    s.len() >= 2 && match_pinyin(s, true)
}

pub(super) fn is_leading_z_pinyin(s: &str) -> bool {
    if s.len() < 2 || !s.starts_with('z') {
        return false;
    }
    if s.len() <= 3 && !s.contains('\'') {
        is_exact_pinyin(s)
    } else {
        is_plausible_pinyin_prefix(s)
    }
}

pub(super) fn is_z_prefixed_pinyin(s: &str) -> bool {
    if s.len() < 3 || !s.starts_with('z') || is_leading_z_pinyin(s) {
        return false;
    }
    if s.len() <= 3 && !s.contains('\'') {
        is_exact_pinyin(&s[1..])
    } else {
        !is_plausible_pinyin_prefix(s) && is_plausible_pinyin_prefix(&s[1..])
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_exact_pinyin, is_leading_z_pinyin, is_plausible_pinyin_prefix,
        is_single_pinyin_syllable, is_z_prefixed_pinyin, PINYIN_SYLLABLES,
    };

    #[test]
    fn pinyin_syllables_table_is_sorted() {
        for w in PINYIN_SYLLABLES.windows(2) {
            assert!(w[0] < w[1], "unsorted syllables: {} >= {}", w[0], w[1]);
        }
    }

    #[test]
    fn single_syllable_and_accidental_split_detection() {
        // Canonical single 4-letter Pinyin syllables defer auto-commit.
        for s in [
            "geng", "rang", "sang", "deng", "yong", "tong", "qing", "wang",
        ] {
            assert!(
                is_single_pinyin_syllable(s),
                "expected single syllable: {s}"
            );
        }
        // Accidental multi-syllable or `v`-as-`ü` Wubi codes do NOT qualify as single syllables.
        for s in [
            "tayi", "wage", "futa", "pudu", "tuxv", "yocu", "pena", "rede",
        ] {
            assert!(
                !is_single_pinyin_syllable(s),
                "unexpected single syllable: {s}"
            );
        }

        // Non-Mandarin j/q/x/y + v aliases are rejected, while standard lv/nv stay valid.
        for s in ["tuxv", "jv", "xv", "qv", "yv", "jvan", "xvan"] {
            assert!(!is_exact_pinyin(s), "unexpected exact pinyin: {s}");
            assert!(!is_plausible_pinyin_prefix(s), "unexpected prefix: {s}");
        }
        for s in ["lv", "lve", "nv", "nve", "lvse", "nvren"] {
            assert!(is_exact_pinyin(s), "expected valid lv/nv pinyin: {s}");
        }

        // Bare-vowel accidental transitions disallowed unless separated by `'`.
        for s in ["aao", "eao", "oai", "eai", "aa", "ee", "oo", "aan", "eeng"] {
            assert!(!is_exact_pinyin(s), "bare vowel transition exact: {s}");
            assert!(
                !is_plausible_pinyin_prefix(s),
                "bare vowel transition prefix: {s}"
            );
        }
        for s in ["a'ao", "e'ao", "o'ai", "e'ai", "ayi", "daai", "tiananmen"] {
            assert!(is_exact_pinyin(s), "expected valid pinyin: {s}");
        }

        // Intentional Pinyin fallback and z-prefix queries stay intact.
        for s in ["zhongguo", "nihao", "zhao", "zuo", "xi'an"] {
            assert!(is_exact_pinyin(s), "expected exact pinyin: {s}");
        }
        for s in ["zhao", "zhong", "zhongguo", "zhon", "zang", "zeng"] {
            assert!(is_leading_z_pinyin(s), "expected leading z pinyin: {s}");
        }
        for s in ["znihao", "zfa", "zxi'an", "zxi'"] {
            assert!(is_z_prefixed_pinyin(s), "expected z-prefixed pinyin: {s}");
        }
        assert!(!is_z_prefixed_pinyin("zfi'"));
        // 2-3 char Wubi `z` wildcards must not be hijacked by greedy trailing-prefix matching.
        for s in ["zh", "zzh", "zab", "zaf"] {
            assert!(
                !is_leading_z_pinyin(s),
                "wildcard hijacked as leading z: {s}"
            );
            assert!(
                !is_z_prefixed_pinyin(s),
                "wildcard hijacked as z-prefixed: {s}"
            );
        }
    }
}
