"""Verify source-level regression and paired usage. No message bodies or digests of live prompts."""
import argparse
from hashlib import sha256
import json
from pathlib import Path

from dialogue_clean_report import compare, require
from dialogue_field_report import audited_sources, evidence, live, reference
from dialogue_paired import aggregate, compare_evidence
from dialogue_provenance import trials

SCENES = ('handover', 'archive', 'manifest')
SHAPE = ('head', 'instructions', 'tools', 'count')
FLAGS = ('head_changed', 'instructions_changed', 'tools_changed')


def fingerprint(filename):
    return sha256(Path(__file__).with_name(filename).read_bytes()).hexdigest()


def sources(path, fixture, server):
    data = path.read_bytes()
    obj = json.loads(data)
    require(obj['synthetic'] and obj['fixture_sha256'] == fixture and
            obj['server_sha256'] == server, 'different inputs or server')
    rows = obj['observations']
    cases = list(trials())
    require(len(rows) == len(cases), 'missing trial')
    for r, (name, history, _, expected) in zip(rows, cases):
        got, target = set(r['selected']), set(expected)
        require(r['name'] == name and r['expected'] == expected and
                sorted(got) == r['selected'] and got | target <= set(range(1, len(history)+1)) and
                r['extra'] == len(got - target) and r['missing'] == len(target - got) and
                type(r['size']) is int and r['size'] >= 0, 'incorrect source accounting')
    return dict(sha256=sha256(data).hexdigest(), rows=rows,
                exact=sum(r['selected'] == r['expected'] for r in rows),
                required=sum(len(r['expected']) for r in rows),
                **{k: sum(r[k] for r in rows) for k in ('missing', 'extra', 'size')})


def service(arm):
    rows = arm['service']
    samples = arm['message_prefix']
    require(len(rows) == len(samples) == len(arm['turns']) - 1 and rows, 'incomplete service trace')
    for i, (row, sample) in enumerate(zip(rows, samples)):
        require(set(row) == set(SHAPE + FLAGS) and all(type(v) is int and v >= 0 for v in row.values())
                and all(row[k] in (0, 1) for k in FLAGS) and 2 <= row['head'] <= sample['raw'],
                'invalid service trace')
        if i:
            for name in SHAPE[:-1]:
                require(row[name] == rows[i-1][name] or row[name + '_changed'], 'unreported resize')
            require(row['count'] == rows[i-1]['count'] or row['tools_changed'], 'unreported tool change')
    return [dict(row, **sample) for row, sample in zip(rows, samples)]


def annotate(pair, normal, clean):
    # Only lengths/counts can be compared BETWEEN sessions. Changes of
    # equal size WITHIN a session are detected by the in-memory digests.
    before, after = service(normal), service(clean)
    require(len(before) == len(after), 'different lengths')
    # A bypass has a transport sample but no Clean receipt. Never align a
    # shorter list of receipts with the first N requests or reuse a stale epoch.
    if not pair['clean'].get('skipped'):
        require([r['head'] for r in after] == pair['clean']['prefix_bytes'], 'different prefix boundaries')
    differences = [i for i, (a, b) in enumerate(zip(before, after), 1)
                   if any(a[k] != b[k] for k in SHAPE)]
    altered = [i for i, (a, b) in enumerate(zip(before, after), 1)
               if any(a[k] or b[k] for k in FLAGS)]
    pair['service'] = dict(normal=before, clean=after, different_sizes=differences, changed=altered)
    return not differences and not altered


def totals(pairs):
    return compare(*(aggregate([p[mode] for p in pairs]) for mode in ('normal', 'clean'))) if pairs else None


