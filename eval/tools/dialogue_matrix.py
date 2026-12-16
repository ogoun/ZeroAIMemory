"""Paired quality transitions, evidence coverage and costs of a single build."""
import argparse
import json
from pathlib import Path

from dialogue_clean_report import compare, require
from dialogue_holdout_live import FROZEN
from dialogue_paired import CASES, COUNTS, FIELD_CASES, aggregate
from dialogue_roster_live import FROZEN as ROSTER
from dialogue_series import CLIENTS, MODES, SCENES, summarize, validate
from dialogue_workflow import digest


GROUPS = dict(development=SCENES, regression=('roster',), holdout=('freight', 'venue'))
ALL = sum(GROUPS.values(), ())


def pair_stats(pair, scene, order):
    """Report only probes as quality transitions. Keep every measured turn for cost."""
    count, probes, _ = (FIELD_CASES | CASES)[scene]
    for mode in MODES:
        validate(pair[mode], scene)
    proof = pair['evidence']
    rows = proof if scene == 'roster' else proof['rows']
    require([r['turn'] for r in rows] == list(range(1, count+1)), 'incomplete coverage')
    normal, clean = (set(pair[m]['missed']).intersection(probes) for m in MODES)
    result = dict(scene=scene, order=order, gained=sorted(normal-clean), lost=sorted(clean-normal),
                  both_wrong=sorted(normal & clean), unverified=[], changed=[], missing=[],
                  extra_sources=0, neighbors=0, checked=0, formats=[])
    for r in rows:
        turn = r['turn']
        require(type(r['proven']) is bool, 'invalid proof')
        if not r['proven']:
            result['unverified'].append(turn)
            continue
        if not r['unchanged']:
            result['changed'].append(turn)
        if 'format_from' in r:
            require(r['format_from'] == turn-1 and str(turn-1) not in r['sources']
                    and r['format_bytes'] > 0, 'format counted as fact')
            result['formats'].append(turn)
        if 'missing' in r:
            result['checked'] += 1
            if r['missing']:
                result['missing'].append(turn)
            result['neighbors'] += r['neighbors']
            result['extra_sources'] += len(r['extra' if scene == 'roster' else 'extra_sources'])
        else:
            require(turn not in probes, 'missing probe annotation')
    return result


def group(agent, docs, scenes):
    pairs, checks = [], []
    for scene in scenes:
        case = docs[scene]['agents'][agent]
        require(len(case['pairs']) == 2, 'missing order')
        for mode in MODES:
            total = case['total' if scene in SCENES else 'totals'][mode]
            require(aggregate([p[mode] for p in case['pairs']]) == {k: total[k] for k in COUNTS},
                    'incorrect totals')
        for order, pair in enumerate(case['pairs'], 1):
            pairs.append(pair)
            checks.append(pair_stats(pair, scene, order))
    result = compare(*(aggregate([p[m] for p in pairs]) for m in MODES))
    result['by_order'] = [compare(*(aggregate([p[m] for p in pairs[i::2]]) for m in MODES))
                          for i in range(2)]
    result['checks'] = checks
    totals = {k: sum(len(c[k]) for c in checks) for k in
              ('gained', 'lost', 'both_wrong', 'unverified', 'missing', 'changed', 'formats')}
    totals.update({k: sum(c[k] for c in checks) for k in ('extra_sources', 'neighbors', 'checked')})
    totals['skipped'] = sum(len(p['clean']['skipped']) for p in pairs)
    require(result['clean']['solved'] - result['normal']['solved'] == totals['gained'] - totals['lost'],
            'inconsistent paired outcomes')
    result['counts'] = totals
    return result


def report(paths):
    require(len(paths) == len(ALL), 'need seven files in scenario order')
    docs = dict(zip(ALL, (json.loads(p.read_bytes()) for p in paths), strict=True))
    summarize([docs[s] for s in SCENES])
    ref = docs[SCENES[0]]
    for scene, doc in docs.items():
        require(doc['synthetic'] and doc['build'] == ref['build'] and set(doc['agents']) == set(CLIENTS)
                and all(doc['agents'][a]['client'] == ref['agents'][a]['client'] for a in CLIENTS),
                'different build or client')
        if scene == 'roster':
            require(doc['roster_sha256'] == ROSTER, 'different regression fixture')
        else:
            require(doc['scene'] == scene and doc['audit_sha256'] == ref['audit_sha256'], 'different audit')
            if scene in GROUPS['holdout']:
                require(doc['held_out'] and doc['fixture_sha256'] == FROZEN, 'different holdout')
    return dict(synthetic=True, setup_excluded=True, build=ref['build'], workflow=digest(__file__),
                sources={s: digest(p) for s, p in zip(ALL, paths, strict=True)},
                agents={a: dict(client=ref['agents'][a]['client'],
                                **{g: group(a, docs, names) for g, names in GROUPS.items()},
                                overall=group(a, docs, ALL)) for a in CLIENTS})


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('paths', type=Path, nargs=len(ALL), help=' '.join(ALL))
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    result = report(args.paths)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    for agent, item in result['agents'].items():
        print(agent, item['overall']['counts'], item['overall']['change_percent'])
