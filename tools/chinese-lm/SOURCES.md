# Training data for SebType's Chinese model

Openly licensed text only. None of it is the user's words, userdb or other personal data. Every source was
downloaded at the revision below, and its licence was checked there (`fetch.sh` pins the revisions). The
share is of the training characters (`pack.py`'s SHARE; Wikipedia and Wikinews make up the rest).

| Source | What the corpus takes | Share | Licence | Revision |
|---|---|---|---|---|
| [Chinese Wikipedia](https://huggingface.co/datasets/wikimedia/wikipedia) (dump of 2023-11-01, `20231101.zh`) | article paragraphs, in simplified characters | the base | CC BY-SA (3.0 on the dataset card; Wikipedia's text is CC BY-SA 4.0 and GFDL), by Wikipedia's contributors | `b04c8d1c` |
| [Chinese Wikinews](https://dumps.wikimedia.org/zhwikinews/20261101/) (dump of 2026-11-01) | published articles' lead text, without the 600 newest (the harness's test and dev articles) | the base | CC BY 2.5, by Wikinews's contributors | `zhwikinews-20261101-pages-articles.xml.bz2` |
| [AliMeeting](https://www.openslr.org/119/) (OpenSLR 119, Yu et al. 2022) and [AISHELL-4](https://www.openslr.org/111/) (OpenSLR 111, Fu et al. 2021) | the transcripts (TextGrids) of real, unscripted meetings, a turn per line, without AISHELL-4's `<sil>`, `<%>` and `&` marks; no audio is kept | 8 % | CC BY-SA 4.0, by Alibaba DAMO Academy and AISHELL | `Train_Ali_near`, `Eval_Ali`; `train_L`, `train_M`, `train_S`, `test` |
| [HundredCV-Chat](https://huggingface.co/datasets/Jax-dan/HundredCV-Chat) | generated (DeepSeek-V3) chats, without the speaker labels and the turns that open with a persona's name | 4 % | Apache-2.0 | `cece0fa1` |
| [Tatoeba](https://tatoeba.org/) (Mandarin sentences, export of 2026-11-24) | short everyday sentences, in simplified characters | 1.5 % | CC BY 2.0 FR, by Tatoeba's contributors | `cmn_sentences_detailed.tsv.bz2`, kept in the cache (Tatoeba keeps no old exports) |
| [KdConv](https://github.com/thu-coai/KdConv) (Zhou et al. 2020) | the short turns of its film, music and travel dialogues: no knowledge-card text, digits, addresses or phone numbers, at most 40 characters | 1 % | Apache-2.0 | `653db764` |
| [OpenAssistant oasst2](https://huggingface.co/datasets/OpenAssistant/oasst2) (2023-11-05, all messages) | Chinese messages: the users', and the assistant's paragraphs that aren't list items or AI-isms (作为AI, 以下是) | 0.5 % | Apache-2.0 | `179dd21f` |
| [Chinese Wikisource](https://dumps.wikimedia.org/zhwikisource/20261101/), [Wikiquote](https://dumps.wikimedia.org/zhwikiquote/20261101/), [Wikibooks](https://dumps.wikimedia.org/zhwikibooks/20261101/) and [Wikivoyage](https://dumps.wikimedia.org/zhwikivoyage/20261101/) | Vernacular paragraphs from the main namespace, converted to simplified characters | 4 / 0.5 / 0.5 / 0.25 % | CC BY-SA 4.0, by each project's contributors | 2026-11-01 article dumps, with SHA-1s in `fetch.sh` |
| Synthetic colloquial Chinese (r13) | Short simplified Chinese with THUOCL idioms, 一…就…, 越…越…, split verbs and transit/location phrases | 1.2 % | Apache-2.0 generator and model weights, MIT idiom seeds | [Qwen4-35B-A3B-FP8](https://huggingface.co/Qwen/Qwen4-35B-A3B-FP8/tree/4d35041fcd017a5608bd83bb65388757919d029c), [THUOCL 成语](https://github.com/thunlp/THUOCL/blob/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_chengyu.txt) |

LCCC (r2's chat source) is gone since #557: its authors' terms are research-only (CDial-GPT's README:
仅限科研用途), whatever the MIT tag on its Hugging Face copy says, and it is scraped social-media text with no
personal-data filtering. The shipped model is r13, trained without it (#557, #620, #638,
docs/experiments/2026-11-16-chinese-lm.md). CrossWOZ (templates), Common Voice's
sentences (too few), Johnson8187's dialogues (film subtitles under an MIT tag) and NaturalConv (no clear
licence) were looked at and left out (#557). Chinese Wiktionary (CC BY-SA 4.0: its headwords of 2 to 8
characters read in Mandarin and their example sentences, 0.9M characters) was trained in (r9) and left out
again: r8 with it scored 2 points lower on the dev sets' mean first, most on the news sets, and gained only 1.2
on the slips.

Each chat source was kept for what it adds to the chat dev sets: a pilot (1B tokens) without it against one
with every source, two seeds of which differ by up to 4 points on a set. Without the meetings the chat sets
lost 4.6 points on average, without HundredCV 4.5, Tatoeba 1.3, oasst2 1.6 (most on typos and slips), and
without KdConv 0.2, as often up as down. A pilot reading Wikinews 10 times per pack rather than 3 gained 2.5 to
3 points on the news sets. A full run with both changes (no KdConv, Wikinews 10) then scored 2 points lower on
the dev sets than the full run with this table's mix, and no better on news, so the mix stayed (#557): at this
size, a pilot's single points are noise.

Tools whose data shapes the training text, not part of it: [OpenCC](https://github.com/BYVoid/OpenCC)'s
traditional-to-simplified tables (Apache-2.0, through opencc-python-reimplemented), [pypinyin](https://github.com/mozillazg/python-pinyin)
(MIT) for the pinyin, corrected by the readings of [白霜](https://github.com/gaboolic/rime-frost)'s dictionary
(GPL-3.0; the words whose reading differs, pinned in `tools/chinese-lm/fetch.sh` for training-data alignment), and
[jieba](https://github.com/fxsjy/jieba) (MIT) for word boundaries.

**The harness's test and dev sets stay out** (`common.py`'s split(), `corpus.py`):

- whole documents are held out, by a hash of their id: a meeting, a dialogue, a message tree, a sentence or a
  Wikipedia article; the test documents aren't read, the dev documents only for the dev loss and dev sets;
- the 600 newest Wikinews articles (`android/test/chinese-lm/sets/wikinews-articles.tsv` and the dev sets'
  400) are left out by page id;
- a line is written once over all sources, and a training line that a test or dev document also holds is
  dropped;
- any training line that shares 10 characters in a row with a test or dev item (its context and target) is
  dropped, and so is a line holding a whole item of 6 to 9 characters. `overlap.py` checks the corpus again
  and fails on any.

`generate_colloquial.py` runs Qwen locally on a GPU. Its only inputs are the pinned weights, the MIT-licensed
THUOCL word list (copyright 2018 THUNLP), and the general patterns and topics in the script. The generator
uses the first 2,500 distinct four-character idioms in listed order, splits target counts by `CATEGORY_WEIGHTS`,
and filters its output for Chinese text, the requested pattern or seed, and duplicates. The raw TSV goes through
the same normalization, deduplication and overlap filter as the rest of the training corpus. The benchmark files
are accessed only by the corpus builder and overlap check. The synthetic source contributes only to training.

r13 (#638) replaces r12's Qwen2.5-7B synthetic text with a fresh 3-shard generation (`100,000` raw target,
shorter 6–18 character utterances) from pinned `Qwen/Qwen4-35B-A3B-FP8`
(`4d35041fcd017a5608bd83bb65388757919d029c`, Apache-2.0) — chosen after a same-prompt 150-prompt pilot against
`Qwen2.5-7B-Instruct` showed higher valid-line yield (`84.12 %` vs `63.16 %` of raw lines) and lower cross-prompt
duplication (`0.14 %` vs `0.81 %`). It spans five categories (`CATEGORY_WEIGHTS`: 22.5 % each for `idiom`,
`yi-jiu`, `yue-yue`, and `split-verb`, preserving r12's ~22k lines per slip-relevant category, plus 10 % additive
`transit-location` for everyday location/commute phrasing without any `reported.tsv` or `core_test.cpp` target
seeds), merged with a 20-line prefix-6 cap and deterministic deduplication (`97,680` merged lines, mean `16.39`
characters, zero prefix-cap drops). After corpus normalization and overlap filtering, it keeps `97,675` unique
training lines and `1,600,655` characters before packing. Four passes per pack give a `1.2 %` character share.
All training corpus text is openly licensed with zero GPL text (`common.py readings` continues to use 白霜's
GPL-3.0 dictionary as a build-time tool for `11,511` pypinyin reading overrides aligned with the legacy Rime
dictionary; runtime now uses SebType's native `PinyinEngine` with `data/chinese/zh.dict`). The final `overlap.py`
check found zero matches across `10,563` held-out items (verified under both the training venv and Python 3.14
`forkserver`).

**The model's licence** is CC BY-SA 4.0, following docs/plans/android-own-keyboard.md's Decisions 6 for the
English model, because part of the data (Wikipedia, the meetings) is share-alike. NOTICE credits every source
above. The scripts in this folder stay Apache-2.0.
