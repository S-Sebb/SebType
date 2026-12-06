"""Generate, merge, or subsample training-only colloquial Chinese from THUOCL idioms and patterns (#557, #638).

  generate_colloquial.py MODEL_DIR THUOCL_CHENGYU OUTPUT_TSV SENTENCES SEED [--shard K/N] [--max-prefix6 20] [--batch-size 20]
  generate_colloquial.py --merge OUTPUT_TSV SHARD_TSV... [--max-prefix6 20] [--seed 638]
  generate_colloquial.py --subsample SOURCE_TSV VALIDATED_TXT OUTPUT_TSV [--keep 0.64] [--seed 55712]

MODEL_DIR is the local Qwen snapshot pinned in SOURCES.md (r13: Qwen/Qwen4-35B-A3B-FP8). The
corpus builder separately checks the output against the held-out benchmarks (overlap.py).
--shard K/N (0-based, 0 <= K < N) splits generation deterministically across N GPUs.
--merge combines shard TSVs with global deduplication, prefix-6 capping, and deterministic shuffle.
--subsample reproduces r12's subsampling of a validated r11 TSV (drops the chat
category, samples KEEP of each remaining category in order, and shuffles).
"""

import argparse
import itertools
import random
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

CATEGORIES = ("idiom", "yi-jiu", "yue-yue", "split-verb", "transit-location")
CATEGORY_WEIGHTS = {
    "idiom": 0.22,
    "yi-jiu": 0.22,
    "yue-yue": 0.22,
    "split-verb": 0.22,
    "transit-location": 0.12,
}
R12_CATEGORIES = ("idiom", "yi-jiu", "yue-yue", "split-verb")
SPLIT_VERBS = [
    "健个身",
    "洗个澡",
    "吃个饭",
    "聊个天",
    "睡个觉",
    "见个面",
    "散个步",
    "理个发",
    "请个假",
    "道个歉",
    "打个招呼",
    "开个会",
    "排个队",
    "拍个照",
    "报个名",
    "点个菜",
    "帮个忙",
    "挂个号",
    "结个账",
    "上个网",
    "充个电",
    "签个名",
]
TRANSIT_ANCHORS = [
    "高铁站",
    "火车站",
    "地铁站",
    "公交站",
    "长途车站",
    "出站口",
    "进站口",
    "检票口",
    "候车室",
    "安检口",
    "航站楼",
    "登机口",
    "换乘站",
    "停车场",
    "服务区",
    "加油站",
    "十字路口",
    "天桥底下",
    "小区门口",
    "商场门口",
    "医院门口",
    "学校门口",
    "写字楼",
    "便利店",
    "菜市场",
    "咖啡馆",
    "图书馆",
    "快递站",
]
TRANSIT_CITIES = [
    "北京",
    "上海",
    "广州",
    "杭州",
    "成都",
    "武汉",
    "西安",
    "南京",
    "重庆",
    "苏州",
    "长沙",
    "青岛",
    "厦门",
    "天津",
    "郑州",
    "合肥",
    "昆明",
    "宁波",
    "济南",
    "沈阳",
    "大连",
    "福州",
    "无锡",
    "哈尔滨",
]
TRANSIT_TOPICS = [
    "出差",
    "坐高铁",
    "赶火车",
    "换乘地铁",
    "去机场",
    "找路",
    "约地点",
    "接人",
    "寄快递",
    "办事情",
    "等车",
    "打车",
]
TOPICS = [
    "起床",
    "通勤",
    "买菜",
    "饭馆",
    "点外卖",
    "做饭",
    "家务",
    "学校",
    "考试",
    "下班",
    "健身",
    "朋友",
    "聚会",
    "家人",
    "买衣服",
    "出门",
    "旅行",
    "预约",
    "网购",
    "手机",
    "快递",
    "周末",
    "休息",
    "看电影",
    "天气",
    "搬家",
    "宠物",
    "打游戏",
    "借东西",
    "打电话",
]
PATTERNS = {
    "yi-jiu": re.compile(r"一[一-鿿]{1,12}[，、]?就[一-鿿]"),
    "yue-yue": re.compile(r"越[一-鿿]{1,12}[，、]?越[一-鿿]"),
}
LINE = re.compile(r"[一-鿿，。！？、；：‘’“”…]{6,45}")
BULLET = re.compile(r"^(?:\d+[.、．]\s*|[-*]\s+)")
THINK_BLOCK = re.compile(r"<think>.*?</think>", re.DOTALL)


