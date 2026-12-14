"""Turns the corpus into training tokens, with correction examples in the text.

  pack.py RUN_DIR SPLIT SEED       SPLIT: train or dev

Writes RUN_DIR/data/SPLIT.SEED.bin: uint16 token ids, the corpus files mixed by MIX (passes over each file; a
fraction samples its lines). Each pass draws its own correction examples. The same inputs give the same file.

A line of the corpus is cut, between words, into segments of at most CONTEXT_CHARS, the most the phone's model
reads before the cursor (engines/sebtype-lm/sebtype_lm.cpp); each segment starts with <s>, and the line ends
with </s>. So a word's context in training is what it is on the phone: <s>, then at most CONTEXT_CHARS of its
line.

A correction example sits in the text in front of a word: <T>, the letters typed for it, <S>, then the word as
it is written, as the phone scores a candidate: its own pieces, with a space in front. HINT (5 %) of the words
get one, wherever they stand (after a quote or a bracket too). The typed letters are lowercase:
- 40 %: the word itself, so a correctly typed word is kept;
- 35 %: a phone typo from the bank (noise.py), 15 %: a spelling mistake from it (a phone typo for a word too
  short for one), made on the spot for a word the bank lacks;
- 10 %: the first letters only, correct or not, so the model also completes words.
A contraction is typed without its apostrophe (APOSTROPHE_TYPED of the time with it): it isn't on the phone's
letter layer. TWO_WORDS of the examples span two words typed as one, the space missed or slipped onto a letter
above it ("couldbe", "ofvthe"), so the typed letters count against a two-word candidate as against one word.
The word after <S> is always the standard one (standard()): "I" for "i", "don't" for "dont" (the harness's
intended()), a capital at a sentence start, whatever the text around it does: the model learns to correct
them, not to keep them. Short forms people mean ("u", "pls") stay.
train.py doesn't train the model to predict the example's own tokens, only the words after <S>. On the phone,
SebType's loader writes the same example for each candidate and reads its probability.

Texting style (#266): TEXTING of the chat sources' lines are written as people text: sentences start in
lowercase, "I" is often written small, a final full stop goes, and common words take
their short forms ("u", "ur", "pls", "gonna"). Some leave out apostrophes too, but only in the letters they
type: their examples' letters have none, while the text keeps its own. The text is what the model learns to
predict, and with them left out there r4 read "so whats" as likely as "so what's" (5.03 and 5.07 nats), so
the contraction's share of the odds (engines/sebtype-lm) kept whats; a fine-tune on this put what's 3.9 nats
ahead (#561). The real messages in nus-sms show the model the true mix, apostrophes left out too; this
gives it texting contexts from the much larger chat it already has. TEXTING was chosen on the dev sets
(dev_sets.py's next-texts and text-typos); the optional arguments set it and scale the mix down for short
trials:

  pack.py RUN_DIR train NAME TEXTING SCALE
"""

import hashlib
import multiprocessing as mp
import random
import re
import shutil
import sys
from pathlib import Path

import numpy as np
import sentencepiece as spm

sys.path[:0] = [
    str(Path(__file__).resolve().parent),
    str(Path(__file__).resolve().parents[2] / "android/test/english"),
]
import make_sets
import noise

