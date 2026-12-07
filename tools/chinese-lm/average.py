"""Average multiple Hugging Face safetensors checkpoints of the same run (cosine-tail SWA).

  average.py OUT_DIR CKPT_DIR...

Copies tokenizer/config metadata from the last CKPT_DIR and writes the unweighted float32 mean of all
model.safetensors tensors (cast back to their original dtype) into OUT_DIR/model.safetensors.
"""

import shutil
import sys
from pathlib import Path


def average_checkpoints(out_dir, ckpt_dirs):
    from safetensors.torch import load_file, save_file

    out = Path(out_dir)
    dirs = [Path(d) for d in ckpt_dirs]
    if len(dirs) < 2:
        raise ValueError("need at least two checkpoint directories to average")
    out.mkdir(parents=True, exist_ok=True)
    last = dirs[-1]
    for name in (
        "config.json",
        "generation_config.json",
        "tokenizer.model",
        "tokenizer.json",
    ):
        src = last / name
        if src.exists():
            shutil.copy2(src, out / name)
    states = [load_file(str(d / "model.safetensors")) for d in dirs]
    ref_keys = set(states[0])
    for d, st in zip(dirs[1:], states[1:]):
        if set(st) != ref_keys:
            raise ValueError(f"tensor key mismatch in {d}")
        for k, ref in states[0].items():
            if st[k].shape != ref.shape:
                raise ValueError(
                    f"tensor shape mismatch for {k} in {d}: {st[k].shape} vs {ref.shape}"
                )
    avg = {}
    for k, ref in states[0].items():
        mean = sum(s[k].float() for s in states) / len(states)
        avg[k] = mean.to(ref.dtype)
    save_file(avg, str(out / "model.safetensors"))
    return len(avg)


def main(argv=None):
    args = sys.argv[1:] if argv is None else argv
    if len(args) < 3:
        print("usage: average.py OUT_DIR CKPT_DIR CKPT_DIR...", file=sys.stderr)
        return 2
    n = average_checkpoints(args[0], args[1:])
    print(f"averaged {len(args) - 1} checkpoints ({n} tensors) -> {args[0]}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