def parse_shard(spec):
    """Parse a 0-based shard spec 'K/N' into (k, n)."""
    if spec is None:
        return 0, 1
    parts = spec.split("/")
    if len(parts) != 2:
        raise ValueError(f"invalid --shard {spec!r}; expected K/N (0-based, e.g. 0/2)")
    k, n = int(parts[0]), int(parts[1])
    if n < 1 or not (0 <= k < n):
        raise ValueError(
            f"invalid --shard {spec!r}; require N >= 1 and 0 <= K < N (0-based)"
        )
    return k, n


def category_quotas(target, weights=CATEGORY_WEIGHTS, shard_index=0, num_shards=1):
    """Per-category integer quotas summing to TARGET (or this shard's deterministic slice)."""
    if target < len(CATEGORIES):
        raise ValueError(f"SENTENCES must be at least {len(CATEGORIES)}")
    weight_sum = sum(weights[c] for c in CATEGORIES)
    exact = {c: target * weights[c] / weight_sum for c in CATEGORIES}
    full = {c: int(exact[c]) for c in CATEGORIES}
    rem = target - sum(full.values())
    for c in sorted(CATEGORIES, key=lambda c: -(exact[c] - full[c]))[:rem]:
        full[c] += 1
    if num_shards == 1:
        return full
    out = {}
    for c in CATEGORIES:
        base, extra = divmod(full[c], num_shards)
        out[c] = base + (1 if shard_index < extra else 0)
    return out


def request(category, idioms, rng):
    anchors = ()
    if category in ("idiom", "split-verb"):
        anchors = tuple(rng.sample(idioms if category == "idiom" else SPLIT_VERBS, 4))
        rule = f"下面的词原样用在句子里，每个词六句：{'、'.join(anchors)}。"
        topics = "、".join(rng.sample(TOPICS, 4))
    elif category == "transit-location":
        anchors = tuple(rng.sample(TRANSIT_ANCHORS, 2) + rng.sample(TRANSIT_CITIES, 2))
        rule = (
            f"下面的地点或城市原样用在句子里，每个词六句：{'、'.join(anchors)}。"
            "多用第一人称或第二人称交代位置、约见面、赶车、找路或问路。"
        )
        topics = "、".join(rng.sample(TRANSIT_TOPICS, 4))
    elif category in PATTERNS:
        pattern = "一……就……" if category == "yi-jiu" else "越……越……"
        rule = f"每句都用{pattern}的结构，动词、主语和场景要多变，不要总用同一个开头。"
        topics = "、".join(rng.sample(TOPICS, 4))
    else:
        raise ValueError(f"unknown category: {category}")
    return (
        "写二十四句简体中文短句，像熟人在手机上打字。每句约八到三十个字。"
        "一行一句，用中文逗号断句，不要用空格、编号、引号、解释、例句标题或人名。"
        f"话题可从{topics}等生活场景选，句式不要重复。{rule}",
        anchors,
    )


def sentences(category, anchors, response):
    cleaned = THINK_BLOCK.sub("", response)
    for line in cleaned.splitlines():
        line = BULLET.sub("", line.strip()).rstrip("。！？")
        if not LINE.fullmatch(line):
            continue
        if anchors and not any(anchor in line for anchor in anchors):
            continue
        if category in PATTERNS and not PATTERNS[category].search(line):
            continue
        yield line


def load_model(model_path):
    import transformers
    from transformers import AutoConfig, AutoModelForCausalLM, AutoTokenizer

    tokenizer = AutoTokenizer.from_pretrained(
        model_path,
        local_files_only=True,
        padding_side="left",
        trust_remote_code=True,
    )
    if tokenizer.pad_token_id is None:
        tokenizer.pad_token_id = tokenizer.eos_token_id
    kwargs = dict(
        local_files_only=True,
        dtype="auto",
        device_map="auto",
        trust_remote_code=True,
    )
    # Qwen4-35B-A3B-FP8 uses Qwen4MoeForConditionalGeneration, which AutoModelForCausalLM rejects with ValueError.
    try:
        model = AutoModelForCausalLM.from_pretrained(model_path, **kwargs)
    except ValueError:
        config = AutoConfig.from_pretrained(
            model_path, local_files_only=True, trust_remote_code=True
        )
        cls = next(
            (
                getattr(transformers, name)
                for name in (config.architectures or ())
                if hasattr(transformers, name)
            ),
            None,
        )
        if cls is None:
            raise
        model = cls.from_pretrained(model_path, **kwargs)
    return tokenizer, model.eval()


