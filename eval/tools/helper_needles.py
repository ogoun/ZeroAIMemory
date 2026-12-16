"""Замер справки на наборе «иголок» (eval/helper-needles.toml) — без прогонов агентов.

Задача k:01M8Z687NZE6VVKR3PHZ50RSRZ «Справка локальной модели v2», шаг 1; формат набора и мерки —
eval/README.md, раздел «Иголки справки (v2)»; отчёт исходной точки —
docs/research/2026-12-05-helper-v2-baseline.md.

Для каждой иголки, против любого сервера ZeroAIMemory (рабочего или снимка) и только на чтение:
0. наличие: `POST /read` записей expect/also/stale (L2) — иголка есть, если запись expect найдена
   и `evidence` находится в её полном тексте;
1. `search` — `POST /search` (top_k 20, без кэша выжимок): место первой записи expect в выдаче;
2. `prompt` — `POST /recall {event: prompt, record: false}`: обычные подсказки к запросу (то, что
   агент получает при выключенном препроцессинге);
3. `deep` — `POST /recall {event: prompt, deep: true, trace: true, record: false}`: справка
   препроцессинга и трасса отбора (кандидаты → RRF → выдержки → вход модели → выбор → справка),
   повторы `--reps` (модель стохастична). Иголка засчитывается при дословном ответе в тексте и
   источнике в выдержках или во «Внимании». `--variant both --modes deep` чередует m8.4 и v2;
   после иголок выполняются контрольные запросы `[[control]]` по одному разу на профиль.
Без `session_id` и с `record: false`: ни `session_seen`, ни `usage`, ни контрольной группы A/B —
каждая иголка как первый запрос новой сессии. Строку журнала работ `preprocess` сервер пишет
всегда, когда препроцессинг начинался (его собственный учёт).

Итоги: частные (тексты справок и трассы с текстом памяти) — `--out-dir/<метка>-<время>/`
(по умолчанию `.tmp/helper-v2/runs`, под .gitignore); сводка без текста памяти — только числа и
id — `--results/<дата>-helper-needles-<метка>.{json,md}`.

Модель справки — общая (GPU в LAN): вызовы по одному, с паузой `--pause`; если модель отвечает
дольше `--slow-ms` три раза подряд — режим `deep` прекращается с пометкой «модель занята»
(правило «GPU — только если не загружена»).

Запуск (Python 3.11+, без зависимостей):
  py -I -X utf8 eval/tools/helper_needles.py --label prod
  py -I -X utf8 eval/tools/helper_needles.py --url http://127.0.0.1:7812 --token-file <файл> \
      --label snap-v2 --modes search,prompt,deep --reps 2 --variant v2
Адрес — `--url`, иначе ZAM_URL, иначе `ZeroAIMemoryUrl=` из CLAUDE.md репозитория; токен —
`--token-file`, иначе ZAM_TOKEN, иначе ~/.zeroaimemory/config.toml [servers."<адрес>"].
Токен и тексты памяти в вывод не печатаются.
"""
import argparse
import datetime as dt
import json
import math
import os
import pathlib
import re
import statistics
import sys
import time
import tomllib
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
STAGES = ['cands', 'rrf', 'excerpts', 'answer', 'llm_in', 'chosen', 'brief']
STAGE_TITLE = {'cands': 'кандидаты', 'rrf': 'топ-10 RRF', 'excerpts': 'выдержки',
               'answer': 'ответ в выдержке', 'llm_in': 'вход модели', 'chosen': 'выбор',
               'brief': 'справка'}
RRF_TOP = 10
SEARCH_TOP = 20
# вердикты трассы, которые не отказ модели
VERDICT_OK = {'selected', 'none_selected', 'not_asked'}


def ulid(ref: str) -> str:
    """`i:01M…` / `n:01M…` / `01M…` → `01M…`."""
    return ref.split(':', 1)[1] if ':' in ref else ref


def pct(xs, p):
    """Перцентиль ближайшего ранга (p в 0–100); пусто — None."""
    xs = sorted(x for x in xs if x is not None)
    if not xs:
        return None
    k = max(0, min(len(xs) - 1, math.ceil(p / 100 * len(xs)) - 1))
    return xs[k]


def share(n, d):
    return f'{n}/{d} ({100 * n / d:.0f} %)' if d else '—'


class Api:
    def __init__(self, url, token):
        self.base = url.rstrip('/') + '/api/v1/'
        self.token = token
        # клиент памяти — напрямую, без прокси окружения (как zam с 0.0.34-m8.9.1)
        self.op = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def call(self, method, path, body=None, timeout=60):
        data = None if body is None else json.dumps(body).encode('utf-8')
        req = urllib.request.Request(self.base + path, data=data, method=method)
        req.add_header('Content-Type', 'application/json')
        req.add_header('Authorization', 'Bearer ' + self.token)
        try:
            with self.op.open(req, timeout=timeout) as r:
                t = r.read().decode('utf-8')
                return r.status, (json.loads(t) if t else None)
        except urllib.error.HTTPError as e:
            t = e.read().decode('utf-8', 'replace')
            try:
                return e.code, json.loads(t)
            except ValueError:
                return e.code, t[:300]


def resolve_url(arg):
    if arg:
        return arg
    if os.environ.get('ZAM_URL'):
        return os.environ['ZAM_URL']
    m = re.search(r'^ZeroAIMemoryUrl=(\S+)', (ROOT / 'CLAUDE.md').read_text(encoding='utf-8'), re.M)
    if not m:
        raise SystemExit('адрес сервера не найден: --url, ZAM_URL или ZeroAIMemoryUrl= в CLAUDE.md')
    return m.group(1)


def resolve_token(url, token_file):
    if token_file:
        return pathlib.Path(token_file).read_text(encoding='utf-8').strip()
    if os.environ.get('ZAM_TOKEN'):
        return os.environ['ZAM_TOKEN']
    cfg = pathlib.Path.home() / '.zeroaimemory' / 'config.toml'
    try:
        t = tomllib.loads(cfg.read_text(encoding='utf-8'))['servers'][url.rstrip('/')]['token']
    except (OSError, KeyError) as e:
        raise SystemExit(f'токен не найден: --token-file, ZAM_TOKEN или {cfg} [servers."{url}"] ({e!r})')
    return t