# Passes over each corpus file per training set. The chat sources count most, as the keyboard's text is
# closest to them; Wikipedia gives breadth. The recipe pilot r4 validated (#556) was PILOT_MIX with train.py's
# windows drawn by <s>, which gave a source of short segments more than its tokens' share. train.py now draws
# windows by token, so MIX is PILOT_MIX times each source's segments per token, measured on the pilot's corpus
# (wikipedia 51.0 tokens per segment, NUS 14.4), scaled to keep a pack's size: each source keeps the share of
# training pilot r4 had (wikipedia 60.3 %, SODA 30.9 %, NUS 0.10 %). test.py checks it on the run's corpus.
# NUS's 5.9 passes are as many reads of each message as the pilot's 2 passes drawn by <s>.
PILOT_MIX = {
    "wikipedia": 0.35,
    "simplewiki": 1.0,
    "wikinews": 3.0,
    "soda": 1.5,
    "oasst2": 4.0,
    "dolly": 3.0,
    "nus-sms": 2.0,
    "bst": 3.0,
    "topical-chat": 1.5,
    "tatoeba": 0.5,
}
MIX = {
    "wikipedia": 0.289,
    "simplewiki": 0.946,
    "wikinews": 2.674,
    "soda": 2.342,
    "oasst2": 4.936,
    "dolly": 4.212,
    "nus-sms": 5.871,
    "bst": 6.448,
    "topical-chat": 2.221,
    "tatoeba": 1.752,
}
HINT = 0.05
TWO_WORDS = 0.05
APOSTROPHE_TYPED = 0.15
CONTEXT_CHARS = 300
LONG_CONTEXT_CHARS = (
    1200  # ~256-300 BPE tokens, aligned with sebtype_lm.cpp active runtime window
)
LONG_CHUNK_MIN_CHARS = 500
LONG_MAX_EXAMPLES = 4  # max clean loader-shaped correction segments per long chunk
EN_TURN_PUNCT = frozenset(".!?,;:")
CHAT = {"soda", "bst", "topical-chat"}
# Bare forms that are words too but in chat and text messages almost always a contraction missing its
# apostrophe (topical-chat: cant 641, can't 3,605): there an example writes the contraction (#556).
CHAT_CONTRACTIONS = {"cant", "whats", "wont"}
TEXTING = 0.2
# Short forms. In a texting line, each replaces its words with a chance drawn for the line, up to 80 %.
SHORT = {
    "you": "u",
    "your": "ur",
    "you're": "ur",
    "are": "r",
    "please": "pls",
    "okay": "ok",
    "thanks": "thx",
    "text": "txt",  # the chat sources hardly write it, so typed alone it became text (#556)
    "tomorrow": "tmrw",
    "because": "cuz",
    "though": "tho",
    "going to": "gonna",
    "want to": "wanna",
    "got to": "gotta",
    "don't know": "dunno",
    "i don't know": "idk",
    "oh my god": "omg",
    "by the way": "btw",
    "to be honest": "tbh",
    "right now": "rn",
    "people": "ppl",
    "really": "rly",
    "about": "abt",
}
# "going to London" isn't "gonna London": the "to" short forms need a common verb after them.
VERB = r"(?= (?:be|go|get|have|do|see|make|take|know|say|come|try|eat|buy|call|tell|keep|give|find|think|look|help|leave|play|start|stop|talk|work|sleep|watch|wait|pay|use|meet|ask|send|put|need|let|cry|miss|lose|win|move|change|read|write|run|drive|stay|show|hang|check|kill|die|be)\b)"
SHORT_RE = re.compile(
    "|".join(
        rf"\b{re.escape(k)}\b" + (VERB if k.endswith(" to") else "")
        for k in sorted(SHORT, key=len, reverse=True)
    ),
    re.IGNORECASE,
)
OPENING = (
    "[\"'(\\[]"  # opening quotes and brackets (corpus.py makes curly quotes straight)
)
# A full stop that ends a sentence: not an ellipsis's, nor one after a single letter ("U.S.", "p.m.", "e.g.";
# a contraction's "didn't." does end one).
SENTENCE_END = r"(?:[!?]|(?<!\b(?<!')[A-Za-z])(?<!\.)\.(?!\.))"
# A quote's end with the lowercase word after it: '"What is it?" she asked' goes on the sentence, chat's too.
ATTRIBUTION = r"[.?!,][\"')\]]+\s*$"
SENTENCE_START = re.compile(r"(^|[.!?] +)([A-Z])(?=[a-z' ])")
SENTENCE_START_INSIDE = re.compile(r"([.!?] +)([A-Z])(?=[a-z' ])")
# A word an example can go in front of: after the line's start, a space, a quote or a bracket.
EXAMPLE_WORD = re.compile(
    r"(?:(?<=^)|(?<=[ \"'(\[]))[A-Za-z]+(?:'[A-Za-z]+)?(?![A-Za-z0-9])"
)
I_FORMS = {"i": "I", "i'm": "I'm", "i've": "I've", "i'll": "I'll", "i'd": "I'd"}
# Letters above the space bar: a space aimed at between two words that lands on one.
ABOVE_SPACE = "xcvbnm"

sp = bank = letter = None
T = S = NEWLINE = None
intended = real_word = None
commonest = {}


def init(run, typos=True):
    """Each worker's tokenizer, typo bank (TYPOS: RUN_DIR's, else an empty one) and dictionary."""
    global sp, bank, letter, T, S, NEWLINE, intended, real_word
    sp = spm.SentencePieceProcessor(model_file=str(Path(run) / "data/tokenizer.model"))
    T, S = sp.piece_to_id("<T>"), sp.piece_to_id("<S>")
    NEWLINE = sp.encode("\n")
    letter = {c: sp.piece_to_id(c) for c in "abcdefghijklmnopqrstuvwxyz'"}
    assert all(i != sp.unk_id() for i in letter.values())
    bank = {}
    for line in open(Path(run) / "data/typos.tsv") if typos else ():
        w, phone, spell = line.rstrip("\n").split("\t")
        bank[w] = (phone.split(",") if phone else [], spell.split(",") if spell else [])
    words = make_sets.dictionary()
    intended = make_sets.intended_of(words)
    # A word in any of its dictionary cases: "thomas" isn't "thoma's" (Thomas), nor "americans" "american's".
    real = {w.lower() for w, v in words.items() if not v[1]}
    real_word = lambda w: w in real
    # Each apostrophe word's commonest case in the dictionary: "o'clock" for "O'Clock" (a title's case).
    for w, (f, bad, *_) in sorted(words.items(), key=lambda x: x[1][0]):
        if "'" in w and not bad:
            commonest[w.lower()] = w