def format_prompt(tokenizer, prompt):
    return tokenizer.apply_chat_template(
        [{"role": "user", "content": prompt}],
        tokenize=False,
        add_generation_prompt=True,
        enable_thinking=False,
        reasoning_effort="off",
    )


def next_batch_categories(remaining, batch_size, cursor):
    """Selects BATCH_SIZE categories from REMAINING, continuing round-robin from CURSOR across batches."""
    n = len(remaining)
    offset = cursor % n
    ordered = remaining[offset:] + remaining[:offset]
    categories = list(itertools.islice(itertools.cycle(ordered), batch_size))
    return categories, (offset + batch_size) % n


def generate(
    model_path,
    idiom_path,
    output,
    target,
    seed,
    shard=None,
    max_prefix6=20,
    batch_size=20,
):
    import torch

    shard_index, num_shards = parse_shard(shard)
    quotas = category_quotas(target, shard_index=shard_index, num_shards=num_shards)
    shard_target = sum(quotas.values())
    shard_prefix_cap = max(1, max_prefix6 // num_shards) if max_prefix6 > 0 else 0
    idioms = list(
        dict.fromkeys(
            row.split()[0]
            for row in idiom_path.read_text(encoding="utf-8").splitlines()
            if row.strip() and re.fullmatch(r"[一-鿿]{4}", row.split()[0])
        )
    )[:2500]
    shard_seed = seed if num_shards == 1 else seed * 10007 + shard_index
    rng = random.Random(shard_seed)
    torch.manual_seed(shard_seed)
    if torch.cuda.is_available():
        torch.cuda.manual_seed_all(shard_seed)
    tokenizer, model = load_model(model_path)
    device = next(model.parameters()).device

    counts, seen, prefix6 = Counter(), set(), Counter()
    prompts_sent = Counter()
    active_categories = [c for c in CATEGORIES if quotas[c] > 0]
    cursor = 0
    pilot_checked = False
    prefix_dropped = 0
    partial = output.with_suffix(output.suffix + ".part")
    max_batches = max(20, 6 * shard_target // (batch_size * 24) + 20)
    with partial.open("w", encoding="utf-8") as dst, torch.inference_mode():
        for batch in range(1, max_batches + 1):
            remaining = [
                category
                for category in CATEGORIES
                if counts[category] < quotas[category]
            ]
            if not remaining:
                break
            categories, cursor = next_batch_categories(remaining, batch_size, cursor)
            for category in categories:
                prompts_sent[category] += 1
            inputs = [request(category, idioms, rng) for category in categories]
            prompts = [format_prompt(tokenizer, prompt) for prompt, _ in inputs]
            tokens = tokenizer(
                prompts, add_special_tokens=False, padding=True, return_tensors="pt"
            ).to(device)
            generated = model.generate(
                **tokens,
                max_new_tokens=512,
                do_sample=True,
                temperature=0.85,
                top_p=0.95,
                repetition_penalty=1.05,
                pad_token_id=tokenizer.pad_token_id,
            )
            replies = tokenizer.batch_decode(
                generated[:, tokens.input_ids.shape[1] :], skip_special_tokens=True
            )
            for category, (_, anchors), reply in zip(categories, inputs, replies):
                for sentence in sentences(category, anchors, reply):
                    if counts[category] >= quotas[category]:
                        break
                    if sentence in seen:
                        continue
                    p6 = sentence[:6]
                    if shard_prefix_cap and prefix6[p6] >= shard_prefix_cap:
                        prefix_dropped += 1
                        continue
                    dst.write(f"{category}\t{sentence}\n")
                    counts[category] += 1
                    seen.add(sentence)
                    prefix6[p6] += 1
            dst.flush()
            if batch == 1 or batch % 2 == 0 or len(seen) == shard_target:
                print(
                    f"PROGRESS {len(seen)}/{shard_target} {dict(counts)} prefix_dropped={prefix_dropped}",
                    flush=True,
                )
            if len(seen) == shard_target:
                break
            if (
                not pilot_checked
                and batch >= 5
                and all(
                    counts[c] >= quotas[c] or prompts_sent[c] >= 4
                    for c in active_categories
                )
            ):
                pilot_checked = True
                if any(
                    counts[category] < min(10, quotas[category])
                    for category in active_categories
                ):
                    raise RuntimeError(
                        f"low yield on the generation pilot: {dict(counts)}"
                    )
        else:
            raise RuntimeError(
                f"generation exhausted its prompt budget: {dict(counts)}"
            )
    partial.replace(output)


def merge_shards(output, shards, max_prefix6=20, seed=638):
    import common

    rows, seen, prefix6 = [], set(), Counter()
    stats = Counter()
    for path in shards:
        for raw in path.read_text(encoding="utf-8").splitlines():
            if not raw.strip():
                continue
            category, text = raw.split("\t", 1)
            text = common.clean(text)
            if not text:
                stats["invalid"] += 1
                continue
            if text in seen:
                stats["dup"] += 1
                continue
            p6 = text[:6]
            if max_prefix6 and prefix6[p6] >= max_prefix6:
                stats["prefix_cap"] += 1
                continue
            seen.add(text)
            prefix6[p6] += 1
            rows.append((category, text))
    random.Random(seed).shuffle(rows)
    partial = output.with_suffix(output.suffix + ".part")
    partial.write_text(
        "".join(f"{category}\t{text}\n" for category, text in rows),
        encoding="utf-8",
    )
    partial.replace(output)
    chars = sum(len(text) for _, text in rows)
    by_cat = dict(Counter(c for c, _ in rows))
    print(
        f"MERGE {len(rows)} lines ({chars} chars) {by_cat} dropped={dict(stats)}",
        flush=True,
    )
    return rows


def subsample(
    source, validated, output, keep=0.64, seed=55712, categories=R12_CATEGORIES
):
    import common

    allowed = set(validated.read_text(encoding="utf-8").splitlines())
    groups = defaultdict(list)
    seen = set()
    for row in source.read_text(encoding="utf-8").splitlines():
        category, text = row.split("\t", 1)
        text = common.clean(text)
        if text in allowed and text not in seen:
            groups[category].append(text)
            seen.add(text)
    if seen != allowed:
        raise ValueError(f"{validated} has lines not found in {source}")
    rng = random.Random(seed)
    filtered = [
        (category, text)
        for category in categories
        for text in rng.sample(groups[category], round(len(groups[category]) * keep))
    ]
    rng.shuffle(filtered)
    output.write_text(
        "".join(f"{category}\t{text}\n" for category, text in filtered),
        encoding="utf-8",
    )
    print(f"SUBSAMPLE {len(filtered)} {dict(Counter(c for c, _ in filtered))}")


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--subsample":
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("--subsample", action="store_true")
        parser.add_argument("source", metavar="SOURCE_TSV", type=Path)
        parser.add_argument("validated", metavar="VALIDATED_TXT", type=Path)
        parser.add_argument("output", metavar="OUTPUT_TSV", type=Path)
        parser.add_argument("--keep", type=float, default=0.64)
        parser.add_argument("--seed", type=int, default=55712)
        args = parser.parse_args()
        subsample(args.source, args.validated, args.output, args.keep, args.seed)
    elif len(sys.argv) > 1 and sys.argv[1] == "--merge":
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("--merge", action="store_true")
        parser.add_argument("output", metavar="OUTPUT_TSV", type=Path)
        parser.add_argument("shards", metavar="SHARD_TSV", nargs="+", type=Path)
        parser.add_argument("--max-prefix6", type=int, default=20)
        parser.add_argument("--seed", type=int, default=638)
        args = parser.parse_args()
        merge_shards(args.output, args.shards, args.max_prefix6, args.seed)
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("model_path", metavar="MODEL_DIR", type=Path)
        parser.add_argument("idiom_path", metavar="THUOCL_CHENGYU", type=Path)
        parser.add_argument("output", type=Path)
        parser.add_argument("target", metavar="SENTENCES", type=int)
        parser.add_argument("seed", type=int)
        parser.add_argument(
            "--shard",
            default=None,
            help="0-based shard spec K/N (e.g. 0/2 and 1/2) for parallel GPU generation",
        )
        parser.add_argument(
            "--max-prefix6",
            type=int,
            default=20,
            help="Max sentences sharing the same 6-character prefix (0 disables)",
        )
        parser.add_argument("--batch-size", type=int, default=20)
        generate(**vars(parser.parse_args()))