def presence(api, needles):
    """Записи набора на этом сервере: {ref: {text, rev, status, title}}; иголка есть, если её
    запись expect найдена и `evidence` в её полном тексте."""
    refs = sorted({r for n in needles for r in n['expect'] + n.get('also', []) + n.get('stale', [])})
    found = {}
    for i in range(0, len(refs), 10):
        st, r = api.call('POST', 'read', {'items': [{'id': x, 'tier': 'L2'} for x in refs[i:i + 10]],
                                          'format': 'json', 'budget_tokens': 100000})
        if st != 200 or not isinstance(r, dict):
            raise SystemExit(f'read: {st}')
        for it in r.get('items', []):
            if 'error' not in it:
                found[it['id']] = {'text': (it.get('title') or '') + '\n' + (it.get('text') or ''),
                                   'rev': it.get('rev'), 'status': it.get('status')}
    out = {}
    for n in needles:
        ev = re.compile(n['evidence'], re.I)
        ok = [r for r in n['expect'] if r in found and ev.search(found[r]['text'])]
        out[n['id']] = {'present': bool(ok), 'expect_found': [r for r in n['expect'] if r in found],
                        'evidence_in': ok,
                        'stale_found': [r for r in n.get('stale', []) if r in found]}
    return out


def run_search(api, n, sol):
    t0 = time.time()
    st, r = api.call('POST', 'search', {'query': n['text'], 'top_k': SEARCH_TOP, 'budget_tokens': 100000,
                                        'scope': {'solution': sol}, 'no_cache': True, 'format': 'json'})
    wall = time.time() - t0
    if st != 200 or not isinstance(r, dict):
        return {'error': st}
    ids = []
    for it in r.get('items', []):
        u = it.get('entry_id') or it.get('node_id')
        if u and u not in ids:
            ids.append(u)
    return {'ids': ids, 'wall_ms': round(wall * 1000), 'degraded': r.get('degraded')}


def rank_of(ids, refs):
    want = {ulid(x) for x in refs}
    return next((i + 1 for i, u in enumerate(ids) if u in want), None)


def run_prompt(api, n, sol):
    t0 = time.time()
    st, r = api.call('POST', 'recall', {'event': 'prompt', 'prompt': n['text'], 'solution': sol,
                                        'record': False})
    wall = time.time() - t0
    if st != 200 or not isinstance(r, dict):
        return {'error': st}
    return {'ids': [ulid(i.get('id') or i.get('ref') or '') for i in r.get('items', [])], 'text': r.get('text') or '',
            'tokens': r.get('tokens'), 'collect_ms': (r.get('timings') or {}).get('collect_ms'),
            'wall_ms': round(wall * 1000), 'warnings': r.get('warnings')}


def run_deep(api, n, sol, timeout_s, variant=None):
    t0 = time.time()
    body = {'event': 'prompt', 'deep': True, 'trace': True, 'record': False,
            'prompt': n['text'], 'solution': sol}
    if variant:
        body['variant'] = variant
    st, r = api.call('POST', 'recall', body, timeout=timeout_s)
    wall = time.time() - t0
    if st != 200 or not isinstance(r, dict):
        return {'error': st, 'wall_ms': round(wall * 1000)}
    pre = dict(r.get('preprocess') or {})
    tr = pre.pop('trace', None)
    return {'pre': pre, 'trace': tr, 'text': r.get('text') or '', 'tokens': r.get('tokens'),
            'items': [(ulid(i.get('id') or i.get('ref') or ''), i.get('reason')) for i in r.get('items', [])],
            'warnings': r.get('warnings'), 'wall_ms': round(wall * 1000)}


def deep_metrics(n, d):
    """Мерки одного вызова deep: итог, стадии отбора по id записей expect, место и дословность в
    справке, источник во «Внимании», размер, время, отказ модели."""
    pre, tr, text = d.get('pre') or {}, d.get('trace') or {}, d.get('text') or ''
    want = {ulid(x) for x in n['expect']}
    want_any = want | {ulid(x) for x in n.get('also', [])}
    stale = {ulid(x) for x in n.get('stale', [])}
    ev = re.compile(n['evidence'], re.I)
    m = {'outcome': pre.get('outcome'), 'steps': pre.get('steps'), 'sources': pre.get('sources'),
         'selected': pre.get('selected'), 'seed_ms': pre.get('seed_ms'), 'model_ms': pre.get('model_ms'),
         'model_tokens': pre.get('model_tokens'), 'wall_ms': d.get('wall_ms'), 'tokens': d.get('tokens'),
         'chars': len(text), 'verdict': tr.get('verdict'), 'gate': tr.get('gate'),
         'confident': tr.get('confident'), 'rerank': tr.get('rerank'),
         'rerank_ms': (tr.get('stages') or {}).get('rerank_ms')}
    if d.get('error') is not None:
        m['outcome'] = f"http_{d['error']}"
    brief_ids = [u for u, reason in d.get('items', []) if reason == 'preprocess']
    m['brief_n'] = len(brief_ids)
    m['brief_pos'] = next((i + 1 for i, u in enumerate(brief_ids) if u in want), None)
    m['brief_pos_any'] = next((i + 1 for i, u in enumerate(brief_ids) if u in want_any), None)
    m['stale_in_brief'] = any(u in stale for u in brief_ids)
    is_brief = pre.get('outcome') in ('ok', 'fallback')
    hit = ev.search(text) if is_brief else None
    m['evidence_in_brief'] = bool(hit)
    m['evidence_at'] = round(hit.start() / max(1, len(text)), 2) if hit else None
    attention_metrics(n, m, tr, text)
    restage(n, m, tr)
    v = m['verdict']
    m['refusal'] = None if v is None or v in VERDICT_OK else v
    return m


def attention_metrics(n, m, tr, text):
    """Иголка — дословный ответ в справке и её источник в выдержках или во «Внимании»."""
    want = {ulid(x) for x in n['expect']}
    want_any = want | {ulid(x) for x in n.get('also', [])}
    attention = {ulid(x.get('id') or x.get('ref') or '') for x in tr.get('attention', [])}
    m['in_attention'] = bool(want_any & attention)
    m['needle'] = m['evidence_in_brief'] and (m['brief_pos_any'] is not None or m['in_attention'])
    if text is not None:
        is_brief = m['outcome'] in ('ok', 'fallback')
        m['in_more'] = (is_brief and m['brief_pos'] is None and not m['in_attention']
                        and any(u in text for u in want))