def typed_for(rng, word, prefix=True, bare=False):
    """The letters someone typed for WORD (BARE: never its apostrophe)."""
    w = word.lower()
    if (
        w not in bank
    ):  # a word too rare for the bank: its typos made now, kept for the next time
        bank[w] = noise.variants(w)[1:]
    # The bank lists txt among text's typos and abt among about's; someone typing a word's short form means it
    # (#556), so it is never a typo of the word.
    phone, spell = ([v for v in vs if v != SHORT.get(w)] for vs in bank[w])
    if "'" in w and (bare or rng.random() >= APOSTROPHE_TYPED):
        w = w.replace("'", "")
    r = rng.random()
    if r < 0.40 or not phone:
        return w
    if r < 0.75 or (r < 0.90 and not spell) or (r >= 0.90 and not prefix):
        return rng.choice(phone)
    if r < 0.90:
        return rng.choice(spell)
    full = rng.choice(phone) if rng.random() < 0.5 else w
    return full[: rng.randrange(1, len(full))] if len(full) >= 2 else full


def standard(word, sentence_start, chat=False):
    """WORD as the example's output: I and its forms capitalised, an apostrophe word with a capital after its
    apostrophe in the dictionary's commonest case, a bare contraction that is no word itself
    (or, in CHAT text, one of CHAT_CONTRACTIONS) with its apostrophe, and a lowercase word at a sentence start
    capitalised."""
    low = word.lower()
    if low in I_FORMS:
        return I_FORMS[low]
    if "'" in word and any(c.isupper() for c in word.split("'", 1)[1]):
        word = commonest.get(low, word)  # "O'Clock", "YOU'RE": the dictionary's case
    bare = not real_word(low) or (chat and low in CHAT_CONTRACTIONS)
    if "'" not in low and bare and intended(low) != low:
        w = intended(low)
        word = w[0].upper() + w[1:] if word[0].isupper() else w
    # At a sentence start a capital first letter, the rest as spelt, if all before any apostrophe is lowercase:
    # "D'Estaing" (the dictionary's d'Estaing), "Don't", but "iPhone" and "iPhone's" stay.
    if sentence_start and word.split("'", 1)[0].islower():
        word = word[0].upper() + word[1:]
    return word


class Texting:
    """How one person texts: each habit holds for a whole line."""

    def __init__(self, rng):
        self.rng = rng
        self.lower_starts = rng.random() < 0.8
        self.lower_i = rng.random() < 0.5
        self.drop_apostrophes = rng.random() < 0.5  # in the letters typed only
        self.drop_stop = rng.random() < 0.6
        self.short = rng.random() * 0.8
        self.tail = rng.choice((" lol", " haha", " :)")) if rng.random() < 0.05 else ""

    def text(self, s, line_start, line_end):
        """S, a piece of the line, as this person texts it."""
        if self.lower_starts:
            s = (SENTENCE_START if line_start else SENTENCE_START_INSIDE).sub(
                lambda m: m.group(1) + m.group(2).lower(), s
            )
        if self.lower_i:
            s = re.sub(r"\bI\b", "i", s)
        if line_end and self.drop_stop:
            s = re.sub(r"(?<=[A-Za-z])\.$", "", s)
        s = SHORT_RE.sub(
            lambda m: (
                SHORT[m.group().lower()]
                if self.rng.random() < self.short
                else m.group()
            ),
            s,
        )
        return s + self.tail if line_end else s

    def short_form(self, word):
        """WORD's short form if this person writes it so here, else None."""
        s = SHORT.get(word.lower())
        return s if s and " " not in word and self.rng.random() < self.short else None


def join_turns_en(turns):
    """Join consecutive English turns matching PR 1 runtime (sebtype_lm.cpp: '. ' if unpunctuated, ' ' otherwise)."""
    out = []
    for raw in turns:
        t = raw.strip()
        if not t:
            continue
        if out:
            sep = " " if out[-1][-1] in EN_TURN_PUNCT else ". "
            out.append(sep)
        out.append(t)
    return "".join(out)


