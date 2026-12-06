#!/usr/bin/env bash
# Sets up the Japanese LM Python environment and fetches all openly licensed Japanese corpus
# sources (SOURCES.md) into the shared cache and symlinks them into RUN_DIR/data/src.
# All downloads are capped at 35 MB/s (tools/check-downloads.py, #365). Safe to rerun.
#
#   tools/japanese-lm/fetch.sh [RUN_DIR]     (default ~/scratch/SebType/ja-lm)
set -euo pipefail
run=${1:-$HOME/scratch/SebType/ja-lm}
cache=$HOME/scratch/SebType/cache
venv=$cache/japanese-lm-venv
src_cache=$cache/japanese-lm/src
export HF_HOME=$cache/hf UV_CACHE_DIR=$cache/uv

here=$(realpath "$(dirname "$0")")
[[ -x $venv/bin/python ]] || uv venv -q --python 3.12 "$venv"
uv pip install -q --python "$venv/bin/python" --index-strategy unsafe-best-match \
  --extra-index-url https://download.pytorch.org/whl/cu128 -r "$here/requirements.txt"
llama=$("$here/../../engines/sebtype-lm/fetch-llama.sh")
uv pip install -q --python "$venv/bin/python" "$llama/gguf-py"

hf_fetch=$here/../hf-fetch.sh
hf() { "$hf_fetch" "$venv/bin/python" "$@"; }

mkdir -p "$src_cache" "$src_cache/wikimisc" "$src_cache/tatoeba" "$run/data"
cd "$src_cache"

# Revisions pinned to commits whose licences were verified (SOURCES.md).
hf wikipedia wikimedia/wikipedia b04c8d1ceb2f5cd4588862100d08de323dccfbaa '20231101.ja/*'
hf oasst2 OpenAssistant/oasst2 179dd21fc55192153d94adb0e0ce8f69e222bf75 '2023-11-05_oasst2_all.messages.jsonl.gz'
hf aya CohereForAI/aya_dataset f9ea04583f02a8f86404ff6c58bf75fe637df8a2 'data/train-00000-of-00001.parquet'
hf aozora globis-university/aozorabunko-clean 42a9c9c0f1d67e6a5554d9bea4201973dc9b049c 'aozorabunko-dedupe-clean.jsonl.gz'

# Japanese Wikinews (2026-11-01, CC BY 2.5)
wikinews=jawikinews-20261101.xml.bz2
if ! { [[ -s $wikinews ]] && echo "cc3ae265fac6bc251751b71547ea74aab10e0150  $wikinews" | sha1sum -c --status 2>/dev/null; }; then
  curl --limit-rate 35M -fsSL --retry 3 -o "$wikinews.part" \
    https://dumps.wikimedia.org/jawikinews/20261101/jawikinews-20261101-pages-articles.xml.bz2
  echo "cc3ae265fac6bc251751b71547ea74aab10e0150  $wikinews.part" | sha1sum -c --status
  mv "$wikinews.part" "$wikinews"
fi

# Japanese Wikisource, Wikibooks, Wikivoyage (2026-11-01, CC BY-SA 4.0).
# Japanese Wikiquote is NEVER included.
while read -r wiki sha; do
  file=ja$wiki-20261101-pages-articles.xml.bz2
  out=wikimisc/ja$wiki-20261101.xml.bz2
  if [[ -s $out ]] && echo "$sha  $out" | sha1sum -c --status 2>/dev/null; then
    continue
  fi
  curl --limit-rate 35M -fsSL --retry 3 -o "$out.part" "https://dumps.wikimedia.org/ja$wiki/20261101/$file"
  echo "$sha  $out.part" | sha1sum -c --status
  mv "$out.part" "$out"
done <<'EOF'
wikisource 03138b7c851707ccd5b2a1a247168f134b94f7e1
wikibooks e5015c5e7d2d168d30354444b999f3db858bfe65
wikivoyage 9199281c42c687fa1d0a02167a4d3f4a24f376ff
EOF

# Tatoeba replaces its weekly export in place: keep the pinned 2026-12-05 snapshot in the shared cache.
tatoeba=tatoeba/jpn_sentences_detailed-20261205.tsv.bz2
if ! { [[ -s $tatoeba ]] && echo "cbf85d24159df371df975566771411425f84403b105bc38cc9be0f871a1aeb15  $tatoeba" | sha256sum -c --status 2>/dev/null; }; then
  curl --limit-rate 35M -fsSL --retry 3 -o "$tatoeba.part" \
    https://downloads.tatoeba.org/exports/per_language/jpn/jpn_sentences_detailed.tsv.bz2
  echo "cbf85d24159df371df975566771411425f84403b105bc38cc9be0f871a1aeb15  $tatoeba.part" | sha256sum -c --status ||
    { rm -f "$tatoeba.part"; echo "fetch: Tatoeba export changed since 2026-12-05; verify licence and pin new SHA-256" >&2; exit 1; }
  mv "$tatoeba.part" "$tatoeba"
fi

# Link cached source dir into RUN_DIR/data/src so multiple runs share downloads without duplicating gigabytes.
ln -sfn "$src_cache" "$run/data/src"
du -shL "$run/data/src"/*
