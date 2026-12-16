"""Validate the complete reference-agent experiment without contacting the model."""
import argparse
import json
from pathlib import Path
import re

import dialogue_agent_cache as trial
from dialogue_http import require
from dialogue_workflow import digest


def checked(arm):
    rows = arm['rows']
    trial.validate(rows, arm['scene'])
    for row in rows:
        require(type(row['turn']) is int and type(row['setup']) is bool and type(row['probe']) is bool,
                'invalid turn')
        require(type(row['records']) is int and 0 <= row['records'] <= row['turn'] and
                (arm['mode'] != 'full' or row['records'] == row['turn']), 'invalid history size')
        for key in ('prompt_n', 'cache_n'):
            value = row['usage'].get(key)
            require(value is None or type(value) is int and value >= 0, 'invalid timing counter')
    return rows


def compare(before, after):
    require(len(before) == len(after), 'incomplete pair')
    result = dict(gained=[], lost=[])
    for left, right in zip(before, after, strict=True):
        require((left['turn'], left['probe']) == (right['turn'], right['probe']), 'unmatched pair')
        if left['probe'] and left['exact'] != right['exact']:
            result['gained' if right['exact'] else 'lost'].append(left['turn'])
    return result


def summarize(arms, scenes=trial.SCENES):
    require(tuple(scenes) in (trial.SCENES, trial.CONTINUITY), 'unknown experiment')
    plan = [(scene, i, mode) for i, modes in enumerate((trial.MODES, trial.MODES[::-1]))
            for scene in scenes for mode in modes]
    require([(a['scene'], a['order'], a['mode']) for a in arms] == plan and
            all(type(a['order']) is int for a in arms), 'incomplete or reordered experiment')
    rows = {(a['scene'], a['order'], a['mode']): checked(a) for a in arms}
    by_order = []
    for order in range(2):
        for scene in scenes:
            samples = {m: rows[scene, order, m] for m in trial.MODES}
            require([r['records'] for r in samples['clean']] == [r['records'] for r in samples['columns']],
                    'selection size changed with layout')
            by_order.append(dict(scene=scene, order=order,
                                 totals={m: trial.total(s) for m, s in samples.items()},
                                 cache_reads={m: [[r['turn'], r['usage']['cached']] for r in s
                                                  if not r['setup'] and r['usage']['cached']]
                                              for m, s in samples.items()},
                                 missed={m: [r['turn'] for r in s if r['probe'] and not r['exact']]
                                         for m, s in samples.items()},
                                 clean_vs_full=compare(samples['full'], samples['clean']),
                                 columns_vs_clean=compare(samples['clean'], samples['columns'])))
    totals = {m: trial.total([r for (_, _, mode), turns in rows.items() if mode == m for r in turns])
              for m in trial.MODES}
    order_totals = [{m: trial.total([r for scene in scenes for r in rows[scene, i, m]])
                     for m in trial.MODES} for i in range(2)]
    return dict(by_order=by_order, order_totals=order_totals, totals=totals)


def report(path, server):
    data = json.loads(path.read_bytes())
    model = data['config']['model']
    scenes = tuple(data['config']['scenes'])
    require(re.fullmatch(r'[A-Za-z0-9._-]{1,96}', model), 'invalid model')
    config = dict(synthetic=True, teacher_forced=True, model=model, workflow=digest(trial.__file__),
                  consumer=digest(trial.consumer.__file__), adapter=digest(trial.envelope.__file__),
                  server=digest(server), scenes=list(scenes))
    require(data['config'] == config, 'different trial')
    result = summarize(data['arms'], scenes)
    require(result['totals'] == data['totals'], 'usage mismatch')
    return dict(config=config, source_sha256=digest(path), audit_sha256=digest(__file__), **result)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('input', type=Path)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    result = report(args.input, args.server)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    print(result['totals'])
