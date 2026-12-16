"""Verify the frozen dispatch labels against two independent measurement paths."""
import argparse
import json
from pathlib import Path

from dialogue_clean_report import require
import dialogue_dispatch as scenario
from dialogue_workflow import digest


def summarize(evidence, tokens):
    fixture = digest(scenario.__file__)
    require(evidence['synthetic'] and tokens['synthetic'] and tokens['unit'] == 'tokenized_json'
            and fixture == evidence['fixture_sha256'] == tokens['fixture_sha256']
            and evidence['server_sha256'] == tokens['server'], 'mixed trial')
    checks = list(scenario.requirements())
    rows, obs = tokens['cases']['dispatch'], evidence['observations']
    require(len(rows) == len(scenario.PURPOSES) and len(obs) == len(checks), 'incomplete trial')
    for turn, row in enumerate(rows, 1):
        ids = row['selected']
        require(all(type(i) is int and 1 <= i <= turn for i in ids) and
                ids == sorted(set(ids)), 'invalid source order')
    totals = {}
    for kind in ('history', 'clean', 'catalog', 'id_first', 'id_last'):
        for r in rows:
            v = r[kind]
            require(all(type(v[k]) is int for k in ('tokens', 'last', 'best')) and v['tokens'] > 0 and
                    0 <= v['best'] <= v['last'] <= v['tokens'], 'invalid token totals')
        totals[kind] = {k: sum(row[kind][k] for row in rows) for k in ('tokens', 'last', 'best')}
    require(totals == tokens['totals'], 'incorrect totals')
    results = []
    for (n, must, avoid), r in zip(checks, obs):
        ids = r['selected']
        require(all(type(r[k]) is int for k in ('name', 'required', 'forbidden', 'missing', 'extra', 'size')) and
                r['name'] == n and len(must) == r['required'] and len(avoid) == r['forbidden'] and
                0 <= r['missing'] <= len(must) and 0 <= r['extra'] <= len(avoid) and
                r['size'] >= 0 and bool(r['size']) == bool(ids) and
                all(type(i) is int and 0 <= i < n for i in ids) and
                [i + 1 for i in ids] == rows[n - 1]['selected'], 'selection mismatch')
        results.append(dict(turn=n, selected=ids, missing=r['missing'], extra=r['extra'], bytes=r['size']))
    return dict(server=tokens['server'], tokenizer=tokens['tokenizer'], totals=totals, evidence=results,
                exact_markers=sum(not (r['missing'] or r['extra']) for r in results),
                text_bytes=sum(r['bytes'] for r in results),
                # Post-hoc diagnostic. A repeated number can pass a marker check
                # even if the original table is absent.
                table_in_calculations=sum(2 in rows[n-1]['selected'] for n in (6, 8)))


def report(directory, tags):
    data = dict(synthetic=True, fixture_sha256=digest(scenario.__file__), setup_id=0)
    for name, tag in zip(('before', 'after'), tags):
        paths = [directory / f'{stem}{tag}.json' for stem in ('dispatch', 'dispatch-tokens')]
        data[name] = summarize(*(json.loads(p.read_bytes()) for p in paths))
        data[name]['measurements'] = [digest(p) for p in paths]
    a, b = data['before'], data['after']
    require(a['tokenizer'] == b['tokenizer'] and a['totals']['history'] == b['totals']['history'],
            'different controls')
    return data


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('directory', type=Path)
    parser.add_argument('--tags', nargs=2, type=int, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    summary = report(args.directory, args.tags)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(summary, f, indent=2)
        f.write('\n')
    for key in ('before', 'after'):
        print(key, summary[key]['exact_markers'], summary[key]['text_bytes'],
              summary[key]['table_in_calculations'])
