"""Generate training-only chat from THUOCL idioms and general Chinese patterns (#557).

  generate_colloquial.py MODEL_DIR THUOCL_CHENGYU OUTPUT_TSV SENTENCES SEED

MODEL_DIR is the local Qwen2.5-7B-Instruct snapshot pinned in SOURCES.md. The
corpus builder separately checks the output against the held-out benchmarks.
"""

import argparse
import itertools
import random
import re
from collections import Counter
from pathlib import Path

CATEGORIES = ("idiom", "yi-jiu", "yue-yue", "split-verb", "chat")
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


def request(category, idioms, rng):
    anchors = ()
    if category in ("idiom", "split-verb"):
        anchors = tuple(rng.sample(idioms if category == "idiom" else SPLIT_VERBS, 4))
        rule = f"下面的词原样用在句子里，每个词六句：{'、'.join(anchors)}。"
    elif category in PATTERNS:
        pattern = "一……就……" if category == "yi-jiu" else "越……越……"
        rule = f"每句都用{pattern}的结构，动词和场景要多变。"
    else:
        rule = "写日常聊天里的提问、回应、约时间、提醒和闲聊。"
    topics = "、".join(rng.sample(TOPICS, 4))
    return (
        "写二十四句简体中文短句，像熟人在手机上打字。每句约八到三十个字。"
        "一行一句，不要编号、引号、解释、例句标题或人名。"
        f"话题可从{topics}等生活场景选，句式不要重复。{rule}",
        anchors,
    )


def sentences(category, anchors, response):
    for line in response.splitlines():
        line = BULLET.sub("", line.strip()).rstrip("。！？")
        if not LINE.fullmatch(line):
            continue
        if anchors and not any(anchor in line for anchor in anchors):
            continue
        if category in PATTERNS and not PATTERNS[category].search(line):
            continue
        yield line


def generate(model_path, idiom_path, output, target, seed):
    import torch
    from transformers import AutoModelForCausalLM, AutoTokenizer

    if target < len(CATEGORIES) or target % len(CATEGORIES):
        raise ValueError("SENTENCES must be a positive multiple of five")
    idioms = list(
        dict.fromkeys(
            row.split()[0]
            for row in idiom_path.read_text(encoding="utf-8").splitlines()
            if row.strip() and re.fullmatch(r"[一-鿿]{4}", row.split()[0])
        )
    )[:2500]
    rng = random.Random(seed)
    torch.manual_seed(seed)
    tokenizer = AutoTokenizer.from_pretrained(
        model_path, local_files_only=True, padding_side="left"
    )
    model = (
        AutoModelForCausalLM.from_pretrained(
            model_path, local_files_only=True, dtype=torch.bfloat16
        )
        .to("cuda")
        .eval()
    )
    quota = target // len(CATEGORIES)
    counts, seen = Counter(), set()
    partial = output.with_suffix(output.suffix + ".part")
    with partial.open("w", encoding="utf-8") as dst, torch.inference_mode():
        for batch in range(1, 4 * target // (20 * 24) + 12):
            remaining = [
                category for category in CATEGORIES if counts[category] < quota
            ]
            categories = list(itertools.islice(itertools.cycle(remaining), 20))
            inputs = [request(category, idioms, rng) for category in categories]
            prompts = [
                tokenizer.apply_chat_template(
                    [{"role": "user", "content": prompt}],
                    tokenize=False,
                    add_generation_prompt=True,
                )
                for prompt, _ in inputs
            ]
            tokens = tokenizer(
                prompts, add_special_tokens=False, padding=True, return_tensors="pt"
            ).to("cuda")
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
                    if counts[category] == quota:
                        break
                    if sentence not in seen:
                        dst.write(f"{category}\t{sentence}\n")
                        counts[category] += 1
                        seen.add(sentence)
            dst.flush()
            if batch == 1 or batch % 5 == 0 or len(seen) == target:
                print(f"PROGRESS {len(seen)}/{target} {dict(counts)}", flush=True)
            if len(seen) == target:
                break
            if batch == 5 and any(
                counts[category] < min(10, quota) for category in CATEGORIES
            ):
                raise RuntimeError(f"low yield on the generation pilot: {dict(counts)}")
        else:
            raise RuntimeError(
                f"generation exhausted its prompt budget: {dict(counts)}"
            )
    partial.replace(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model_path", metavar="MODEL_DIR", type=Path)
    parser.add_argument("idiom_path", metavar="THUOCL_CHENGYU", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("target", metavar="SENTENCES", type=int)
    parser.add_argument("seed", type=int)
    generate(**vars(parser.parse_args()))