def control_metrics(d):
    """Мерки контрольного запроса без ожидаемой записи: ложная справка, её разделы и круг."""
    pre, tr, text = d.get('pre') or {}, d.get('trace') or {}, d.get('text') or ''
    outcome = pre.get('outcome')
    if d.get('error') is not None:
        outcome = f"http_{d['error']}"
    stages = tr.get('stages') or {}
    brief = tr.get('brief') or {}
    return {
        'outcome': outcome,
        'brief': outcome in ('ok', 'fallback'),
        'attention': pre.get('attention') or 0,
        'search_hint': bool(brief.get('search_hint')) or bool(re.search(r'(?m)^Поиск:', text)),
        'round': bool((tr.get('round') or {}).get('ran')) or bool(pre.get('round')),
        'tokens': d.get('tokens'), 'wall_ms': d.get('wall_ms'),
        'rerank': tr.get('rerank'), 'rerank_ms': stages.get('rerank_ms'),
    }


def summarize_controls(rows):
    calls = [r['deep'] for r in rows if r.get('deep')]
    brief = [c for c in calls if c['brief']]
    outcomes = {}
    reranks = {}
    for c in calls:
        outcomes[c['outcome']] = outcomes.get(c['outcome'], 0) + 1
        if c.get('rerank'):
            reranks[c['rerank']] = reranks.get(c['rerank'], 0) + 1
    return {
        'queries': len(rows), 'calls': len(calls), 'outcomes': outcomes,
        'briefs': len(brief),
        'attention': sum(1 for c in calls if c['attention']),
        'search_hint': sum(1 for c in calls if c['search_hint']),
        'round': sum(1 for c in calls if c['round']),
        'tokens_p50': pct([c['tokens'] for c in brief], 50),
        'tokens_p95': pct([c['tokens'] for c in brief], 95),
        'wall_ms_p50': pct([c['wall_ms'] for c in calls], 50),
        'wall_ms_p95': pct([c['wall_ms'] for c in calls], 95),
        'rerank': reranks,
        'rerank_ms_p50': pct([c['rerank_ms'] for c in calls if c['rerank'] == 'ok'], 50),
        'rerank_ms_p95': pct([c['rerank_ms'] for c in calls if c['rerank'] == 'ok'], 95),
    }


def attribute(n, m, tr):
    """Trace v2. An unobserved event is never inferred from rank or a different source."""
    m['metrics_version'] = 2
    m['legacy_lost_at'] = m['lost_at']
    ev = re.compile(n['evidence'], re.I)
    wanted = sorted({ulid(x) for x in n['expect'] + n.get('also', [])})
    tr = tr or {}
    verdict = tr.get('verdict') or m.get('verdict')
    paths = []
    for source in wanted:
        candidates = [c for c in tr.get('candidates', []) if ulid(c.get('id', '')) == source]
        keys = {c['n'] for c in candidates}
        ranked = [x for x in tr.get('ranked', []) if x['n'] in keys]
        def match(field, same):
            if tr.get(field) is None:
                return None
            return any(same(x) and ev.search(x['text']) for x in tr[field])
        helper = match('previews', lambda x: x['n'] in keys)
        visible = match('visible', lambda x: ulid(x['id']) == source)
        reason = 'unknown'
        if visible:
            reason = 'visible'
        elif 'candidates' in tr and not keys:
            reason = 'missing'
        elif keys and 'ranked' in tr and not ranked:
            reason = 'extraction'
        elif ranked and not any(ev.search(x.get('excerpt', '')) for x in ranked):
            reason = 'range'
        elif verdict in ('timeout', 'timed_out'):
            reason = 'timeout'
        elif visible is False and helper:
            reason = 'rejected' if 'ordered' in tr and not keys.intersection(tr['ordered']) else 'final_cut'
        elif visible is False and helper is False and tr.get('previews'):
            reason = 'preview_or_direct'
        elif visible is False:
            reason = 'missing'
        paths.append(dict(source=source, candidates=sorted(keys), ranked=[x['n'] for x in ranked],
                          visible_to_helper=helper, visible_to_agent=visible, reason=reason,
                          helper_stage='not_applicable' if tr.get('previews') == [] else
                          ('unknown' if helper is None else 'observed')))
    for key in ('visible_to_helper', 'visible_to_agent'):
        values = [p[key] for p in paths]
        m[key] = True if any(values) else (False if values and None not in values else None)
    m['used_correctly'] = None  # Requires an independently evaluated continuation.
    m['paths'] = paths
    if m['visible_to_agent']:
        m['lost_at'] = '—'
    elif verdict in ('timeout', 'timed_out') and m['visible_to_agent'] is None:
        m['lost_at'] = 'timeout'
    else:
        m['lost_at'] = ','.join(sorted({p['reason'] for p in paths})) or 'unknown'


def restage(n, m, tr):
    """Стадии отбора по трассе (записи expect∪also; «ответ в выдержке» — выдержка такой записи с
    `evidence`) и стадия потери иголки; `m['needle']` уже посчитан. Зовётся и при `--rebuild`
    с каталогом прогона (трассы — частные файлы)."""
    want_any = {ulid(x) for x in n['expect'] + n.get('also', [])}
    ev = re.compile(n['evidence'], re.I)
    if tr:
        cand = {c['n']: ulid(c.get('id') or '') for c in tr.get('candidates', [])}
        hit_n = {k for k, u in cand.items() if u in want_any}
        ranked = tr.get('ranked', [])
        ex_n = {x['n'] for x in ranked if x['n'] in hit_n}
        ex_ev = {x['n'] for x in ranked if x['n'] in hit_n and ev.search(x.get('excerpt') or '')}
        rrf = tr.get('rrf', [])
        m['cand_rank'] = next((i + 1 for i, k in enumerate(rrf) if k in hit_n), None)
        m['ranked_rank'] = next((i + 1 for i, x in enumerate(ranked) if x['n'] in hit_n), None)
        m['excerpt_has_evidence'] = bool(ex_ev)
        m['lists'] = {x['name']: next((i + 1 for i, k in enumerate(x['ranks']) if k in hit_n), None)
                      for x in tr.get('lists', [])}
        m['n_keys'] = len(tr.get('keys', []))
        m['n_must'] = sum(1 for k in tr.get('keys', []) if k.get('must'))
        st = {'cands': bool(hit_n), 'rrf': bool(hit_n & set(rrf[:RRF_TOP])), 'excerpts': bool(ex_n),
              'answer': bool(ex_ev), 'llm_in': bool(ex_ev & set(tr.get('shown', []))),
              'chosen': bool(ex_ev & set(tr.get('chosen', []))), 'brief': m['needle']}
    else:
        st = {s: None for s in STAGES}
        st['brief'] = m['needle']
    m['stages'] = st
    if m['outcome'] in ('off', 'skipped') or str(m['outcome']).startswith('http_'):
        m['lost_at'] = f"не действует ({m['outcome']})"
    elif st.get('brief'):
        m['lost_at'] = '—'
    else:
        # вход модели — справочно: сильную выдержку сервер берёт и без показа модели
        chain = [s for s in STAGES if not (s == 'llm_in' and st.get('chosen'))]
        m['lost_at'] = next((STAGE_TITLE[s] for s in chain if st.get(s) is False), 'нет трассы')
    attribute(n, m, tr)