def iter_long_chunks_en(
    turns,
    min_chars=LONG_CHUNK_MIN_CHARS,
    max_chars=LONG_CONTEXT_CHARS,
):
    """Stream consecutive English turns/paragraphs into contiguous long-context chunks (~150-400 BPE tokens)."""
    cur = []
    cur_len = 0
    for raw in turns:
        t = raw.strip()
        if not t:
            continue
        sep_len = 0 if not cur else (1 if cur[-1][-1] in EN_TURN_PUNCT else 2)
        if cur and cur_len + sep_len + len(t) > max_chars:
            joined = join_turns_en(cur)
            if len(joined) >= min_chars:
                yield joined
            cur = [t]
            cur_len = len(t)
        else:
            cur.append(t)
            cur_len += sep_len + len(t)
    if cur:
        joined = join_turns_en(cur)
        if len(joined) >= min_chars:
            yield joined


def pack_long_chunks_en(
    turns,
    min_chars=LONG_CHUNK_MIN_CHARS,
    max_chars=LONG_CONTEXT_CHARS,
):
    """Group consecutive English turns/paragraphs into contiguous 600-1600 char chunks (~150-400 BPE tokens)."""
    return list(iter_long_chunks_en(turns, min_chars=min_chars, max_chars=max_chars))


def segments(line, context_chars=CONTEXT_CHARS):
    """LINE cut between words into pieces of at most CONTEXT_CHARS."""
    out = []
    while len(line) > context_chars:
        cut = line.rfind(" ", 0, context_chars + 1)
        cut = cut if cut > 0 else context_chars
        out.append(line[:cut])
        line = line[cut:].lstrip(" ")
    return out + [line] if line else out


def tokens(text, first):
    """TEXT's token ids; with a space marker in front only if FIRST (the start of a segment), as there."""
    if first:
        return sp.encode(text)
    ids = sp.encode("\n" + text)
    assert ids[: len(NEWLINE)] == NEWLINE
    return ids[len(NEWLINE) :]


def examples(rng, seg):
    """The examples' spans in SEG: (start, end), the second word's start for two words else None."""
    words = list(EXAMPLE_WORD.finditer(seg))
    out, k = [], 0
    while k < len(words):
        m = words[k]
        if rng.random() < HINT:
            n = words[k + 1] if k + 1 < len(words) else None
            if (
                n
                and rng.random() < TWO_WORDS
                and seg[m.end() : n.start()] == " "
                and m.group().isalpha()
                and n.group().isalpha()
            ):
                out.append((m.start(), n.end(), n.start()))
                k += 2
                continue
            out.append((m.start(), m.end(), None))
        k += 1
    return out


def encode_line(rng, line, texting, chat=False, *, context_chars=CONTEXT_CHARS):
    """LINE's token ids, its correction examples in it; TEXTING: a Texting or None; CHAT: from a chat source
    or text messages."""
    out = []
    segs = segments(line, context_chars=context_chars)
    # Whether each segment starts a sentence: the line's first, or one cut after a sentence's end.
    starts = [True] + [
        bool(re.search(SENTENCE_END + r"[\"')\]]*$", s))
        and not (re.search(ATTRIBUTION, s) and segs[i + 1].lstrip()[:1].islower())
        for i, s in enumerate(segs[:-1])
    ]
    for si, seg in enumerate(segs):
        out.append(sp.bos_id())
        pos, first = 0, True
        for start, end, second in examples(rng, seg):
            before = seg[pos:start]
            # A sentence starts after a full stop or at a segment that starts one, an opening quote or bracket
            # between ('He stopped. "Don't'); after one mid-sentence a capital the source wrote stays
            # ('He said, "YOU'RE' is "You're" once standard() puts YOU'RE in the dictionary's case). Past the
            # line's start, only where the source wrote a capital or doesn't write them (chat): after "Inc."
            # the source's lowercase stays. A line's start is always capitalised, a line of code's too.
            opening_only = re.match(r"\s*" + OPENING + "*$", seg[:start])
            at_start = bool(
                re.search(
                    r"(?:" + SENTENCE_END + r"[\"')\]]*\s+|^\s*)" + OPENING + "*$",
                    seg[:start],
                )
            ) and (starts[si] or not opening_only)
            at_start &= (si == 0 and bool(opening_only)) or chat or seg[start].isupper()
            at_start &= not (
                re.search(ATTRIBUTION, seg[:start]) and seg[start].islower()
            )
            quoted = bool(re.search(OPENING + "$", seg[:start]))
            at_start |= quoted and seg[start].isupper()
            if before.endswith(
                " "
            ):  # the example's word brings its own space marker, as on the phone
                before = before[:-1]
            if before:
                if texting:
                    before = texting.text(before, si == 0 and pos == 0, False)
                out += tokens(before, first)
            words = (
                [seg[start:end]]
                if second is None
                else [seg[start : second - 1], seg[second:end]]
            )
            typed, written = [], []
            for i, w in enumerate(words):
                short = texting.short_form(w) if texting and second is None else None
                written.append(short or standard(w, at_start and i == 0, chat))
                typed.append(
                    typed_for(
                        rng,
                        short or written[-1],
                        prefix=second is None,
                        bare=bool(texting and texting.drop_apostrophes),
                    )
                )
            sep = "" if rng.random() < 0.7 else rng.choice(ABOVE_SPACE)
            out += [T] + [letter[c] for c in sep.join(typed) if c in letter] + [S]
            out += sp.encode(" ".join(written))
            pos, first = end, False
        rest = seg[pos:]
        if texting:
            rest = texting.text(rest, si == 0 and pos == 0, si == len(segs) - 1)
        if rest:
            out += tokens(rest, first)
    out.append(sp.eos_id())
    return out


