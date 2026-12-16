"""Independent labels for xtask dialogue, paired measurements and frozen ranking exports."""
import argparse
import concurrent.futures
import hashlib
import json
import math
from pathlib import Path
import random
import statistics
import subprocess

ROOT = Path(__file__).resolve().parents[2]
EXACT = 'i:01AAAAAAAAAAAAAAAAAAAAAAAA'


def casebook():
    # The runner receives no labels, no answer, no relevance scores.
    for scale in (1, 2, 5):
        for family in ('empty', 'ambiguous', 'continue', 'branch', 'correction', 'joint',
                       'stale', 'failure', 'gap', 'permission', 'revision', 'exact', 'overflow'):
            events, must = [], set()
            query, route, cap = 'schema index', 'hybrid', 640

            def event(key, text, kind='decision', *, seq=None, rev=1, stale=False, status=None,
                      scope='self/root', allowed=True, at=None):
                block = dict(source=key, kind=kind, rev=rev, text=text, stale=stale, status=status, seq=seq)
                events.append(dict(scope=scope, allowed=allowed, at=at or len(events) + 1, block=block))

            event('future', 'schema index', at=2000)
            event('private', 'schema index', scope='other/root')
            event('revoked', 'schema index', allowed=False)
            if family == 'empty':
                query = ('привет', 'thanks', 'совсем другое')[scale // 2]
                route = 'hybrid' if scale == 5 else 'none'
            elif family == 'ambiguous':
                query, route = 'да', 'clarify'
                for key in ('one', 'two'):
                    event(key, 'вариант ' + key, 'task')
                    must.add(key)
            elif family == 'continue':
                query, route = 'продолжай', 'continue'
                event('active', 'index', 'task')
                must.add('active')
            elif family == 'branch':
                event('fork', 'schema index', 'step', scope='self/child', seq=99)
                event('root', 'schema index', 'step', seq=1)
                must.add('root')
            elif family == 'correction':
                query = 'schema ' + 'z' * (1000 * scale) + ' только preview'
                event('rule', 'только preview', 'step', seq=1)
                event('fix', 'preview')
                must.update(('rule', 'fix'))
            elif family == 'joint':
                event('base', 'schema fixed')
                event('exception', 'index mutable', 'warning')
                must.update(('base', 'exception'))
            elif family == 'stale':
                event('expired', 'schema index', stale=True)
                event('actual', 'schema index corrected')
                must.add('actual')
            elif family == 'failure':
                event('failed', 'failure', 'step', seq=1, status='failed')
                event('progress', 'recovery', 'step', seq=2, status='pending')
                must.update(('failed', 'progress'))
            elif family == 'gap':
                event('before', 'не изменять', 'step', seq=1)
                event('after', 'done', 'step', seq=scale * 10)
                must.update(('before', 'after'))
            elif family == 'permission':
                event('old', 'schema index')
                event('old', 'schema index', rev=2, allowed=False)
            elif family == 'revision':
                event('ocr', 'schema')
                event('ocr', 'obsolete', rev=2)
                event('code', 'schema index v3')
                must.add('code')
            elif family == 'exact':
                query, route = EXACT, 'exact'
                event(EXACT, 'identifier only')
                must.add(EXACT)
            elif family == 'overflow':
                cap = 0 if scale == 1 else 250
                event('huge', 'нет ' * 500, 'step', seq=1, status='partial')
            for n in range(12 * scale):
                event('filler' + str(n), 'independent material ' * 3)
            yield (dict(id=f'{family}-{scale}', scope='self/root', cutoff=1000, cap=cap,
                        query=query, events=events), (family, must, route))


def percentile(xs, p):
    return sorted(xs)[math.ceil(len(xs) * p) - 1]


def paired(rows):
    groups = sorted({family for family, _ in rows})
    means = [statistics.mean(value for f, value in rows if f == g) for g in groups]
    rng = random.Random(1214)
    draws = [statistics.mean(rng.choices(means, k=len(means))) for _ in range(2000)]
    return dict(mean=statistics.mean(means), ci95=[percentile(draws, .025), percentile(draws, .975)])


def growth(test_binary, tokenizer):
    """Run only the proxy growth fixture. Keep measured lengths, discard the texts."""
    import tokenizers
    codec = tokenizers.Tokenizer.from_file(str(tokenizer))
    codec.no_truncation()
    codec.no_padding()
    output = subprocess.run([test_binary, 'audit_dialog_growth', '--nocapture'],
                            stdout=subprocess.PIPE, check=True).stdout.decode('utf8')
    results = []
    for line in output.splitlines():
        if 'DIALOGUE_PROBE ' not in line:
            continue
        row = json.loads(line.split('DIALOGUE_PROBE ', 1)[1])
        lengths = {field: dict(bytes=len(row[field].encode()),
                               tokens=len(codec.encode(row[field], add_special_tokens=False).ids))
                   for field in ('pack', 'filtered')}
        results.append(dict(n=row['n'], **lengths))
    if [v['n'] for v in results] != [10, 100, 500]:
        raise ValueError('incomplete growth fixture')
    return dict(tokenizers=tokenizers.__version__, sha256=hashlib.sha256(tokenizer.read_bytes()).hexdigest(),
                special_tokens=False, truncation=False, padding=False, sizes=results)


def coverage_trial(binary):
    """Exhaustive optimum on small inputs. Only terms in this query earn credit."""
    rng = random.Random(1215)
    terms = ('schema', 'backup', 'index', 'tenant', 'version')
    cases = []
    for case in range(120):
        events = []
        for i in range(7):
            keys = rng.sample(terms, rng.randint(1, 4))
            text = ' '.join(keys) + ' ' + '.' * rng.randint(0, 130)
            block = dict(source=str(i), rev=1, seq=None, kind='decision', text=text)
            events.append(dict(scope='local', at=i, allowed=True, block=block))
        cases.append(dict(id=str(case), query=' '.join(terms), scope='local', cutoff=8,
                          events=events, cap=rng.choice([235, 260, 310, 370])))
    data = b''.join(json.dumps(c).encode() + b'\n' for c in cases)
    output = subprocess.run([binary, 'dialogue'], input=data, stdout=subprocess.PIPE, check=True)
    scores = {k: dict(terms=0, bytes=0, best_recall=0, best_both=0)
              for k in ('tail', 'bounded', 'oracle')}
    for c, line in zip(cases, output.stdout.splitlines(), strict=True):
        row = json.loads(line)
        if c['id'] != row['id']:
            raise ValueError('incomplete coverage trial')
        texts = [e['block']['text'] for e in c['events']]
        wrapper = row['full']['bytes'] - len('\n'.join(texts).encode())

        def score(ids):
            body = '\n'.join(texts[int(i)] for i in ids)
            size = wrapper + len(body.encode()) if body else 0
            return len(set(terms).intersection(body.split())), -size

        scores_per_case = [score([i for i in range(len(texts)) if m & (1 << i)])
                           for m in range(1 << len(texts))]
        best = max(s for s in scores_per_case if -s[1] <= c['cap'])
        for arm, totals in scores.items():
            value = best if arm == 'oracle' else score(row[arm]['ids'])
            if -value[1] > c['cap'] or (arm != 'oracle' and -value[1] != row[arm]['bytes']):
                raise ValueError('rendered cost differs from trial')
            totals['terms'] += value[0]
            totals['bytes'] -= value[1]
            totals['best_recall'] += value[0] == best[0]
            totals['best_both'] += value == best
    return dict(cases=len(cases), dataset_sha256=hashlib.sha256(data).hexdigest(), arms=scores)


def evaluate(binary, repeats):
    if repeats < 1:
        raise ValueError('positive repeats required')
    cases, labels = zip(*casebook())
    data = b''.join(json.dumps(c, ensure_ascii=False).encode() + b'\n' for c in cases)

    def replay(_):
        output = subprocess.run([binary, 'dialogue'], input=data * repeats,
                                stdout=subprocess.PIPE, check=True).stdout
        rows = [json.loads(line) for line in output.splitlines()]
        if [r['id'] for r in rows] != [c['id'] for c in cases] * repeats:
            raise ValueError('incomplete replay')
        return rows

    timings = {}
    reference = None
    for workers in (1, 4, 8):
        with concurrent.futures.ThreadPoolExecutor(workers) as pool:
            batches = list(pool.map(replay, range(workers)))
        times = []
        for batch in batches:
            times.extend(r.pop('ns') / 1000 for r in batch)
            if reference is None:
                reference = batch[:len(cases)]
            if batch != reference * repeats:
                raise ValueError('non-deterministic replay')
        timings[workers] = dict(n=len(times), p50_us=percentile(times, .5), p95_us=percentile(times, .95))
    result = dict(dataset_sha256=hashlib.sha256(data).hexdigest(), cases=len(cases), selector=timings,
                  errors=[], independent_task_success=None)
    for arm in ('full', 'tail', 'bounded'):
        count, needed, total, excess, empty, overflow = 0, 0, 0, 0, 0, 0
        for row, (family, must, route) in zip(reference, labels):
            ids = set(row[arm]['ids'])
            total += row[arm]['bytes']
            excess += len(ids - must)
            if family != 'overflow' and must:
                needed += 1
                count += int(must <= ids)
            if family in ('empty', 'permission'):
                empty += int(not ids)
            if arm == 'bounded':
                cost = row['cost']
                rejected = cost['required_overflow']
                overflow += int(rejected)
                if (ids != must or row['route'] != route or rejected != (family == 'overflow')
                        or (not rejected and not row[arm]['bytes'] == cost['total'] <= cost['cap'])
                        or (family == 'gap' and not row['coverage']['gaps'])):
                    result['errors'].append(row['id'])
        result[arm] = dict(complete=count, needed=needed, bytes=total, extra_blocks=excess,
                           empty_controls=empty, overflow=overflow)
    for base in ('tail', 'full'):
        pairs = [(f, row['bounded']['bytes'] - row[base]['bytes'])
                 for row, (f, _, _) in zip(reference, labels) if f != 'overflow']
        outcomes = [(must <= set(r[base]['ids']), must <= set(r['bounded']['ids']))
                    for r, (_, must, _) in zip(reference, labels) if must]
        result[base]['delta_bytes'] = paired(pairs)
        result[base]['fixed'] = outcomes.count((False, True))
        result[base]['broken'] = outcomes.count((True, False))
    return result


def archives():
    """Only legacy aggregates survive in checked-in reports. Never infer visibility from rank."""
    out = {}
    for path in sorted((ROOT / 'eval/results').glob('2026-12-13-helper-needles-snap-*choice-floor-*.json')):
        doc = json.loads(path.read_text(encoding='utf-8-sig'))
        rows = [row for row in doc['rows'] if row['present']]
        runs = [r for row in rows for r in row['deep']]
        controls = [row['deep'] for row in doc['controls'] if row.get('deep')]
        out[doc['summary']['meta']['label']] = dict(
            present=len(rows), calls=len(runs), legacy_stable=sum(
                bool(row['deep']) and all(r['needle'] for r in row['deep']) for row in rows),
            tokens=sum(r['tokens'] for r in runs), helper_tokens=sum(r['model_tokens'] for r in runs),
            controls=len(controls), control_briefs=sum(bool(r['brief']) for r in controls),
            visible_to_agent=None, visible_to_helper=None,
            sample={row['id']: [dict(legacy=r['lost_at'], verdict=r.get('verdict'), rank=r.get('ranked_rank'),
                                     timeout=r.get('verdict') in ('timeout', 'timed_out')) for r in row['deep']]
                    for row in rows if row['id'] in ('n30', 'n31', 'n51', 'n56', 'n57', 'n58')})
    return out


def paired_search(documents):
    """Use metrics scored by xtask, preserving its relevance and tie policy."""
    arms, scores = {}, {}
    signature = None
    for doc in documents:
        info = doc['info']
        arm = info['mode']
        by_id = {q['id']: q for q in doc['queries']}
        if (arm in scores or not by_id or len(by_id) != info['queries']
                or len(doc['queries']) != len(by_id)):
            raise ValueError('duplicate mode or incomplete queries')
        trial = (info['corpus_fingerprint'], info['queries_fingerprint'],
                 sorted((k, row['expect']) for k, row in by_id.items()))
        if signature is not None and signature != trial:
            raise ValueError('unpaired query sets')
        signature = trial
        scores[arm] = by_id
        arms[arm] = dict(info=info, overall=doc['metrics']['overall'], disjoint=doc['metrics']['disjoint'],
                         by_kind={k: v['ndcg10']['mean'] for k, v in doc['metrics']['by_kind'].items()})
    comparisons = {}
    for previous, candidate in zip(list(scores), list(scores)[1:]):
        rng = random.Random(1214)
        keys = sorted(scores[previous])
        delta = [scores[candidate][k]['metrics']['ndcg10'] - scores[previous][k]['metrics']['ndcg10']
                 for k in keys]
        draws = [sum(rng.choices(delta, k=len(delta))) / len(delta) for _ in range(2000)]
        comparisons[candidate] = dict(baseline=previous, ndcg10_delta=statistics.mean(delta),
                                      ci95=[percentile(draws, .025), percentile(draws, .975)],
                                      improved=sum(x > 1e-10 for x in delta), worse=sum(x < -1e-10 for x in delta),
                                      regressions=[dict(id=k, delta=x) for x, k in sorted(zip(delta, keys))
                                                   if x < -1e-10])
        # A document hit can hide a regression in the actual supporting passage.
        passages = []
        for key in keys:
            a, b = scores[previous][key], scores[candidate][key]
            x, y = (row['metrics'].get('chunk_recall5') for row in (a, b))
            if (x is None) != (y is None):
                raise ValueError('unpaired passage labels')
            if x is None:
                continue
            ranks = [next((n for n, hit in enumerate(row['hits'][:5], 1)
                           if hit['path'] in row['expect']), None) for row in (a, b)]
            passages.append(dict(id=key, before=x, after=y, document_ranks=ranks))
        if passages:
            comparisons[candidate]['passages'] = dict(
                labeled=len(passages), before=statistics.mean(r['before'] for r in passages),
                after=statistics.mean(r['after'] for r in passages),
                changed=[r for r in passages if r['before'] != r['after']])
    report = dict(arms=arms, paired=comparisons)
    if {'hybrid', 'hybrid+rerank'} <= scores.keys():
        base, reranked = (arms[k]['info'] for k in ('hybrid', 'hybrid+rerank'))
        if (base.get('model_id') and all(base.get(k) == reranked.get(k) for k in
                                        ('model_id', 'server_config', 'sets', 'git', 'device'))):
            report['exploratory_route'] = route_replay(scores['hybrid'], scores['hybrid+rerank'])
    return report


def route_replay(hybrid, reranked):
    """Offline only. The decision must not look at labels or at reranked hits."""
    skipped, choices = [], []
    for k in sorted(hybrid):
        hits = hybrid[k]['hits']
        clear = (hits and {'fts', 'vector'} <= set(hits[0]['sources'])
                 and hits[0]['score'] > 0
                 and (len(hits) == 1 or hits[0]['score'] >= 1.3 * hits[1]['score']))
        if clear:
            skipped.append(k)
        choices.append((hybrid[k] if clear else reranked[k])['metrics'])
    diff = {k: hybrid[k]['metrics']['ndcg10'] - reranked[k]['metrics']['ndcg10'] for k in skipped}
    means = {metric: statistics.mean(values)
             for metric in ('recall5', 'ndcg10', 'mrr10', 'chunk_ndcg10')
             if (values := [m[metric] for m in choices if m.get(metric) is not None])}
    return dict(margin=1.3, total=len(hybrid), skipped=len(skipped), means=means,
                better=[k for k, d in diff.items() if d > 1e-10],
                worse=[k for k, d in diff.items() if d < -1e-10])


def ranking(rows):
    """Compare frozen top lists for M1..M4. Rows contain only opaque IDs and counts."""
    results, cases, candidates = {}, {}, {}
    stage = None
    for row in rows:
        stage = stage or row['stage']
        if stage not in ('M1', 'M2', 'M3', 'M4') or stage != row['stage']:
            raise ValueError('compare one stage per run')
        if not isinstance(row['order'], list) or not isinstance(row['truth'], list):
            raise ValueError('expected lists of IDs')
        key = (row['snapshot'], row['case'], row['budget'])
        truth, order = frozenset(row['truth']), row['order']
        if (not truth or len(set(order)) != len(order)
                or not all(isinstance(x, str) and x for x in [*order, *truth])):
            raise ValueError('bad labels or duplicate candidates')
        if cases.setdefault(key, truth) != truth:
            raise ValueError('inconsistent labels')
        if row['stage'] in ('M2', 'M3'):
            signature = tuple(sorted(order)) if row['stage'] == 'M2' else tuple(order)
            if candidates.setdefault((key, row['stage']), signature) != signature:
                raise ValueError('changed pool or input ranking')
        arm = results.setdefault(row['arm'], {})
        if key in arm:
            raise ValueError('duplicate trial')
        scores = {f'all@{k}': int(truth <= set(order[:k])) for k in (5, 10, 20, 40)}
        scores['ndcg@10'] = sum((x in truth) / math.log2(i+2) for i, x in enumerate(order[:10])) / sum(
            1 / math.log2(i+2) for i in range(min(10, len(truth))))
        for field in ('latency_ms', 'tokens', 'visible_all', 'success'):
            if field in row:
                scores[field] = row[field]
        arm[key] = scores
    if len(results) < 2 or any(set(arm) != set(cases) for arm in results.values()):
        raise ValueError('unpaired arms')
    return {name: {metric: statistics.mean(s[metric] for s in arm.values())
                   for metric in set.intersection(*(set(s) for s in arm.values()))}
            for name, arm in results.items()}


def acceptance(rows, min_groups=30):
    """Paired, task-level holdout. One row per task, no dialogue or provider credentials."""
    groups, seen, critical = {}, set(), 0
    independent = True
    for row in rows:
        independent &= row.get('simulation', False) is False and row.get('independent', True) is True
        if not row['group'] or not row['task'] or not isinstance(row['no_need'], bool):
            raise ValueError('missing task, group or control label')
        if row['task'] in seen or row['split'] != 'holdout':
            raise ValueError('duplicate task or non-holdout')
        seen.add(row['task'])
        a, b = row['baseline'], row['candidate']
        for arm in (a, b):
            if (not isinstance(arm['success'], bool) or not isinstance(arm['critical'], bool)
                    or any(type(arm[k]) is not int or arm[k] < 0 for k in
                           ('fresh', 'extra', 'helper', 'reads', 'latency_ms'))):
                raise ValueError('invalid observations')
        critical += int(b['critical'])
        groups.setdefault(row['group'], []).append((a, b, row['no_need']))
    if not groups:
        raise ValueError('empty trial')

    def score(pairs):
        previous, current, controls = zip(*pairs)
        def total(rows, key):
            return sum(r[key] for r in rows)
        def ratio(x, y):
            return x / y if y else None
        before, after = total(previous, 'success'), total(current, 'success')
        return dict(delta=(after-before)/len(pairs),
                    # Cost per completion is undefined if either arm never
                    # completed a task, including inside a bootstrap draw.
                    cost=(ratio(total(current, 'fresh')*before, total(previous, 'fresh')*after)
                          if before and after else None),
                    extra=ratio(total(current, 'extra'), total(previous, 'extra')),
                    false_positive=ratio(sum(c and r['extra'] > 0 for c, r in zip(controls, current)), sum(controls)))

    pool = list(groups.values())
    flattened = [item for group in pool for item in group]
    estimate = score(flattened)
    rng = random.Random(1214)
    draws = [score([p for group in rng.choices(pool, k=len(pool)) for p in group]) for _ in range(2000)]
    intervals = {}
    for k in estimate:
        values = [d[k] for d in draws]
        intervals[k] = None if None in values else [percentile(values, .025), percentile(values, .975)]
    # Resampling identical paired outcomes always gives [0, 0]. Under the
    # null of no observed regressions, also bound the probability that a
    # fresh independent group contains any regression (exact binomial).
    broken = sum(a['success'] and not b['success'] for a, b, _ in flattened)
    fixed = sum(not a['success'] and b['success'] for a, b, _ in flattened)
    zero_upper = 1 - .025 ** (1 / len(pool)) if not broken else None
    if not broken:
        intervals['delta'][0] = min(intervals['delta'][0], -zero_upper)
    # Compare complete episodes under the same load, including failed attempts.
    # Keep an integer threshold to avoid rounding at the 5% boundary.
    p95 = [percentile([pair[i]['latency_ms'] for pair in flattened], .95) for i in (0, 1)]
    result = 'undetermined'
    if critical:
        result = 'stop'
    elif not independent:
        result = 'undetermined'
    elif not any(b['success'] for _, b, _ in flattened):
        result = 'hold'
    elif (len(pool) >= min_groups and all(intervals.values()) and all(p95)
          and (broken or (zero_upper < .02 and len({len(group) for group in pool}) == 1))
          and len({g for g, pairs in groups.items() if any(item[2] for item in pairs)}) >= min_groups):
        result = 'eligible' if (estimate['delta'] >= 0 and intervals['delta'][0] > -.02
                                and estimate['cost'] <= .85 and intervals['cost'][1] < 1
                                and estimate['extra'] <= .70 and estimate['false_positive'] <= .10
                                and p95[1] * 100 <= p95[0] * 105) else 'hold'
    totals = []
    for i in (0, 1):
        counts = {k: sum(p[i][k] for p in flattened)
                  for k in ('success', 'fresh', 'helper', 'reads', 'latency_ms')}
        totals.append(dict(counts, p95_ms=p95[i]))
    return dict(tasks=len(seen), groups=len(pool), critical=critical, fixed=fixed, broken=broken,
                control_groups=sum(any(p[2] for p in group) for group in pool),
                need_groups=sum(any(not p[2] for p in group) for group in pool),
                zero_regression_group_upper=zero_upper, estimate=estimate, ci95=intervals,
                baseline=totals[0], candidate=totals[1], decision=result)


def client_acceptance(rows):
    """Keep clients separate. Only explicitly labelled independent observations count."""
    by_agent = {'codex': [], 'kimi-code': []}
    for row in rows:
        agent = row.get('agent')
        if agent not in by_agent:
            raise ValueError('expected agent codex or kimi-code')
        if row.get('simulation') is not False or row.get('independent') is not True:
            raise ValueError('expected independent, non-simulated episodes')
        by_agent[agent].append(row)
    reports = {agent: acceptance(data) if data else
               dict(tasks=0, groups=0, control_groups=0, need_groups=0, decision='undetermined')
               for agent, data in by_agent.items()}
    for report in reports.values():
        if report['decision'] == 'eligible' and not report['need_groups']:
            report['decision'] = 'undetermined'
    decisions = {r['decision'] for r in reports.values()}
    verdict = next(d for d in ('stop', 'hold', 'undetermined', 'eligible') if d in decisions)
    return dict(clients=reports, decision=verdict)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', type=Path)
    parser.add_argument('--repeats', type=int, default=20)
    parser.add_argument('--proxy-test', type=Path)
    parser.add_argument('--tokenizer', type=Path)
    parser.add_argument('--search', type=Path, action='append', default=[])
    parser.add_argument('--ranking', type=Path)
    episodes = parser.add_mutually_exclusive_group()
    episodes.add_argument('--episodes', type=Path)
    episodes.add_argument('--client-episodes', type=Path)
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    report = {}
    if bool(args.proxy_test) != bool(args.tokenizer):
        parser.error('specify --proxy-test and --tokenizer together')
    if args.proxy_test:
        report['growth'] = growth(args.proxy_test.resolve(), args.tokenizer.resolve())
    if args.binary:
        report['synthetic'] = evaluate(args.binary.resolve(), args.repeats)
        report['coverage_trial'] = coverage_trial(args.binary.resolve())
    if args.search:
        report['search'] = paired_search(json.loads(p.read_text('utf-8-sig')) for p in args.search)
    if args.episodes:
        report['acceptance'] = acceptance(json.loads(line) for line in args.episodes.read_text('utf8').splitlines())
    if args.client_episodes:
        with args.client_episodes.open(encoding='utf-8-sig') as f:
            report['acceptance'] = client_acceptance(json.loads(line) for line in f)
    if args.ranking:
        report['ranking'] = ranking(json.loads(line) for line in args.ranking.read_text('utf8').splitlines())
    elif not args.client_episodes:
        report['historical'] = archives()
    text = json.dumps(report, ensure_ascii=False, sort_keys=True, indent=2)
    if args.output:
        args.output.resolve().write_text(text + '\n', encoding='utf8', newline='\n')
    else:
        print(text)
    if report.get('synthetic', {}).get('errors') or report.get('acceptance', {}).get('decision', 'eligible') != 'eligible':
        raise SystemExit(1)
