"""Reconcile frozen evidence, AB/BA clients and live synthetic tool sessions."""
import argparse
import json
from pathlib import Path
import re

import dialogue_agent
import dialogue_choice as choice
import dialogue_cost
import dialogue_migration as fixture
import dialogue_scope
import dialogue_trial as trial
from dialogue_http import require
from dialogue_workflow import digest


def validate_replay(data):
    require(data['synthetic'] and data['unit'] == 'tokenized_json' and
            data['fixture_sha256'] == digest(fixture.__file__) and
            data['workflow_sha256'] == digest(trial.__file__), 'unexpected replay')
    rows = data['rows']
    require([r['turn'] for r in rows] == list(range(1, len(fixture.migration()))), 'wrong replay order')
    for mode in ('clean', 'history'):
        require(all(0 <= r[mode]['best'] <= r[mode]['last'] <= r[mode]['tokens'] for r in rows),
                'invalid token counts')
        require(data['totals'][mode] == {k: sum(r[mode][k] for r in rows) for k in ('tokens', 'last', 'best')},
                'wrong token totals')
    obs = data['observations']
    for (n, must, avoid), row in zip(fixture.requirements(), obs, strict=True):
        ids = row['selected']
        require(row['turn'] == n and ids == sorted(set(ids)) and all(0 <= i < n for i in ids)
                and all(0 <= i < len(must) for i in row['missing'])
                and all(0 <= i < len(avoid) for i in row['extra'])
                and row['exact'] == (not row['missing'] and not row['extra'] and ids == trial.SOURCES[n]),
                'bad replay labels')
    require(data['exact'] == sum(r['exact'] for r in obs) and data['size'] == sum(r['size'] for r in obs),
            'wrong evidence totals')


def choices(raw):
    require(raw['synthetic'] and not raw['scripted'] and raw['driver'] == digest(choice.__file__) and
            raw['client'] == digest(dialogue_agent.__file__) and re.fullmatch(r'qwen[\w.-]+', raw['model'], re.I),
            'unexpected model or driver')
    arms = raw['arms']
    require([a['mode'] for a in arms] == ['first', 'last', 'last', 'first'], 'wrong order')
    orders = []
    for arm in arms:
        rows = arm['rows']
        require(arm['receipts'] == len(rows) == len(choice.JOBS), 'missing receipt')
        for n, (r, job) in enumerate(zip(rows, choice.JOBS), 1):
            require(r['turn'] == n and r['granted'] == len(job[1]) and r['calls'] in (0, 1)
                    and r['calls'] <= r['granted'] and 0 <= r['omitted'] <= n-1, 'wrong turn')
            require(len(r['frames']) in (1, 2) and len(r['frames']) <= r['calls']+1, 'invalid calls')
            for frame in r['frames']:
                require(all(type(frame[k]) is int and frame[k] >= 0 for k in ('input', 'fresh', 'cached', 'output'))
                        and frame['input'] == frame['cached'] + frame['fresh'], 'bad usage')
            require(not r['exact'] or (r['selected'] and not r['denied'] and
                    r['calls'] == int(job[2] is not None)), 'invalid quality counts')
        orders.append(dict(mode=arm['mode'], final=arm['final'], receipts=arm['receipts'],
                           missed=[r['turn'] for r in rows if not r['exact']],
                           refused=[r['turn'] for r in rows if r['refusal']],
                           omitted=[r['omitted'] for r in rows], totals=choice.totals([arm])))
    for mode in ('first', 'last'):
        require(raw['totals'][mode] == choice.totals([a for a in arms if a['mode'] == mode]), 'bad arm totals')
    same = all(len({r['semantic_digest'] for r in group}) == 1
               for group in zip(*(a['rows'] for a in arms), strict=True))
    require(raw['comparable'] == same, 'wrong comparability flag')
    return dict(orders=orders, comparable=same, totals=choice.totals(arms))


def report(directory, tags):
    result = dict(synthetic=True, fixture=digest(fixture.__file__), workflow=digest(trial.__file__),
                  scope_fixture=digest(dialogue_scope.__file__), builds={}, variants={})
    for i, tag in enumerate(tags):
        replay = directory / f'migration{tag}.json'
        data = json.loads(replay.read_bytes())
        validate_replay(data)
        require(result.setdefault('tokenizer', data['tokenizer']) == data['tokenizer'] and
                result.setdefault('history', data['totals']['history']) == data['totals']['history'],
                'mixed controls')
        entry = dict(replay_sha256=digest(replay), **{k: data[k] for k in
                     ('server', 'exact', 'size', 'default_overflow', 'observations', 'totals')})
        result['builds'][str(tag)] = entry
        if not i:
            continue
        scope_path = directory / f'scope{tag}.json'
        scope = json.loads(scope_path.read_bytes())
        require(scope['synthetic'] and scope['fixture_sha256'] == result['scope_fixture']
                and scope['server'] == data['server'], 'wrong scope fixture')
        for row, (name, _, _, ids, _, _) in zip(scope['observations'], dialogue_scope.cases(), strict=True):
            require(row['name'] == name and row['exact'] ==
                    (row['selected'] == ids and not row['extra'] and not row['missing']), 'bad scope labels')
        require(scope['exact'] == sum(r['exact'] for r in scope['observations']), 'bad scope totals')
        entry['scope'] = dict(exact=scope['exact'], total=len(scope['observations']),
                              missed=[r['name'] for r in scope['observations'] if not r['exact']],
                              missing=sum(r['missing'] for r in scope['observations']), sha256=digest(scope_path))
        cost_path = directory / f'migration-cost{tag}.json'
        cost = json.loads(cost_path.read_bytes())
        require(cost['scene'] == 'migration' and cost['migration_sha256'] == result['fixture']
                and cost['workflow_sha256'] == result['workflow'] and cost['build']['server'] == data['server']
                and set(cost['agents']) == {'codex', 'kimi-code'}, 'wrong live session')
        entry['cost_sha256'] = digest(cost_path)
        entry['policy'] = {k: dialogue_cost.policy_audit(v) for k, v in cost['agents'].items()}
    for variant in ('full', 'status', 'snapshot', 'direct'):
        path = directory / f'choice-{variant}-{tags[-1]}.json'
        raw = json.loads(path.read_bytes())
        require(raw['variant'] == variant and raw['server'] == result['builds'][str(tags[-1])]['server']
                and result.setdefault('model', raw['model']) == raw['model'], 'mixed tool trials')
        result['variants'][variant] = dict(source_sha256=digest(path), **choices(raw))
    result['tool_driver'] = digest(choice.__file__)
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('directory', type=Path)
    parser.add_argument('--tags', type=int, nargs=3, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require(len(set(args.tags)) == 3, 'expected three distinct binaries')
    summary = report(args.directory, args.tags)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(summary, f, indent=2)
        f.write('\n')
    for mode, stats in summary['variants'].items():
        print(mode, stats['totals'])