def encode(part):
    """Token ids of the lines in the byte range PART = (path, start, end, seed, texting, keep): each line kept
    with chance KEEP (a fraction of a pass)."""
    path, start, end, seed, text_share, keep = part
    rng = random.Random(f"{Path(path).name}:{start}:{seed}")
    chat = Path(path).name.split(".")[0] in CHAT | {"nus-sms"}
    out = []
    with open(path, "rb") as f:
        f.seek(start)
        if start:
            f.readline()
        while f.tell() <= end:
            line = f.readline()
            if not line:
                break
            if keep < 1 and rng.random() >= keep:
                continue
            line = line.decode().rstrip("\n")
            texting = Texting(rng) if rng.random() < text_share else None
            out += encode_line(rng, line, texting, chat)
    return np.array(out, dtype=np.uint16)


def encode_line_long(
    rng, line, texting, chat=False, *, context_chars=LONG_CONTEXT_CHARS
):
    """Encode LINE for --long-context continual FT matching sebtype_lm.cpp's exact runtime format:

    1. Clean prose/dialogue segment: <s> clean_text </s> (ZERO <T>/<S> tags) so nextWords() and
       scoreInContext() train on clean runtime contexts.
    2. Clean loader-shaped correction segments:
       <s> [up to context_chars of CLEAN prior text, ZERO prior <T>/<S> tags] <T> hint <S> target </s>
       matching sebtype_lm.cpp's single-hint query format byte-for-byte.
    """
    out = []
    segs = segments(line, context_chars=context_chars)
    starts = [True] + [
        bool(re.search(SENTENCE_END + r"[\"')\]]*$", s))
        and not (re.search(ATTRIBUTION, s) and segs[i + 1].lstrip()[:1].islower())
        for i, s in enumerate(segs[:-1])
    ]
    for si, seg in enumerate(segs):
        # (a) Clean prose/dialogue segment (ZERO <T>/<S> tags)
        clean_seg = texting.text(seg, si == 0, si == len(segs) - 1) if texting else seg
        out.append(sp.bos_id())
        if clean_seg:
            out += tokens(clean_seg, True)
        out.append(sp.eos_id())

        # (b) Clean loader-shaped correction segments (ZERO prior <T>/<S> tags in prefix)
        exs = examples(rng, seg)
        if len(exs) > LONG_MAX_EXAMPLES:
            exs = sorted(rng.sample(exs, LONG_MAX_EXAMPLES))
        for start, end, second in exs:
            opening_only = re.match(r"\s*" + OPENING + "*$", seg[:start])
            at_start = bool(
                re.search(
                    r"(?:" + SENTENCE_END + r"[\"')\]]*\s+|^\s*)" + OPENING + "*$",
                    seg[:start],
                )
            ) and (starts[si] or not opening_only)
            at_start &= (si == 0 and bool(opening_only)) or chat or seg[start].isupper()
            at_start &= not (
                re.search(ATTRIBUTION, seg[:start]) and seg[start].islower()
            )
            quoted = bool(re.search(OPENING + "$", seg[:start]))
            at_start |= quoted and seg[start].isupper()

            prefix = seg[:start]
            prefix = prefix.removesuffix(" ")
            if prefix and texting:
                prefix = texting.text(prefix, si == 0, False)

            words = (
                [seg[start:end]]
                if second is None
                else [seg[start : second - 1], seg[second:end]]
            )
            typed, written = [], []
            for i, w in enumerate(words):
                short = texting.short_form(w) if texting and second is None else None
                written.append(short or standard(w, at_start and i == 0, chat))
                typed.append(
                    typed_for(
                        rng,
                        short or written[-1],
                        prefix=second is None,
                        bare=bool(texting and texting.drop_apostrophes),
                    )
                )
            sep = "" if rng.random() < 0.7 else rng.choice(ABOVE_SPACE)
            out.append(sp.bos_id())
            if prefix:
                out += tokens(prefix, True)
            out += [T] + [letter[c] for c in sep.join(typed) if c in letter] + [S]
            out += sp.encode(" ".join(written))
            out.append(sp.eos_id())
    return out


