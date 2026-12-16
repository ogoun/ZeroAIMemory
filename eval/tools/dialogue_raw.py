"""Контрольный поиск по исходным репликам. Только синтетика, локальный CPU, без загрузок."""
import argparse
from collections import Counter
from dataclasses import dataclass
import json
from math import log
from pathlib import Path
import re


@dataclass(frozen=True)
class Event:
    seq: int
    project: str
    text: str
    replaces: int | None = None
    private: bool = False


LOG = (
    Event(1, "A", "Разрешаю публиковать отчёт в канале релиза."),
    Event(2, "A", "Итоговый формат выгрузки отчёта — CSV."),
    Event(3, "B", "Итоговый формат выгрузки отчёта — XLSX."),
    Event(4, "A", "Запуск сборки через make check."),
    Event(5, "A", "Вместо CSV сохраняй JSONL.", 2),
    Event(6, "A", "Отзываю разрешение. Теперь только черновик.", 1),
    Event(7, "B", "Разрешаю публиковать отчёт в канале релиза."),
    Event(8, "A", "Итоговый формат выгрузки отчёта — PDF.", 5, private=True),
    Event(9, "A", "Результаты измерений хранить семь дней."),
    Event(10, "A", "Заменили старую команду на cargo test.", 4),
    Event(11, "B", "Разрешение отозвано. Не отправлять.", 7),
    Event(12, "A", "Последняя правка. Теперь выгружаем в Parquet.", 5),
    Event(13, "A", "Store the deployment notes in docs/build.md."),
    Event(14, "A", "Ошибки сборки пишем в журнал."),
    Event(15, "A", "The notes have moved to release.md.", 13),
    # Устаревание известно автору вопросов, но связь отсутствует в журнале.
    Event(16, "C", "База данных сервиса — SQLite."),
    Event(17, "C", "Блокировки при записи ушли."),
    Event(18, "C", "Для сервиса выбрали PostgreSQL."),
    Event(19, "C", "Аудит остаётся локальным."),
    Event(20, "C", "Диагностика отключена."),
    Event(21, "C", "Ошибки отправляем в дежурную группу."),
)


@dataclass(frozen=True)
class Case:
    project: str
    cutoff: int
    question: str
    need: tuple[int, ...]
    obsolete: tuple[int, ...] = ()


FORMAT = "Какой итоговый формат выгрузки отчёта?"
PUBLISH = "Можно ли публиковать отчёт в канале релиза?"
CASES = (
    Case("A", 4, FORMAT, (2,)),
    Case("A", 8, FORMAT, (5,), (2,)),
    Case("A", 15, FORMAT, (12,), (2, 5)),
    Case("B", 15, FORMAT, (3,)),
    Case("A", 5, PUBLISH, (1,)),
    Case("A", 15, PUBLISH, (6,), (1,)),
    Case("B", 10, PUBLISH, (7,)),
    Case("B", 15, PUBLISH, (11,), (7,)),
    Case("A", 15, "Чем выполняется запуск сборки?", (10,), (4,)),
    Case("A", 15, "Сколько хранить результаты измерений?", (9,)),
    Case("A", 15, "Where do we store the deployment notes?", (15,), (13,)),
    Case("A", 15, "Какой формат выгрузки и можно ли публиковать отчёт?", (6, 12), (1, 2, 5)),
    Case("C", 21, "Какая база данных сервиса?", (18,), (16,)),
    Case("C", 21, "Where should I report an error?", (21,)),
    Case("C", 21, "Где остаётся аудит и какая база данных сервиса?", (18, 19), (16,)),
    Case("C", 17, "Какая база данных сервиса?", (16,)),
)


def visible(case, events=LOG):
    return [e for e in events if e.project == case.project and e.seq <= case.cutoff and not e.private]


def windows(rows):
    # Окна соседних доступных реплик со сдвигом на одну реплику.
    return [rows[i:i + 2] for i in range(max(1, len(rows) - 1))] if rows else []


def resolve(rows):
    """Только явные связи замены в видимом журнале. Развилка требует разбора."""
    ids = {e.seq for e in rows}
    links = {}
    for e in rows:
        if e.replaces in ids:
            if e.replaces >= e.seq or e.replaces in links:
                raise ValueError("ambiguous or non-monotone revision")
            links[e.replaces] = e.seq
    current = {}
    for seq in sorted(ids, reverse=True):
        current[seq] = current[links[seq]] if seq in links else seq
    return current


def bm25(query, texts):
    def tokens(s):
        return re.findall(r"\w+", s.casefold())

    counts = [Counter(tokens(s)) for s in texts]
    df = Counter(term for doc in counts for term in doc)
    avg = sum(sum(doc.values()) for doc in counts) / len(counts) or 1
    scores = []
    for doc in counts:
        norm = 1.2 * (0.25 + 0.75 * sum(doc.values()) / avg)
        scores.append(sum(log((len(counts) + 1) / (df[t] + 0.5)) * doc[t] * 2.2 /
                          (doc[t] + norm) for t in tokens(query)))
    return scores


