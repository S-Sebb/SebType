"""Trains SebType's Japanese tokenizer: SentencePiece char model (~5,500 pieces), byte fallback,
and the 4 special tokens (<T>, <S>, <E>, <B>).

  tokenizer.py RUN_DIR       writes RUN_DIR/data/tokenizer.model

Guarantees single-token coverage for every Hiragana (ぁ-ゖ), Katakana (ァ-ヶ), ー, 々,
ASCII lowercase a-z, apostrophe, and hyphen so ja_lm.cpp can encode any canonical hiragana
or partial romaji input directly without byte fallback.
"""

import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import common
import sentencepiece as spm

SPECIAL = ["<T>", "<S>", "<E>", "<B>"]
GUARANTEED_CHARS = (
    "".join(chr(c) for c in range(0x3041, 0x3097))  # ぁ..ゖ
    + "".join(chr(c) for c in range(0x30A1, 0x30F7))  # ァ..ヶ
    + "ー々abcdefghijklmnopqrstuvwxyz'-"
)


def main(run):
    data = Path(run) / "data"
    rng = random.Random(565)
    sample = data / "tokenizer-sample.txt"
    with open(sample, "w", encoding="utf-8") as out:
        for name in common.SOURCES:
            f = data / "corpus" / f"{name}.txt"
            if not f.is_file():
                continue
            with open(f, encoding="utf-8") as fh:
                for line in fh:
                    if rng.random() < 0.04:
                        out.write(line)
        out.write((GUARANTEED_CHARS + "\n") * 1000)
    spm.SentencePieceTrainer.train(
        input=str(sample),
        model_prefix=str(data / "tokenizer"),
        model_type="char",
        vocab_size=5500,
        hard_vocab_limit=False,
        character_coverage=0.9998,
        byte_fallback=True,
        normalization_rule_name="identity",
        add_dummy_prefix=False,
        remove_extra_whitespaces=False,
        user_defined_symbols=SPECIAL,
        input_sentence_size=4_000_000,
        shuffle_input_sentence=True,
        num_threads=12,
    )
    sample.unlink()
    sp = spm.SentencePieceProcessor(model_file=str(data / "tokenizer.model"))
    missing = [ch for ch in GUARANTEED_CHARS if sp.piece_to_id(ch) == sp.unk_id()]
    if missing:
        raise RuntimeError(f"tokenizer missing guaranteed chars: {''.join(missing)}")
    print(f"tokenizer: {sp.get_piece_size()} pieces", flush=True)


if __name__ == "__main__":
    main(sys.argv[1])
