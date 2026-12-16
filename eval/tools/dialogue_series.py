"""Recompute the four-scenario comparison using only published numeric reports."""
import argparse
from hashlib import sha256
import json
from pathlib import Path

from dialogue_clean_report import compare, require
from dialogue_paired import CASES, COUNTS, FIELD_CASES, aggregate

SCENES = ('festival', 'transfer', 'migration', 'detour4')
CLIENTS = ('codex', 'kimi-code')
MODES = ('normal', 'clean')


def validate(arm, scene):
    turns, probes, _ = (FIELD_CASES | CASES)[scene]
    missed = arm['missed']
    fresh = arm['fresh_by_turn']
    require(all(type(arm[k]) is int and arm[k] >= 0 for k in COUNTS), 'invalid count')
    require(arm['turns'] == turns and arm['probes'] == len(probes)
            and missed == sorted(set(missed)) and all(type(i) is int and 1 <= i <= turns for i in missed)
            and arm['exact'] == turns - len(missed)
            and arm['solved'] == len(set(probes).difference(missed)), 'inconsistent scores')
    require(len(fresh) == turns and all(type(n) is int and n >= 0 for n in fresh)
            and sum(fresh) == arm['input_fresh']
            and arm['input'] == sum(fresh) + arm['cache_read'] + arm['cache_write']
            and arm['total'] == arm['input'] + arm['output'], 'inconsistent usage')


def summarize(docs):
    require(len(docs) == len(SCENES) and {d.get('scene') for d in docs} == set(SCENES),
            'need one paired result per scene')
    for d in docs:
        require(d['synthetic'] and d['setup_excluded'] and set(d['agents']) == set(CLIENTS)
                and d['build'] == docs[0]['build'] and d['audit_sha256'] == docs[0]['audit_sha256'],
                'incompatible reports')
    result = {}
    for agent in CLIENTS:
        client = docs[0]['agents'][agent]['client']
        pairs = []
        unverified = 0
        for d in docs:
            case = d['agents'][agent]
            require(case['client'] == client and len(case['pairs']) == 2, 'different client or missing order')
            for mode in MODES:
                arms = [p[mode] for p in case['pairs']]
                for arm in arms:
                    validate(arm, d['scene'])
                require(aggregate(arms) == {k: case['total'][mode][k] for k in COUNTS}, 'wrong totals')
            for p in case['pairs']:
                proof = p['evidence']
                require([r['turn'] for r in proof['rows']] == list(range(1, p['clean']['turns'] + 1))
                        and proof['unverified'] == [r['turn'] for r in proof['rows'] if not r['proven']],
                        'inconsistent coverage')
                unverified += len(proof['unverified'])
            pairs.extend(case['pairs'])
        stats = compare(*(aggregate([p[mode] for p in pairs]) for mode in MODES))
        stats['unverified'] = unverified
        stats['fresh_delta_by_order'] = [
            sum(p['clean']['input_fresh'] - p['normal']['input_fresh'] for p in pairs[start::2])
            for start in range(2)]
        result[agent] = stats
    return result


def report(paths):
    data = [path.read_bytes() for path in paths]
    docs = list(map(json.loads, data))
    agents = summarize(docs)
    return dict(synthetic=True, setup_excluded=True, agents=agents,
                sources={d['scene']: sha256(raw).hexdigest() for d, raw in zip(docs, data, strict=True)})


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('paths', type=Path, nargs=4)
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    summary = json.dumps(report(args.paths), indent=2, sort_keys=True)
    if args.output:
        with args.output.open('x', encoding='utf8', newline='\n') as f:
            print(summary, file=f)
    else:
        print(summary)