def encode_lines_batch(part):
    """Encode an in-memory batch of pre-grouped long-context lines in clean loader-aligned format."""
    lines, seed, text_share, chat, context_chars = part
    rng = random.Random(seed)
    out = []
    for line in lines:
        texting = Texting(rng) if rng.random() < text_share else None
        out += encode_line_long(rng, line, texting, chat, context_chars=context_chars)
    return np.array(out, dtype=np.uint16)


def _stream_prose_long_chunks(
    path,
    *,
    is_train,
    dev_hashes,
    leaks_eval,
    keep_prob=1.0,
    rng=None,
):
    """Stream a prose file into long-context chunks without block-boundary drops, with optional on-the-fly subsampling."""

    def iter_lines():
        with open(path, encoding="utf-8") as fh:
            for line in fh:
                s = line.rstrip("\n")
                if not s:
                    continue
                if is_train and (hash(s) in dev_hashes or leaks_eval(s)):
                    continue
                yield s

    chunks = []
    for ch in iter_long_chunks_en(iter_lines()):
        if keep_prob < 1.0 and rng is not None and rng.random() >= keep_prob:
            continue
        if is_train and leaks_eval(ch):
            continue
        chunks.append(ch)
    return chunks


def _stream_standalone_lines(
    path,
    *,
    is_train,
    dev_hashes,
    leaks_eval,
    keep_prob=1.0,
    rng=None,
    chunk_size=10000,
):
    """Stream standalone lines (e.g. nus-sms, tatoeba) with dev/eval scrubbing and bounded-memory batching."""
    kept = []
    with open(path, encoding="utf-8") as fh:
        eof = False
        while not eof:
            batch = []
            for _ in range(chunk_size):
                line = fh.readline()
                if not line:
                    eof = True
                    break
                s = line.rstrip("\n")
                if not s:
                    continue
                if is_train and (hash(s) in dev_hashes or leaks_eval(s)):
                    continue
                if keep_prob < 1.0 and rng is not None and rng.random() >= keep_prob:
                    continue
                batch.append(s)
            if batch:
                kept.extend(batch)
    return kept