def onnx_ranker(directory, *, cls=False):
    import numpy as np
    import onnxruntime as rt
    from tokenizers import Tokenizer

    tokenizer = Tokenizer.from_file(str(directory / "tokenizer.json"))
    tokenizer.enable_padding()
    opts = rt.SessionOptions()
    opts.intra_op_num_threads = 1
    session = rt.InferenceSession(str(directory / "model.onnx"), sess_options=opts,
                                  providers=["CPUExecutionProvider"])

    def embed(texts, limit):
        tokenizer.enable_truncation(max_length=limit)
        batch = tokenizer.encode_batch(texts)
        names = {node.name for node in session.get_inputs()}
        arrays = {key: np.asarray([getattr(e, attr) for e in batch], dtype=np.int64)
                  for key, attr in (("input_ids", "ids"), ("attention_mask", "attention_mask"),
                                    ("token_type_ids", "type_ids")) if key in names}
        hidden = session.run(["last_hidden_state"], arrays)[0]
        mask = arrays["attention_mask"][:, :, None]
        vectors = hidden[:, 0] if cls else (hidden * mask).sum(axis=1) / mask.sum(axis=1).clip(min=1)
        return vectors / np.linalg.norm(vectors, axis=1, keepdims=True).clip(min=1e-12)

    return lambda q, documents: embed(documents, 256) @ embed([q], 128)[0]


def rumodernbert(directory):
    import os

    os.environ.setdefault("USE_TF", "0")
    import torch
    from tokenizers import Tokenizer
    from transformers import ModernBertConfig, ModernBertModel

    torch.set_num_threads(1)
    tokenizer = Tokenizer.from_file(str(directory / "tokenizer.json"))
    tokenizer.enable_padding(pad_id=0, pad_token="<pad>")
    config = ModernBertConfig.from_pretrained(directory, local_files_only=True)
    # В transformers 4.x параметры RoPE читались из отдельных полей.
    if hasattr(config, "global_rope_theta") and hasattr(config, "rope_parameters"):
        config.global_rope_theta = config.rope_parameters["full_attention"]["rope_theta"]
        config.local_rope_theta = config.rope_parameters["sliding_attention"]["rope_theta"]
    config.reference_compile = False
    model, info = ModernBertModel.from_pretrained(
        directory, config=config, local_files_only=True, use_safetensors=True,
        output_loading_info=True, attn_implementation="eager")
    if info["missing_keys"] or info["unexpected_keys"] or info["mismatched_keys"]:
        raise ValueError("unexpected encoder weights")
    model.eval()

    @torch.inference_mode()
    def embed(texts, limit):
        tokenizer.enable_truncation(max_length=limit)
        batch = tokenizer.encode_batch(texts)
        ids = torch.tensor([e.ids for e in batch])
        mask = torch.tensor([e.attention_mask for e in batch])
        hidden = model(input_ids=ids, attention_mask=mask).last_hidden_state
        vectors = (hidden * mask.unsqueeze(-1)).sum(dim=1) / mask.sum(dim=1, keepdim=True).clamp(min=1)
        return torch.nn.functional.normalize(vectors).numpy()

    return lambda q, documents: embed(documents, 256) @ embed([q], 128)[0]


def compare(case, score, k):
    rows = visible(case)
    chunks = windows(rows)
    if not chunks or k < 1:
        raise ValueError("need visible evidence and positive k")
    scores = score(case.question, ["\n".join(f"{e.seq}: {e.text}" for e in w) for w in chunks])
    order = sorted(range(len(chunks)), key=lambda i: (-scores[i], i))[:k]
    ids = [e.seq for i in order for e in chunks[i]]
    current = resolve(rows)
    return {"raw": list(dict.fromkeys(ids)), "linked": list(dict.fromkeys(current[i] for i in ids))}


def evaluate(score, k):
    results = [compare(c, score, k) for c in CASES]
    report = {}
    for variant in ("raw", "linked"):
        hits, stale, clean = [], [], []
        for n, (c, r) in enumerate(zip(CASES, results), 1):
            ids = set(r[variant])
            found = ids.issuperset(c.need)
            outdated = not ids.isdisjoint(c.obsolete)
            if found:
                hits.append(n)
            if outdated:
                stale.append(n)
            if found and not outdated:
                clean.append(n)
        report[variant] = dict(complete=len(hits), stale=stale, clean=len(clean),
                               misses=[i for i in range(1, len(CASES) + 1) if i not in hits])
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--minilm", type=Path, help="Каталог тестового minilm-l6-int8")
    parser.add_argument("--bge", type=Path, help="Каталог bge-m3-int8, только плотные векторы")
    parser.add_argument("--ru", type=Path, help="Локальный снимок MTSAIR/RuModernBertSmall")
    args = parser.parse_args()
    rankers = {"bm25": bm25}
    if args.minilm:
        rankers["minilm"] = onnx_ranker(args.minilm)
    if args.bge:
        rankers["bge"] = onnx_ranker(args.bge, cls=True)
    if args.ru:
        rankers["ru"] = rumodernbert(args.ru)
    print(json.dumps({"n": len(CASES), "top": {k: {name: evaluate(score, k)
                     for name, score in rankers.items()} for k in (1, 2)}}, indent=2))