def token_replay(directory, tag, digest, ref):
    obj = json.loads((directory / f'stable{tag}.json').read_bytes())
    require(obj['synthetic'] and obj['unit'] == 'tokenized_json' and obj['server'] == digest
            and len(obj['tokenizer']) == 64, 'wrong tokenizer replay')
    require({k: len(v) for k, v in obj['cases'].items()} ==
            dict(bridge=7, archive=7, manifest=7, handover=10), 'partial token replay')
    for scene, pairs in ref['views'].items():
        require([p[0] for p in pairs] == [r['digest'] for r in obj['cases'][scene]], 'replay mismatch')
    rows = [r for seq in obj['cases'].values() for r in seq]
    for k in ('clean', 'history', 'id_first', 'id_last'):
        require(all(0 <= r[k]['best'] <= r[k]['last'] <= r[k]['tokens'] for r in rows),
                'invalid token prefix')
        require(obj['totals'][k] == {key: sum(r[k][key] for r in rows)
                                     for key in ('tokens', 'last', 'best')}, 'invalid token totals')
    for seq in obj['cases'].values():
        for i, row in enumerate(seq, 1):
            ids = row['selected']
            require(ids == sorted(set(ids)) and set(ids) <= set(range(1, i+1)), 'bad evidence order')
    return obj


def report(directory, previous, current, *, retest=False):
    fixture = fingerprint('dialogue_fields.py')
    markers = fingerprint('dialogue_provenance.py')
    result = dict(synthetic=True, setup_excluded=True, order=['normal_first', 'clean_first'],
                  fixture_sha256=fixture, provenance_sha256=markers,
                  live=live(directory, current, fixture, ('handover',) if retest else SCENES),
                  sources={}, reference={}, retest=retest)
    build = result['live']['build']
    require(build['driver'] == fingerprint('dialogue_clients.py'), 'client driver changed')
    for name, tag in [('before', previous), ('after', current)]:
        digest = sha256((directory / f'bin{tag}/zam-server.exe').read_bytes()).hexdigest()
        if name == 'after':
            require(digest == build['server'] and
                    sha256((directory / f'bin{tag}/zam.exe').read_bytes()).hexdigest() == build['cli'],
                    'binary mismatch')
        result['sources'][name] = dict(server=digest, **sources(
            directory / f'provenance{tag}.json', markers, digest))
        ref = reference(directory, tag)
        result['reference'][name] = dict(totals=ref['totals'], **audited_sources(directory, tag, ref))
        if retest or name == 'after':
            result['reference'][name]['stable'] = token_replay(directory, tag, digest, ref)
    if retest:
        before, after = [r['stable'] for r in result['reference'].values()]
        require(before['tokenizer'] == after['tokenizer'], 'tokenizer changed')
        require(reference(directory, previous) == reference(directory, current), 'retest the other scenes')
        require(all(after['cases'][key] == before['cases'][key] for key in ('archive', 'manifest', 'bridge')),
                'reference inputs changed')
        earlier = live(directory, previous, fixture, ('handover',))
        require(earlier['build']['driver'] == build['driver'] and all(
            group['client'] == earlier['agents'][agent]['client']
            for agent, group in result['live']['agents'].items()), 'different clients')
    result['evidence'] = {split: evidence(directory / f'{split}{current}.json', split, fixture)
                          for split in ('dev', 'holdout')}
    result['previous'] = {name: compare_evidence(directory / f'{name}{previous}.json',
                                                 directory / f'{name}{current}.json', name == 'extra')
                          for name in ('base', 'extra')}
    for agent, group in result['live']['agents'].items():
        stable, other = [], []
        for scene, case in group['cases'].items():
            raw = json.loads((directory / f'{agent}-{scene}-{current}.json').read_bytes())
            require(raw['provenance_sha256'] == markers, 'different handover')
            for n, pair in enumerate(case['pairs'], 1):
                runs = raw['runs']
                same = annotate(pair, runs[f'{agent}-normal-{n}'], runs[f'{agent}-memory-{n}'])
                (stable if same else other).append(pair)
            case['totals'] = totals(case['pairs'])
        group['stable_sizes'] = totals(stable)
        group['variable_sizes'] = totals(other)
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('directory', type=Path)
    parser.add_argument('--tags', nargs=2, required=True, metavar=('BEFORE', 'AFTER'))
    parser.add_argument('--retest', action='store_true', help='repeat only handover')
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require(len(set(args.tags)) == 2, 'two different builds required')
    result = report(args.directory, *args.tags, retest=args.retest)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    for name, group in result['live']['agents'].items():
        print(name, group['totals'], group['delivery'])