def summarize(meta, rows, controls=None):
    """Сводка без текста памяти: только числа и id."""
    P = [r for r in rows if r['present']]
    s = {'meta': meta, 'needles': len(rows), 'present': len(P), 'absent': [r['id'] for r in rows if not r['present']]}
    if controls:
        s['control'] = summarize_controls(controls)
    if any('search' in r for r in P):
        rk = [r['search'].get('rank') for r in P if 'search' in r]
        rka = [r['search'].get('rank_any') for r in P if 'search' in r]
        s['search'] = {
            **{f'hit@{k}': sum(1 for x in rk if x and x <= k) for k in (1, 3, 5, 10, 20)},
            **{f'hit_any@{k}': sum(1 for x in rka if x and x <= k) for k in (1, 5, 10, 20)},
            'mrr@20': round(sum(1 / x for x in rk if x) / len(rk), 3) if rk else None,
            'stale_above': sum(1 for r in P if r.get('search', {}).get('stale_above')),
            'n': len(rk), 'wall_ms_p50': pct([r['search'].get('wall_ms') for r in P if 'search' in r], 50)}
    if any('prompt' in r for r in P):
        pr = [r['prompt'] for r in P if 'prompt' in r and 'error' not in r['prompt']]
        s['prompt'] = {
            'n': len(pr), 'hit': sum(1 for x in pr if x.get('pos')),
            'hit_any': sum(1 for x in pr if x.get('pos_any')),
            'needle': sum(1 for x in pr if x.get('needle')),
            'silent': sum(1 for x in pr if not x.get('n_items')),
            'tokens_p50': pct([x.get('tokens') for x in pr], 50), 'tokens_p95': pct([x.get('tokens') for x in pr], 95),
            'collect_ms_p50': pct([x.get('collect_ms') for x in pr], 50),
            'collect_ms_p95': pct([x.get('collect_ms') for x in pr], 95),
            'wall_ms_p50': pct([x.get('wall_ms') for x in pr], 50), 'wall_ms_p95': pct([x.get('wall_ms') for x in pr], 95)}
    calls = [c for r in P for c in r.get('deep', [])]
    # первый повтор: у повтора с тем же входом llama-server берёт кэш префикса — время модели
    # (≈0,3 с против ≈3 с) и сбои шлюза модели у него не те же, что у нового запроса
    first = [r['deep'][0] for r in P if r.get('deep')]
    if calls:
        out = {}
        reranks = {}
        for c in calls:
            out[c['outcome']] = out.get(c['outcome'], 0) + 1
            if c.get('rerank'):
                reranks[c['rerank']] = reranks.get(c['rerank'], 0) + 1
        brief = [c for c in calls if c['outcome'] in ('ok', 'fallback')]
        by_needle = [r for r in P if r.get('deep')]
        lost = {}
        for c in calls:
            lost[c['lost_at']] = lost.get(c['lost_at'], 0) + 1
        s['deep'] = {
            'calls': len(calls), 'outcomes': out,
            'needle': sum(1 for c in calls if c['needle']),
            'needle_all_reps': sum(1 for r in by_needle if all(c['needle'] for c in r['deep'])),
            'needle_any_rep': sum(1 for r in by_needle if any(c['needle'] for c in r['deep'])),
            'needles_run': len(by_needle),
            'id_in_brief': sum(1 for c in calls if c['brief_pos_any'] or c.get('in_attention')),
            'evidence_in_brief': sum(1 for c in calls if c['evidence_in_brief']),
            'in_more_only': sum(1 for c in calls if c['in_more']),
            # запись в справке есть, а дословного ответа в тексте нет: источник его не показал
            'answer_cut': sum(1 for c in calls if (c['brief_pos_any'] or c.get('in_attention'))
                              and not c['evidence_in_brief']),
            'stale_in_brief': sum(1 for c in calls if c['stale_in_brief']),
            'brief_pos_mean': (round(statistics.mean([c['brief_pos_any'] for c in calls if c['brief_pos_any']]), 2)
                               if any(c['brief_pos_any'] for c in calls) else None),
            'evidence_at_p50': pct([c['evidence_at'] for c in calls], 50),
            'brief_tokens_p50': pct([c['tokens'] for c in brief], 50),
            'brief_tokens_p95': pct([c['tokens'] for c in brief], 95),
            'brief_chars_p50': pct([c['chars'] for c in brief], 50),
            'excerpts_p50': pct([c['brief_n'] for c in brief], 50),
            # время — по первым повторам (без кэша префикса модели)
            'wall_ms_p50': pct([c['wall_ms'] for c in first], 50), 'wall_ms_p95': pct([c['wall_ms'] for c in first], 95),
            'seed_ms_p50': pct([c['seed_ms'] for c in first], 50), 'seed_ms_p95': pct([c['seed_ms'] for c in first], 95),
            'model_ms_p50': pct([c['model_ms'] for c in first if c['steps']], 50),
            'model_ms_p95': pct([c['model_ms'] for c in first if c['steps']], 95),
            'model_ms_cached_p50': pct([c['model_ms'] for r in P for c in r.get('deep', [])[1:] if c['steps']], 50),
            'model_calls': sum(1 for c in calls if c['steps']),
            'refusals': sum(1 for c in calls if c['refusal']),
            'refusals_first': f"{sum(1 for c in first if c['refusal'])}/{sum(1 for c in first if c['steps'])}",
            'refusal_kinds': sorted({c['refusal'] for c in calls if c['refusal']}),
            'gate_fail': sum(1 for c in calls if c.get('gate') is False),
            'cand_found': sum(1 for c in calls if c['stages'].get('cands')),
            'rerank': reranks,
            'rerank_ok_share': (reranks.get('ok', 0) / sum(reranks.values())) if reranks else None,
            'rerank_ms_p50': pct([c['rerank_ms'] for c in calls if c.get('rerank') == 'ok'], 50),
            'rerank_ms_p95': pct([c['rerank_ms'] for c in calls if c.get('rerank') == 'ok'], 95),
            'metrics_version': 2,
            'visible_to_agent': sum(c.get('visible_to_agent') is True for c in calls),
            'visibility_unknown': sum(c.get('visible_to_agent') is None for c in calls),
            'lost_at': lost}
    # разрезы по форме запроса и виду записи
    cut = {}
    for key in ('kind', 'record'):
        for v in sorted({r[key] for r in P}):
            g = [r for r in P if r[key] == v]
            row = {'n': len(g)}
            if 'search' in s:
                row['search_hit@5'] = sum(1 for r in g if (r.get('search') or {}).get('rank') and r['search']['rank'] <= 5)
            if 'prompt' in s:
                row['prompt_hit'] = (f"{sum(1 for r in g if (r.get('prompt') or {}).get('pos_any'))} · дословно "
                                     f"{sum(1 for r in g if (r.get('prompt') or {}).get('needle'))}")
            if 'deep' in s:
                cs = [c for r in g for c in r.get('deep', [])]
                row['deep_needle'] = f"{sum(1 for c in cs if c['needle'])}/{len(cs)}"
            cut[f'{key}={v}'] = row
    s['cuts'] = cut
    return s