def _long_context_parts(run, split, seed, text_share, scale):
    """Build contiguous multi-turn dialogue and multi-paragraph (<=1600 char) batches for --long-context FT.

    Strictly excludes *.dev.txt lines when split=='train', oasst1 prompts, excluded enwikinews titles,
    and scrubs every 5..8 word n-gram against ALL android/test/english/sets/*.tsv (including new ctx-* sets).
    Streams prose files in bounded blocks and uses index-based batching to avoid OOM on large corpora.
    """
    import gzip
    import json

    import corpus as corpus_mod

    run = Path(run)
    src = run / "data/src"
    corpus_dir = run / "data/corpus"
    eval_grams = corpus_mod.harness_ngrams()

    def leaks_eval(text):
        w = corpus_mod.WORDS.findall(text.lower())
        return any(
            " ".join(w[i : i + k]) in eval_grams
            for k in (5, 6, 7, 8)
            for i in range(len(w) - k + 1)
        )

    # Collect held-out dev lines so train split NEVER includes any *.dev.txt document or turn
    dev_hashes = set()
    if split == "train" and corpus_dir.is_dir():
        for df in sorted(corpus_dir.glob("*.dev.txt")):
            with open(df, encoding="utf-8") as fh:
                for line in fh:
                    s = line.rstrip("\n")
                    if s:
                        dev_hashes.add(hash(s))

    corpus_mod.EXCLUDE = eval_grams

    def docs_to_chunks(docs, is_train):
        out_chunks = []
        for doc in docs:
            if is_train and any(hash(s) in dev_hashes for s in doc):
                continue
            for ch in pack_long_chunks_en(doc):
                if not is_train or not leaks_eval(ch):
                    out_chunks.append(ch)
        return out_chunks

    ft_mix = {
        "soda": 2.0,
        "topical-chat": 3.0,
        "bst": 4.0,
        "oasst2": 4.0,
        "dolly": 3.0,
        "nus-sms": 4.0,
        "tatoeba": 2.0,
        "wikinews": 3.0,
        "simplewiki": 0.8,
        "wikipedia": 0.25,
    }

    by_source = {}
    if src.is_dir():
        # Reproduce exact oasst1 exclusions
        oasst1_path = src / "oasst1/2023-04-12_oasst_prompts.messages.jsonl.gz"
        excl_ids, excl_texts = set(), set()
        if oasst1_path.is_file():
            prompts = [json.loads(l) for l in gzip.open(oasst1_path, "rt")]
            excl_ids = {m["message_id"] for m in prompts}
            excl_texts = {m["text"].strip() for m in prompts}

        def split_docs(name, docs):
            rng_s = random.Random(name)
            dev_rate = corpus_mod.DEV_SHARE.get(name, 0.002)
            kept = []
            for doc in docs:
                is_dev = rng_s.random() < dev_rate
                if (split == "dev") == is_dev:
                    kept.append(doc)
            return kept

        if (src / "oasst2/2023-11-05_oasst2_all.messages.jsonl.gz").is_file():
            docs = corpus_mod.oasst(
                src / "oasst2/2023-11-05_oasst2_all.messages.jsonl.gz",
                excl_ids,
                excl_texts,
            )
            by_source["oasst2"] = docs_to_chunks(
                split_docs("oasst2", docs), split == "train"
            )
        if (src / "dolly/databricks-dolly-15k.jsonl").is_file():
            docs = corpus_mod.dolly(src / "dolly/databricks-dolly-15k.jsonl")
            by_source["dolly"] = docs_to_chunks(
                split_docs("dolly", docs), split == "train"
            )
        if (src / "bst/data").is_dir():
            docs = [
                d
                for f in sorted((src / "bst/data").glob("*.parquet"))
                for d in corpus_mod.bst(f)
            ]
            by_source["bst"] = docs_to_chunks(split_docs("bst", docs), split == "train")
        if (src / "topical-chat").is_dir():
            docs = corpus_mod.topical_chat(
                sorted((src / "topical-chat").glob("*.json"))
            )
            by_source["topical-chat"] = docs_to_chunks(
                split_docs("topical-chat", docs), split == "train"
            )
        if (src / "soda").is_dir():
            docs = [
                d
                for f in sorted((src / "soda").glob("*.parquet"))
                for d in corpus_mod.soda(f)
            ]
            by_source["soda"] = docs_to_chunks(
                split_docs("soda", docs), split == "train"
            )

    # Stream casual texting (nus-sms) and everyday short sentences (tatoeba) as standalone lines
    # with bounded-block reading and optional pre-subsampling so casual texting sets (text-typos,
    # next-texts) never regress during --long-context FT.
    pre_subsampled = set()
    for name in ("nus-sms", "tatoeba"):
        p = corpus_dir / (f"{name}.txt" if split == "train" else f"{name}.dev.txt")
        if not p.is_file() or p.stat().st_size == 0:
            continue
        target_passes = ft_mix.get(name, 1.0) * scale if split == "train" else 1.0
        if target_passes <= 0:
            continue
        if split == "train" and target_passes < 1.0:
            keep_prob = target_passes
            pre_subsampled.add(name)
            rng_sub = random.Random(f"standalone-subsample:{name}:{split}:{seed}")
        else:
            keep_prob = 1.0
            rng_sub = None
        by_source[name] = _stream_standalone_lines(
            p,
            is_train=(split == "train"),
            dev_hashes=dev_hashes,
            leaks_eval=leaks_eval,
            keep_prob=keep_prob,
            rng=rng_sub,
        )

    # Stream prose long-context chunks from corpus/*.txt with O(1) carry-over chunking and on-the-fly
    # subsampling when passes < 1.0 (avoids materializing all 14.4M wikipedia.txt chunks in RAM), while keeping
    # oasst1/wikinews/dev_hashes/eval-ngram exclusions intact and matching non-streaming chunk boundaries.
    for name in ("wikinews", "simplewiki", "wikipedia"):
        p = corpus_dir / (f"{name}.txt" if split == "train" else f"{name}.dev.txt")
        if not p.is_file() or p.stat().st_size == 0:
            continue
        target_passes = ft_mix.get(name, 1.0) * scale if split == "train" else 1.0
        if target_passes <= 0:
            continue
        if split == "train" and target_passes < 1.0:
            keep_prob = target_passes
            pre_subsampled.add(name)
            rng_sub = random.Random(f"prose-subsample:{name}:{split}:{seed}")
        else:
            keep_prob = 1.0
            rng_sub = None
        by_source[name] = _stream_prose_long_chunks(
            p,
            is_train=(split == "train"),
            dev_hashes=dev_hashes,
            leaks_eval=leaks_eval,
            keep_prob=keep_prob,
            rng=rng_sub,
        )

    rng = random.Random(f"long:{split}:{seed}")
    work_items = []
    for name, lines in by_source.items():
        if not lines:
            continue
        raw_passes = ft_mix.get(name, 1.0) * scale if split == "train" else 1.0
        passes = 1.0 if name in pre_subsampled else raw_passes
        share = text_share if split == "train" and name in CHAT else 0.0
        chat = name in CHAT | {"nus-sms"}
        print(
            f"[long-context] {name}: {len(lines)} chunks, {raw_passes:.2f} passes"
            + (" (pre-subsampled)" if name in pre_subsampled else ""),
            flush=True,
        )
        whole, frac = int(passes), passes - int(passes)
        for p_idx in range(whole + (frac > 0)):
            if p_idx < whole:
                idxs = list(range(len(lines)))
                rng.shuffle(idxs)
            else:
                idxs = rng.sample(range(len(lines)), round(len(lines) * frac))
            for i in range(0, len(idxs), 4000):
                work_items.append(
                    (
                        name,
                        idxs[i : i + 4000],
                        f"{name}:{seed}.{p_idx}:{i}",
                        share,
                        chat,
                    )
                )
    rng.shuffle(work_items)

    def gen_parts():
        for name, idxs, key, share, chat in work_items:
            src_lines = by_source[name]
            yield (
                [src_lines[j] for j in idxs],
                key,
                share,
                chat,
                LONG_CONTEXT_CHARS,
            )

    return len(work_items), gen_parts()


