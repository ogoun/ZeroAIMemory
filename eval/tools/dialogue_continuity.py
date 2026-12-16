"""One-build nine-scene comparison from numeric reports. Old holdouts are regression."""
import argparse
import json
from pathlib import Path

import dialogue_matrix as matrix
from dialogue_budget import change, paired_growth, paired_checks
from dialogue_clean_report import require
from dialogue_holdout_live import AUTHORITY, checked_fixture
from dialogue_workflow import digest


NEW = ('edition', 'permits')
SCENES = matrix.ALL + NEW


def comparison(previous, current):
    return dict(clean_vs_clean=change(previous['clean'], current['clean']),
                normal_vs_normal=change(previous['normal'], current['normal']),
                paired_saving_gain_pp=paired_growth(previous, current),
                quality_delta={m: current[m]['solved'] - previous[m]['solved'] for m in matrix.MODES})


def report(paths, baseline):
    require(len(paths) == len(SCENES), 'expected nine scenarios')
    old = matrix.report(paths[:len(matrix.ALL)])
    docs = {s: json.loads(p.read_bytes()) for s, p in zip(SCENES, paths, strict=True)}
    ref = docs[SCENES[0]]
    prior = json.loads(baseline.read_bytes())
    require(prior['synthetic'] and prior['setup_excluded'] and tuple(prior['sources']) == matrix.ALL
            and set(prior['agents']) == set(matrix.CLIENTS), 'different regression suite')
    for s in NEW:
        checked_fixture(s)
        d = docs[s]
        require(d['synthetic'] and d['scene'] == s and d['held_out'] and d['fixture_sha256'] == AUTHORITY
                and d['build'] == ref['build'] and d['audit_sha256'] == ref['audit_sha256']
                and d['workflow'] == docs['venue']['workflow'] == docs['freight']['workflow']
                and set(d['agents']) == set(matrix.CLIENTS)
                and all(d['agents'][a]['client'] == ref['agents'][a]['client'] for a in matrix.CLIENTS),
                'different fixture, build or client')
    result = dict(synthetic=True, setup_excluded=True, workflow=digest(__file__), matrix=digest(matrix.__file__),
                  build=ref['build'], baseline=digest(baseline),
                  trials={a: {s: docs[s]['agents'][a]['source_sha256'] for s in SCENES}
                          for a in matrix.CLIENTS},
                  sources={s: digest(p) for s, p in zip(SCENES, paths, strict=True)}, agents={})
    for a in matrix.CLIENTS:
        client = old['agents'][a]['client']
        regression = old['agents'][a]['overall']
        new = matrix.group(a, docs, NEW)
        total = matrix.group(a, docs, SCENES)
        base = prior['agents'][a]['overall']
        require(prior['agents'][a]['client'] == client and
                all(base[m][k] == regression[m][k] for m in matrix.MODES for k in ('turns', 'probes')),
                'incompatible baseline')
        for mode in matrix.MODES:
            for field in matrix.COUNTS:
                require(total[mode][field] == new[mode][field] + regression[mode][field], 'bad group totals')
        result['agents'][a] = dict(client=client, regression=regression, new=new,
                                   regression_change=comparison(base, regression),
                                   gates=dict(new_pooled=paired_checks(new['normal'], new['clean']),
                                              new_by_order=[paired_checks(p['normal'], p['clean'])
                                                            for p in new['by_order']],
                                              coverage=not any(total['counts'][k] for k in
                                                               ('skipped', 'unverified', 'missing', 'changed')),
                                              no_lost_answers=total['counts']['lost'] == 0),
                                   overall={k: v for k, v in total.items() if k != 'checks'})
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('paths', type=Path, nargs=len(SCENES), help=' '.join(SCENES))
    parser.add_argument('--baseline', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    result = report(args.paths, args.baseline)
    with args.output.open('x', encoding='utf8', newline='\n') as out:
        json.dump(result, out, indent=2)
        out.write('\n')
    for name, row in result['agents'].items():
        print(name, row['overall']['counts'], row['overall']['change_percent'])