def report_md(s, rows):
    m = s['meta']
    L = [f"# Иголки справки — {m['label']} ({m['date']})", '',
         f"Сервер {m['server']} (версия {m['version']}, признак preprocess: {m['preprocess_feature']}); "
         f"набор `{m['set']}` ({s['needles']} иголок, есть на сервере {s['present']}); режимы {', '.join(m['modes'])}; "
         f"повторов deep {m['reps']}; профиль {m.get('variant') or 'умолчание сервера'}. "
         f"Только числа и id — тексты памяти в частном каталоге прогона.", '']
    if s['absent']:
        L += [f"Нет на сервере (запись или дословный ответ): {', '.join(s['absent'])}.", '']
    if 'search' in s:
        x = s['search']
        L += ['## Выдача поиска (`POST /search`, top_k 20)', '',
              '| hit@1 | hit@3 | hit@5 | hit@10 | hit@20 | MRR@20 | expect∪also @5 | устаревшая выше |',
              '|---|---|---|---|---|---|---|---|',
              f"| {share(x['hit@1'], x['n'])} | {share(x['hit@3'], x['n'])} | {share(x['hit@5'], x['n'])} | "
              f"{share(x['hit@10'], x['n'])} | {share(x['hit@20'], x['n'])} | {x['mrr@20']} | "
              f"{share(x['hit_any@5'], x['n'])} | {x['stale_above']} |", '']
    if 'prompt' in s:
        x = s['prompt']
        L += ['## Обычные подсказки к запросу (`/recall prompt`)', '',
              '| запись в подсказках | expect∪also | иголка дословно | тишина | токены p50/p95 | сбор, мс p50/p95 |',
              '|---|---|---|---|---|---|',
              f"| {share(x['hit'], x['n'])} | {share(x['hit_any'], x['n'])} | {share(x['needle'], x['n'])} | "
              f"{share(x['silent'], x['n'])} | {x['tokens_p50']}/{x['tokens_p95']} | "
              f"{x['collect_ms_p50']}/{x['collect_ms_p95']} |", '']
    if 'deep' in s and set(s['deep']['outcomes']) <= {'off', 'skipped'}:
        L += ['## Справка препроцессинга (`/recall deep`)', '',
              'Не действует на этом сервере: ' + ', '.join(f'{k} {v}' for k, v in sorted(s['deep']['outcomes'].items()))
              + f" — {m.get('deep_stopped', '')}. Мерки справки — прогоном на сервере с включённым препроцессингом.", '']
    elif 'deep' in s:
        x = s['deep']
        L += ['## Справка препроцессинга (`/recall deep`)', '',
              f"Вызовов {x['calls']}; итоги: " + ', '.join(f'{k} {v}' for k, v in sorted(x['outcomes'].items())) + '.', '',
              '| иголка в справке (вызовы) | во всех повторах | хоть в одном | источник в выдержках/«Внимании» | дословно в тексте | запись есть, ответ вырезан | только «ещё найдено» | устаревшая в справке |',
              '|---|---|---|---|---|---|---|---|',
              f"| {share(x['needle'], x['calls'])} | {share(x['needle_all_reps'], x['needles_run'])} | "
              f"{share(x['needle_any_rep'], x['needles_run'])} | {share(x['id_in_brief'], x['calls'])} | "
              f"{share(x['evidence_in_brief'], x['calls'])} | {x['answer_cut']} | {x['in_more_only']} | {x['stale_in_brief']} |", '',
              '| место выдержки (среднее) | позиция ответа в тексте p50 | выдержек p50 | токены p50/p95 | символов p50 | всего, мс p50/p95 ¹ | отбор, мс p50/p95 ¹ | модель, мс p50/p95 ¹ | модель с кэшем, мс p50 | отказы модели (все · первые) | порог не пройден |',
              '|---|---|---|---|---|---|---|---|---|---|---|',
              f"| {x['brief_pos_mean']} | {x['evidence_at_p50']} | {x['excerpts_p50']} | {x['brief_tokens_p50']}/{x['brief_tokens_p95']} | "
              f"{x['brief_chars_p50']} | {x['wall_ms_p50']}/{x['wall_ms_p95']} | {x['seed_ms_p50']}/{x['seed_ms_p95']} | "
              f"{x['model_ms_p50']}/{x['model_ms_p95']} | {x['model_ms_cached_p50']} | "
              f"{x['refusals']}/{x['model_calls']} · {x['refusals_first']} {x['refusal_kinds'] or ''} | {x['gate_fail']} |", '',
              'Реранк: ' + (', '.join(f'{k} {v}' for k, v in sorted(x['rerank'].items())) or 'нет данных')
              + f"; успел в срок: {x['rerank_ok_share']}; время при rerank=ok, мс p50/p95: "
              + f"{x['rerank_ms_p50']}/{x['rerank_ms_p95']}.", '',
              '¹ По первым повторам: повтор с тем же входом llama-server отвечает из кэша префикса.', '',
              'Где потеряна иголка: ' + ', '.join(f'{k} {v}' for k, v in sorted(x['lost_at'].items())) + '.', '']
    if 'control' in s:
        x = s['control']
        L += ['## Контрольные запросы без ответа в памяти', '',
              f"Запросов {x['queries']}, вызовов {x['calls']}; итоги: "
              + ', '.join(f'{k} {v}' for k, v in sorted(x['outcomes'].items())) + '.', '',
              '| справки | «Внимание» | «Поиск» | корректирующий круг | токены p50/p95 | время, мс p50/p95 |',
              '|---|---|---|---|---|---|',
              f"| {share(x['briefs'], x['calls'])} | {share(x['attention'], x['calls'])} | "
              f"{share(x['search_hint'], x['calls'])} | {share(x['round'], x['calls'])} | "
              f"{x['tokens_p50']}/{x['tokens_p95']} | {x['wall_ms_p50']}/{x['wall_ms_p95']} |", '',
              'Реранк: ' + (', '.join(f'{k} {v}' for k, v in sorted(x['rerank'].items())) or 'нет данных')
              + f"; время при rerank=ok, мс p50/p95: {x['rerank_ms_p50']}/{x['rerank_ms_p95']}.", '']
    L += ['## Разрезы', '', '| разрез | n | поиск hit@5 | подсказки | справка |', '|---|---|---|---|---|']
    for k, v in s['cuts'].items():
        L.append(f"| {k} | {v['n']} | {v.get('search_hit@5', '—')} | {v.get('prompt_hit', '—')} | {v.get('deep_needle', '—')} |")
    L += ['', '## По иголкам', '',
          '| id | вид | запись | есть | поиск | подсказки | справка: итог · место/«В» · дословно · потеря (по повторам) |',
          '|---|---|---|---|---|---|---|']
    for r in rows:
        sr = r.get('search') or {}
        pr = r.get('prompt') or {}
        dp = '; '.join(f"{c['outcome']}·{c['brief_pos_any'] or ('В' if c.get('in_attention') else '—')}·"
                       f"{'да' if c['evidence_in_brief'] else 'нет'}·{c.get('legacy_lost_at','?')}→{c['lost_at']}"
                       for c in r.get('deep', [])) or '—'
        L.append(f"| {r['id']} | {r['kind']} | {r['record']} | {'да' if r['present'] else 'нет'} | "
                 f"{sr.get('rank') or '—'} | {pr.get('pos_any') or '—'} | {dp} |")
    return '\n'.join(L) + '\n'


