"""Verify an AB/BA matrix and separate recall, unrelated turns and task updates."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
from statistics import median

from dialogue_clean_report import FIELDS, compare, require
from dialogue_eval import percentile

# Turn numbers start at one after registration. Freeze expectations separately
# from the client driver. The setup, acknowledgements and arithmetic are not probes.
CASES = {
    'short': (3, [2], [3]),
    'long': (8, [7], [8]),
    'protected': (8, [7], [8]),
    'switch': (7, [3, 4, 6, 7], [5]),
    'detour1': (3, [3], [2]),
    'detour4': (6, [6], [2, 3, 4, 5]),
    'bridge': (7, [4, 7], [6]),
    'update': (5, [3, 5], [4]),
}
GROUPS = {'original': ['short', 'long', 'switch', 'protected'],
          'same_information': [k for k in CASES if k != 'update'], 'external': ['update']}
FIELD_CASES = {'archive': (7, [4, 5, 6, 7], []), 'manifest': (7, [3, 5, 7], [4]),
               'handover': (10, [4, 8, 9, 10], [7]),
               'dispatch': (11, [4, 6, 8, 9, 10, 11], [3]),
               'transfer': (16, [5, 6, 8, 9, 12, 14, 15, 16], [3]),
               'festival': (16, [5, 7, 9, 10, 12, 14, 15, 16], [3]),
               'roster': (12, [6, 8, 10, 11, 12], [3]),
               'freight': (10, [6, 7, 8, 9, 10], [3]),
               'venue': (11, [6, 8, 10, 11], [3]),
               'edition': (12, [6, 8, 10, 11, 12], [3]),
               'permits': (13, [7, 8, 11, 12, 13], [3]),
               'migration': (15, [4, 6, 10, 11, 12, 13, 14, 15], [3])}
MODES = ('normal', 'memory')
COUNTS = (*FIELDS, 'input', 'total', 'turns', 'exact', 'probes', 'solved', 'abstained',
          'independent_fresh', 'independent_count', 'return_fresh', 'return_count')


def aggregate(arms):
    return {k: sum(arm[k] for arm in arms) for k in COUNTS}


def summarize(arm, scene, clean):
    count, probes, independent = FIELD_CASES[scene] if scene in FIELD_CASES else CASES[scene]
    turns = arm['turns']
    require(len(turns) == count + 1 and turns[0]['setup'] and turns[0]['exact'], 'bad setup')
    rows = turns[1:]
    require([i for i, t in enumerate(rows, 1) if t['probe']] == probes and
            [i for i, t in enumerate(rows, 1) if t['independent']] == independent, 'bad labels')
    require(all(t['matched'] and t['status'] == 200 and not t['calls'] and
                all(type(t['usage'][k]) is int and t['usage'][k] >= 0 for k in FIELDS)
                for t in rows), 'invalid client or usage')
    require(not (arm['overflow'] or arm['v2'] or arm['fallback']), 'unexpected path')
    skipped = arm.get('skipped', [])
    require(arm['receipts'] == (count - len(skipped) if clean else 0), 'missing receipt')
    totals = {k: sum(t['usage'][k] for t in rows) for k in FIELDS}
    totals['input'] = totals['input_fresh'] + totals['cache_read'] + totals['cache_write']
    fresh = [t['usage']['input_fresh'] for t in rows]
    returns = [i + 1 for i in independent if i + 1 in probes]
    totals.update(total=totals['input'] + totals['output'], turns=count, exact=sum(t['exact'] for t in rows),
                  probes=len(probes), solved=sum(rows[i - 1]['exact'] for i in probes),
                  abstained=sum(t.get('abstained', False) for t in rows),
                  independent_count=len(independent), independent_fresh=sum(fresh[i - 1] for i in independent),
                  return_count=len(returns), return_fresh=sum(fresh[i - 1] for i in returns),
                  fresh_by_turn=fresh, missed=[i for i, t in enumerate(rows, 1) if not t['exact']],
                  passed=arm['passed'])
    if scene == 'update':
        require(all(rows[i-1]['recovered'] == rows[i-1]['exact'] and not (
            rows[i-1]['recovered'] and rows[i-1]['abstained']) for i in probes), 'bad task labels')
    else:
        require(totals['abstained'] == 0, 'unexpected abstention')
    if not clean:
        return totals
    require(arm['receipts'] == arm['clean'] == len(arm['retained']) == len(arm['trace']), 'bad trace')
    totals.update(receipts=arm['receipts'], skipped=skipped)
    if skipped:
        require(not arm['passed'], 'unexpected skipped pass')
        return totals  # an epoch file may describe a previous turn
    packets = [t['packet'] for t in rows]
    trace = arm['trace']
    require(all(packets) and all(t['retained'] == kept and len(p['table_lines']) == t['excerpts']
                                 for p, t, kept in zip(packets, trace, arm['retained'])), 'stale epoch')
    sizes = [p['size'] for p in packets]
    empty = all(not sizes[i - 1] and not arm['retained'][i - 1] for i in independent)
    require(not arm['passed'] or empty, 'unexpected independent context')
    totals.update(retained=arm['retained'], packet_bytes=sizes, independent_empty=empty,
                  table_lines=[p['table_lines'] for p in packets],
                  packed_rows=[p['rows'] + p['selected_records'] for p in packets],
                  prefix_bytes=[t['prefix_bytes'] for t in trace],
                  history_bytes=[t['history_bytes'] for t in trace],
                  kept_bytes=[t['kept_bytes'] for t in trace], ms=[t['ms'] for t in trace])
    return totals


def read_case(path, agent, scene, paired=True):
    data = path.read_bytes()
    raw = json.loads(data)
    expected_flags = dict(long_history=scene in ('long', 'protected'), constrained=scene == 'protected',
                          switching=scene == 'switch', bridge=scene == 'bridge', task_update=scene == 'update',
                          detour=int(scene[-1]) if scene.startswith('detour') else 0)
    require(raw['simulation'] and raw['paired'] is paired and raw['clean'] and
            all(raw[k] == v for k, v in expected_flags.items()) and
            raw.get('fields') == (scene if scene in FIELD_CASES else None) and
            (not raw['long_history'] or raw['batch_rows'] == 160), 'wrong scene')
    acl = raw['acl'][agent]
    require(acl['restored'] and acl['stale_packet_rejected'] and len(acl['revoked']) == 4 and
            all(code in (401, 403, 404) for code in acl['revoked']), 'access checks failed')
    runs = raw['runs']
    result = dict(source_sha256=sha256(data).hexdigest())
    if paired:
        require(list(runs) == [f'{agent}-{mode}-{index}' for index, order in enumerate((MODES, MODES[::-1]), 1)
                               for mode in order], 'expected Normal/Clean then Clean/Normal')
        result['pairs'] = [compare(*(summarize(runs[f'{agent}-{mode}-{index}'], scene, mode == 'memory')
                                     for mode in MODES)) for index in (1, 2)]
    else:
        require(list(runs) == [f'{agent}-memory-1'], 'expected one clean run')
        result['clean'] = summarize(runs[f'{agent}-memory-1'], scene, True)
    build = dict(driver=raw['script_sha256'], **raw['binary_sha256'])
    require(set(build) == {'driver', 'cli', 'server'} and all(len(h) == 64 for h in build.values()),
            'missing build identity')
    return result, build, raw['versions'][agent]


def delivery(arms):
    ms = [v for a in arms for v in a.get('ms', [])]
    return dict(receipts=sum(a['receipts'] for a in arms),
                skipped=[s for a in arms for s in a['skipped']],
                measured=len(ms), p50_ms=median(ms) if ms else None,
                p95_ms=percentile(ms, .95) if ms else None)


def compare_evidence(before_path, after_path, additional):
    """Keep the per-marker counts separate from client answer quality."""
    data = [path.read_bytes() for path in (before_path, after_path)]
    before, after = map(json.loads, data)
    result = {}
    labels = None
    expected = {} if additional else {f'{name}-{race}': spec[0] for name, spec in CASES.items()
                                     for race in (0, 1)}
    for label, raw, encoded in zip(('before', 'after'), (before, after), data):
        require(raw['synthetic'] and raw.get('additional', False) is additional, 'wrong set')
        obs = raw['observations']
        seen = {r['name']: (r['required'], r['forbidden']) for r in obs}
        require(len(seen) == len(obs) == (12 if additional else 19) and
                (labels is None or labels == seen), 'inconsistent labels')
        labels = seen
        require(all(0 <= r['missing'] <= r['required'] and 0 <= r['extra'] <= r['forbidden']
                    for r in obs), 'invalid marker totals')
        require({k: len(v) for k, v in raw['replay'].items()} == expected, 'incomplete replay')
        result[label] = dict(source_sha256=sha256(encoded).hexdigest(),
                             cases=len(obs), failed=[r['name'] for r in obs if r['extra'] or r['missing']],
                             **{k: sum(r[k] for r in obs) for k in ('required', 'missing', 'forbidden', 'extra')})
    if expected:
        result['changed_turns'] = {
            k: [i for i, (a, b) in enumerate(zip(before['replay'][k], after['replay'][k]), 1) if a != b]
            for k in expected
        }
    return result


def build_report(directory, tag, paired=True):
    order = ['normal_first', 'clean_first'] if paired else ['clean_only']
    result = dict(synthetic=True, setup_excluded=True, order=order, agents={})
    for agent in ('codex', 'kimi-code'):
        cases = {}
        for scene in CASES:
            path = directory / f'{agent}-{scene}-{tag}.json'
            cases[scene], build, version = read_case(path, agent, scene, paired)
            require(result.setdefault('build', build) == build, 'mixed builds')
            require(result['agents'].setdefault(agent, dict(client=version))['client'] == version,
                    'mixed clients')
        group = result['agents'][agent]
        group['cases'] = cases
        if not paired:
            for key, names in GROUPS.items():
                group[key] = aggregate([cases[name]['clean'] for name in names])
            arms = [c['clean'] for c in cases.values()]
            group['delivery'] = delivery(arms)
            group['passed'] = all(a['passed'] for a in arms)
            continue
        for key, names in GROUPS.items():
            pairs = [p for name in names for p in cases[name]['pairs']]
            group[key] = compare(*(aggregate([p[mode] for p in pairs]) for mode in ('normal', 'clean')))
        all_pairs = [p for case in cases.values() for p in case['pairs']]
        group['delivery'] = delivery([p['clean'] for p in all_pairs])
        group['passed'] = all(p[m]['passed'] for m in ['normal', 'clean'] for p in all_pairs)
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--directory', type=Path, required=True)
    parser.add_argument('--tag', required=True)
    parser.add_argument('--clean-only', action='store_true', help='one verification per client and scene, no baseline')
    parser.add_argument('--evidence', nargs=4, type=Path,
                        metavar=('BASE_BEFORE', 'BASE_AFTER', 'EXTRA_BEFORE', 'EXTRA_AFTER'))
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    report = build_report(args.directory, args.tag, not args.clean_only)
    if args.evidence:
        a, b, c, d = args.evidence
        report['evidence'] = dict(base=compare_evidence(a, b, False),
                                  additional=compare_evidence(c, d, True))
    with args.output.open('x', encoding='utf8', newline='\n') as out:
        json.dump(report, out, ensure_ascii=False, indent=2)
        out.write('\n')
    for client, group in report['agents'].items():
        print(client, group['delivery'], group['same_information'])
    raise SystemExit(int(not all(g['passed'] for g in report['agents'].values())))