def resolve_pack_output(
    run,
    name,
    *,
    long_context,
    out_dir=None,
    overwrite=False,
):
    """Resolve output directory and guard against overwriting existing shards in --long-context mode."""
    run = Path(run)
    target_dir = (
        Path(out_dir)
        if out_dir is not None
        else (run / "data-long" if long_context else run / "data")
    )
    target_dir.mkdir(parents=True, exist_ok=True)
    out_path = target_dir / f"{name}.bin"
    if long_context and not overwrite and out_path.exists():
        raise FileExistsError(
            f"Refusing to overwrite existing {out_path} in --long-context mode "
            f"(pass --overwrite or a different --out-dir)"
        )
    base_data = (run / "data").resolve()
    if target_dir.resolve() != base_data:
        src_tok = run / "data" / "tokenizer.model"
        dst_tok = target_dir / "tokenizer.model"
        if src_tok.is_file():
            if dst_tok.exists():
                if (
                    hashlib.sha256(dst_tok.read_bytes()).hexdigest()
                    != hashlib.sha256(src_tok.read_bytes()).hexdigest()
                ):
                    raise ValueError(
                        f"Tokenizer mismatch between {src_tok} and existing {dst_tok}"
                    )
            else:
                shutil.copy2(src_tok, dst_tok)
    return out_path


def main(run, split, seed, *args):
    long_context = False
    overwrite = False
    out_dir_arg = None
    pos = []
    i = 0
    while i < len(args):
        a = args[i]
        if a in ("--long-context", "--continual-ft"):
            long_context = True
        elif a == "--overwrite":
            overwrite = True
        elif a == "--out-dir":
            if i + 1 >= len(args):
                raise ValueError("--out-dir requires a path")
            out_dir_arg = Path(args[i + 1])
            i += 1
        elif a.startswith("--out-dir="):
            out_dir_arg = Path(a.split("=", 1)[1])
        else:
            pos.append(a)
        i += 1
    text_share = float(pos[0]) if len(pos) >= 1 else TEXTING
    scale = float(pos[1]) if len(pos) >= 2 else 1.0
    out = resolve_pack_output(
        run,
        f"{split}.{seed}",
        long_context=long_context,
        out_dir=out_dir_arg,
        overwrite=overwrite,
    )
    total = 0
    if long_context:
        n_parts, parts_iter = _long_context_parts(run, split, seed, text_share, scale)
        ctx = mp.get_context("spawn")
        with (
            ctx.Pool(8, initializer=init, initargs=(run,)) as pool,
            open(out, "wb") as f,
        ):
            for k, ids in enumerate(
                pool.imap(encode_lines_batch, parts_iter, chunksize=1)
            ):
                ids.tofile(f)
                total += len(ids)
                print(
                    f"PROGRESS {k + 1}/{n_parts} {total / 1e9:.2f}B tokens",
                    flush=True,
                )
        print(f"{out.name}: {total:,} tokens")
        return

    corpus = Path(run) / "data/corpus"
    rng = random.Random(f"{split}:{seed}")
    parts = []
    size = 64 << 20
    for name, passes in MIX.items():
        path = corpus / (f"{name}.txt" if split == "train" else f"{name}.dev.txt")
        passes = passes * scale if split == "train" else 1
        share = text_share if split == "train" and name in CHAT else 0.0
        chunks = [
            (str(path), s, min(s + size, path.stat().st_size))
            for s in range(0, path.stat().st_size, size)
        ]
        whole, frac = int(passes), passes - int(passes)
        for p in range(whole + (frac > 0)):
            parts += [
                c + (f"{seed}.{p}", share, 1.0 if p < whole else frac) for c in chunks
            ]
    rng.shuffle(parts)
    with mp.Pool(16, initializer=init, initargs=(run,)) as pool, open(out, "wb") as f:
        for k, ids in enumerate(
            pool.imap(encode, parts)
        ):  # in order: the same file every time
            ids.tofile(f)
            total += len(ids)
            print(
                f"PROGRESS {k + 1}/{len(parts)} {total / 1e9:.2f}B tokens", flush=True
            )
    print(f"{out.name}: {total:,} tokens")


if __name__ == "__main__":
    main(*sys.argv[1:])
