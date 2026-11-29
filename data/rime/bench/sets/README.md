# Chinese benchmark sets (#40)

Each line is `keys<TAB>expected`: what is typed and the text that should come first. 800 items per
set, drawn with seed 40 (the chat sets: `make-chat.py`, seed 622; the typo sets: `make-typos.py`, seed 46, from the even clauses; the odd ones are for tuning); the pinyin comes from pypinyin. None of this text is in any dictionary tested.

| Set | What is typed |
|---|---|
| `*-sent` | Han clauses of 2–12 characters in full pinyin (`tebieshihedaizhehaiziquwan` → 特别适合带着孩子去玩) |
| `*-abbr` | 2–4-character words as initials (`zd` → 知道), sampled by occurrence |
| `*-partial` | full pinyin except the last syllable's initial (`ranh` → 然后) |
| `typo-phone` | a `*-sent` clause of 2–8 characters with a phone typo (#46): touch slips on SebType's key grid, missing, extra and swapped letters in the shares measured on phones; 10 % have two (`woyoudianjibuzhle` → 我有点记不住了) |
| `typo-pc` | the same with a PC typo: ANSI neighbour keys, missing, extra and swapped letters in the desktop shares (`zheloidoujidiankaimena` → 这里都几点开门啊) |
| `words` | a common 2–4-character word alone in full pinyin, at least twice as frequent as any other word with that pinyin, where another of them is one character away (`liuhuang` → 硫磺, #482, `make-words.py`, seed 482); the reported words last |
| `split` | (#485, for `slips.sh`) a syllable ending in n that could end in ng, then ge, gai, gao, gou or gan (`jiangeshen`), 294 of them; expected is the commonest character of the first syllable the preedit shows (third column), which must be among the first 10 candidates |
| `spoken` | (#484, for `slips.sh`) 50 everyday spoken phrases written by hand: 24 verb–object words split by 个 (`jiangeshen` → 健个身), 8 whose reading depends on the text before (the model harness's copy in `android/test/chinese-lm/spoken/` has it), 18 others; the third column is the kind |

Sources:

- `chat-*`, and the chat items in `typo-*`: the test split of KdConv, crowd workers' dialogues about films, music and
  travel ([thu-coai/KdConv](https://github.com/thu-coai/KdConv) at `653db764`, Zhou et al. 2020,
  [Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0)), without the titles in 《》. Until #622 they were
  LCCC's, dropped because its authors allow research use only.
- `news-*`, and the news items in `typo-*`: the 250 newest articles of Chinese Wikinews, 2025 to May 2026, in the zh-cn variant
  ([zh.wikinews.org](https://zh.wikinews.org), [CC BY 2.5](https://creativecommons.org/licenses/by/2.5/)).
- `words`: wordfreq 3.2's large Chinese list ([rspeer/wordfreq](https://github.com/rspeer/wordfreq), data
  [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)), pinyin from pypinyin.