def run_pair(a, needles, controls, sol, url, api, health):
    """Попеременный прогон m8.4/v2 на одном сервере; отдельные сводки каждого профиля."""
    if [x.strip() for x in a.modes.split(',') if x.strip()] != ['deep']:
        raise SystemExit('--variant both поддерживает только --modes deep')
    variants = ['m8.4', 'v2']
    stamp = dt.datetime.now(dt.timezone.utc).strftime('%Y%m%d-%H%M%S')
    date = dt.datetime.now(dt.timezone.utc).strftime('%Y-%m-%d %H:%M:%S')
    server = url if any(h in url for h in ('127.0.0.1', 'localhost')) else 'рабочий сервер (LAN)'
    metas = {v: {'label': f'{a.label}-{v}', 'date': date, 'server': server,
                 'version': health.get('version'), 'preprocess_feature': 'preprocess' in (health.get('features') or []),
                 'set': pathlib.Path(a.set).relative_to(ROOT).as_posix() if pathlib.Path(a.set).is_relative_to(ROOT) else a.set,
                 'modes': ['deep'], 'reps': a.reps, 'solution': sol, 'variant': v,
                 'controls': len(controls), 'order': 'попеременно, порядок меняется на каждом повторе'}
             for v in variants}
    dirs = {v: pathlib.Path(a.out_dir) / f'{a.label}-{v}-{stamp}' for v in variants}
    for d in dirs.values():
        d.mkdir(parents=True, exist_ok=True)
    pres = presence(api, needles)
    rows = {v: [] for v in variants}
    control_rows = {v: [] for v in variants}
    raw = {v: open(dirs[v] / 'rows.jsonl', 'w', encoding='utf-8', newline='\n') for v in variants}
    slow_run, deep_stopped = 0, None

    for pos, n in enumerate(needles):
        p = pres[n['id']]
        current = {v: {'id': n['id'], 'kind': n['kind'], 'record': n['record'], 'present': p['present'],
                       'expect_found': p['expect_found'], 'stale_found': p['stale_found'], 'deep': []}
                   for v in variants}
        if p['present']:
            for rep in range(a.reps):
                order = variants if (pos + rep) % 2 == 0 else list(reversed(variants))
                for variant in order:
                    d = run_deep(api, n, sol, a.timeout, variant)
                    m = deep_metrics(n, d)
                    current[variant]['deep'].append(m)
                    (dirs[variant] / f"{n['id']}-{rep}.deep.md").write_text(
                        d.get('text') or '', encoding='utf-8', newline='\n')
                    (dirs[variant] / f"{n['id']}-{rep}.trace.json").write_text(
                        json.dumps(d.get('trace'), ensure_ascii=False, indent=1), encoding='utf-8', newline='\n')
                    if m['outcome'] in ('off', 'skipped'):
                        deep_stopped = f"deep: {m['outcome']} ({'; '.join(d.get('warnings') or [])})"
                        break
                    slow_run = slow_run + 1 if (m['model_ms'] or 0) > a.slow_ms else 0
                    if slow_run >= 3:
                        deep_stopped = f'модель занята: 3 ответа подряд дольше {a.slow_ms} мс'
                        break
                    time.sleep(a.pause)
                if deep_stopped:
                    break
        for v in variants:
            rows[v].append(current[v])
            raw[v].write(json.dumps(current[v], ensure_ascii=False) + '\n')
            raw[v].flush()
        print(n['id'], 'есть' if p['present'] else 'НЕТ',
              {v: [(c['outcome'], c['needle']) for c in current[v]['deep']] for v in variants}, flush=True)
        if deep_stopped:
            break
    if not deep_stopped:
        for pos, c in enumerate(controls):
            order = variants if pos % 2 == 0 else list(reversed(variants))
            for variant in order:
                d = run_deep(api, c, sol, a.timeout, variant)
                m = control_metrics(d)
                control_rows[variant].append({'id': c['id'], 'deep': m})
                (dirs[variant] / f"{c['id']}-0.deep.md").write_text(
                    d.get('text') or '', encoding='utf-8', newline='\n')
                (dirs[variant] / f"{c['id']}-0.trace.json").write_text(
                    json.dumps(d.get('trace'), ensure_ascii=False, indent=1), encoding='utf-8', newline='\n')
                if m['outcome'] in ('off', 'skipped'):
                    deep_stopped = f"deep: {m['outcome']} ({'; '.join(d.get('warnings') or [])})"
                    break
                slow_run = slow_run + 1 if (d.get('pre') or {}).get('model_ms', 0) > a.slow_ms else 0
                if slow_run >= 3:
                    deep_stopped = f'модель занята: 3 ответа подряд дольше {a.slow_ms} мс'
                    break
                time.sleep(a.pause)
            print(c['id'], 'контроль', {v: control_rows[v][-1]['deep']['outcome']
                  if len(control_rows[v]) > pos else '—' for v in variants}, flush=True)
            if deep_stopped:
                break
    for f in raw.values():
        f.close()
    res = pathlib.Path(a.results)
    res.mkdir(parents=True, exist_ok=True)
    for v in variants:
        if deep_stopped:
            metas[v]['deep_stopped'] = deep_stopped
        s = summarize(metas[v], rows[v], control_rows[v])
        base = res / f"{dt.date.today().isoformat()}-helper-needles-{a.label}-{v.replace('.', '-')}"
        base.with_suffix('.json').write_text(json.dumps(
            {'summary': s, 'rows': rows[v], 'controls': control_rows[v]}, ensure_ascii=False, indent=1),
            encoding='utf-8', newline='\n')
        base.with_suffix('.md').write_text(report_md(s, rows[v]), encoding='utf-8', newline='\n')
        print('сводка:', base.with_suffix('.md'), '| частные тексты:', dirs[v])
    if deep_stopped:
        print('deep остановлен:', deep_stopped)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    ap.add_argument('--set', default=str(ROOT / 'eval' / 'helper-needles.toml'))
    ap.add_argument('--url')
    ap.add_argument('--token-file')
    ap.add_argument('--solution')
    ap.add_argument('--modes', default='search,prompt,deep')
    ap.add_argument('--reps', type=int, default=2)
    ap.add_argument('--variant', choices=['m8.4', 'v2', 'both'],
                    help='профиль справки; both — m8.4 и v2 попеременно, только --modes deep')
    ap.add_argument('--only', help='id иголок через запятую')
    ap.add_argument('--label', default='run')
    ap.add_argument('--out-dir', default=str(ROOT / '.tmp' / 'helper-v2' / 'runs'))
    ap.add_argument('--results', default=str(ROOT / 'eval' / 'results'))
    ap.add_argument('--pause', type=float, default=0.5, help='пауза между вызовами deep, с')
    ap.add_argument('--slow-ms', type=int, default=15000, help='модель дольше — «занята» (3 раза подряд — стоп)')
    ap.add_argument('--timeout', type=int, default=150, help='срок ответа deep, с')
    ap.add_argument('--rebuild', help='пересобрать сводку из results/<…>.json прошлого прогона, без сервера')
    ap.add_argument('--run-dir', help='с --rebuild: частный каталог того же прогона — стадии заново по трассам')
    a = ap.parse_args()
    if a.rebuild:
        old = json.loads(pathlib.Path(a.rebuild).read_text(encoding='utf-8'))
        if a.run_dir:
            spec = {n['id']: n for n in tomllib.loads(pathlib.Path(a.set).read_text(encoding='utf-8'))['needle']}
            for r in old['rows']:
                for i, m in enumerate(r.get('deep', [])):
                    base = pathlib.Path(a.run_dir) / f"{r['id']}-{i}"
                    f = base.with_suffix('.trace.json')
                    tr = json.loads(f.read_text(encoding='utf-8')) if f.exists() else None
                    if tr is not None:
                        text_file = base.with_suffix('.deep.md')
                        text = text_file.read_text(encoding='utf-8') if text_file.exists() else None
                        attention_metrics(spec[r['id']], m, tr, text)
                    restage(spec[r['id']], m, tr or {})
        controls = old.get('controls', [])
        s = summarize(old['summary']['meta'], old['rows'], controls)
        p = pathlib.Path(a.rebuild)
        p.write_text(json.dumps({'summary': s, 'rows': old['rows'], 'controls': controls}, ensure_ascii=False, indent=1),
                     encoding='utf-8', newline='\n')
        p.with_suffix('.md').write_text(report_md(s, old['rows']), encoding='utf-8', newline='\n')
        print('сводка пересобрана:', p.with_suffix('.md'))
        return
    modes = [x.strip() for x in a.modes.split(',') if x.strip()]
    spec = tomllib.loads(pathlib.Path(a.set).read_text(encoding='utf-8'))
    needles = spec['needle']
    controls = spec.get('control', [])
    if a.only:
        keep = set(a.only.split(','))
        needles = [n for n in needles if n['id'] in keep]
    sol = a.solution or spec['solution']
    url = resolve_url(a.url)
    api = Api(url, resolve_token(url, a.token_file))
    st, h = api.call('GET', 'health', timeout=10)
    if st != 200 or not isinstance(h, dict):
        raise SystemExit(f'health: {st}')
    if a.variant == 'both':
        run_pair(a, needles, controls, sol, url, api, h)
        return
    stamp = dt.datetime.now(dt.timezone.utc).strftime('%Y%m%d-%H%M%S')
    run_dir = pathlib.Path(a.out_dir) / f'{a.label}-{stamp}'
    run_dir.mkdir(parents=True, exist_ok=True)
    meta = {'label': a.label, 'date': dt.datetime.now(dt.timezone.utc).strftime('%Y-%m-%d %H:%M:%S'),
            # адрес удалённого сервера в выдачу не пишется (хосты — только в vault памяти)
            'server': url if any(h_ in url for h_ in ('127.0.0.1', 'localhost')) else 'рабочий сервер (LAN)', 'version': h.get('version'), 'preprocess_feature': 'preprocess' in (h.get('features') or []),
            'set': pathlib.Path(a.set).relative_to(ROOT).as_posix() if pathlib.Path(a.set).is_relative_to(ROOT) else a.set,
            'modes': modes, 'reps': a.reps if 'deep' in modes else 0, 'solution': sol,
            'variant': a.variant, 'controls': len(controls) if 'deep' in modes else 0}
    pres = presence(api, needles)
    rows, control_rows, slow_run, deep_stopped = [], [], 0, None
    raw = open(run_dir / 'rows.jsonl', 'w', encoding='utf-8', newline='\n')
    for n in needles:
        p = pres[n['id']]
        row = {'id': n['id'], 'kind': n['kind'], 'record': n['record'], 'present': p['present'],
               'expect_found': p['expect_found'], 'stale_found': p['stale_found']}
        if p['present']:
            if 'search' in modes:
                sr = run_search(api, n, sol)
                if 'ids' in sr:
                    rank = rank_of(sr['ids'], n['expect'])
                    rank_any = rank_of(sr['ids'], n['expect'] + n.get('also', []))
                    srank = rank_of(sr['ids'], n.get('stale', [])) if n.get('stale') else None
                    row['search'] = {'rank': rank, 'rank_any': rank_any, 'stale_rank': srank,
                                     'stale_above': bool(srank and (rank is None or srank < rank)),
                                     'n': len(sr['ids']), 'wall_ms': sr['wall_ms'], 'degraded': sr['degraded']}
                else:
                    row['search'] = sr
            if 'prompt' in modes:
                pr = run_prompt(api, n, sol)
                if 'ids' in pr:
                    ev = re.compile(n['evidence'], re.I)
                    pos = rank_of(pr['ids'], n['expect'])
                    pos_any = rank_of(pr['ids'], n['expect'] + n.get('also', []))
                    row['prompt'] = {'pos': pos, 'pos_any': pos_any, 'n_items': len(pr['ids']),
                                     'needle': bool(pos_any and ev.search(pr['text'])),
                                     'tokens': pr['tokens'], 'collect_ms': pr['collect_ms'], 'wall_ms': pr['wall_ms']}
                    (run_dir / f"{n['id']}.prompt.md").write_text(pr['text'], encoding='utf-8', newline='\n')
                else:
                    row['prompt'] = pr
            if 'deep' in modes and not deep_stopped:
                row['deep'] = []
                for rep in range(a.reps):
                    d = run_deep(api, n, sol, a.timeout, a.variant)
                    m = deep_metrics(n, d)
                    row['deep'].append(m)
                    (run_dir / f"{n['id']}-{rep}.deep.md").write_text(d.get('text') or '', encoding='utf-8', newline='\n')
                    (run_dir / f"{n['id']}-{rep}.trace.json").write_text(
                        json.dumps(d.get('trace'), ensure_ascii=False, indent=1), encoding='utf-8', newline='\n')
                    if m['outcome'] in ('off', 'skipped'):
                        deep_stopped = f"deep: {m['outcome']} ({'; '.join(d.get('warnings') or [])})"
                        break
                    slow_run = slow_run + 1 if (m['model_ms'] or 0) > a.slow_ms else 0
                    if slow_run >= 3:
                        deep_stopped = f'модель занята: 3 ответа подряд дольше {a.slow_ms} мс'
                        break
                    time.sleep(a.pause)
        rows.append(row)
        raw.write(json.dumps(row, ensure_ascii=False) + '\n')
        raw.flush()
        print(n['id'], 'есть' if p['present'] else 'НЕТ',
              'поиск', (row.get('search') or {}).get('rank'), 'подсказки', (row.get('prompt') or {}).get('pos_any'),
              'deep', [(c['outcome'], c['brief_pos_any'], c['evidence_in_brief'], c['lost_at']) for c in row.get('deep', [])],
              flush=True)
    if 'deep' in modes and not deep_stopped:
        for c in controls:
            d = run_deep(api, c, sol, a.timeout, a.variant)
            m = control_metrics(d)
            control_rows.append({'id': c['id'], 'deep': m})
            (run_dir / f"{c['id']}.deep.md").write_text(d.get('text') or '', encoding='utf-8', newline='\n')
            (run_dir / f"{c['id']}.trace.json").write_text(
                json.dumps(d.get('trace'), ensure_ascii=False, indent=1), encoding='utf-8', newline='\n')
            print(c['id'], 'контроль', m['outcome'], 'справка', m['brief'],
                  'внимание', m['attention'], 'поиск', m['search_hint'], flush=True)
            if m['outcome'] in ('off', 'skipped'):
                deep_stopped = f"deep: {m['outcome']} ({'; '.join(d.get('warnings') or [])})"
                break
            slow_run = slow_run + 1 if (d.get('pre') or {}).get('model_ms', 0) > a.slow_ms else 0
            if slow_run >= 3:
                deep_stopped = f'модель занята: 3 ответа подряд дольше {a.slow_ms} мс'
                break
            time.sleep(a.pause)
    raw.close()
    if deep_stopped:
        meta['deep_stopped'] = deep_stopped
        print('deep остановлен:', deep_stopped)
    s = summarize(meta, rows, control_rows)
    res = pathlib.Path(a.results)
    res.mkdir(parents=True, exist_ok=True)
    base = res / f"{dt.date.today().isoformat()}-helper-needles-{a.label}"
    base.with_suffix('.json').write_text(
        json.dumps({'summary': s, 'rows': rows, 'controls': control_rows}, ensure_ascii=False, indent=1),
                                         encoding='utf-8', newline='\n')
    md = report_md(s, rows)
    base.with_suffix('.md').write_text(md, encoding='utf-8', newline='\n')
    print('сводка:', base.with_suffix('.md'), '| частные тексты:', run_dir)


if __name__ == '__main__':
    sys.exit(main())
