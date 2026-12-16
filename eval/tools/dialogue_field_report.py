"""Rebuild paired field, prefix and background diagnostics. No transcript text."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
from statistics import median

from dialogue_aliases import CAP, QUERIES, SOURCES
from dialogue_clean_report import compare, require
from dialogue_fields import cases
from dialogue_paired import aggregate, compare_evidence, delivery, read_case
from dialogue_prefix import PRIMARY


def checked_prefix(arm, summary, clean):
    samples = arm['message_prefix']
    require(len(samples) == summary['turns'], 'prefix trace length')
    for s in samples:
        require(all(type(s[k]) is int and s[k] >= 0 for k in ('raw', 'sent', 'raw_common', 'sent_common')),
                'invalid prefix size')
        for side in ('raw', 'sent'):
            shared = s[side + '_common']
            require(shared <= min(524288, s[side]) and shared % 128 == 0, 'prefix bound')
        require(clean or (s['raw'] == s['sent'] and s['raw_common'] == s['sent_common']),
                'normal request changed')
    return dict(raw=sum(s['raw'] for s in samples), sent=sum(s['sent'] for s in samples),
                raw_common=sum(s['raw_common'] for s in samples), sent_common=sum(s['sent_common'] for s in samples),
                sent_common_by_turn=[s['sent_common'] for s in samples],
                cache_read_by_turn=[r['usage']['cache_read'] for r in arm['turns'][1:]])


def evidence(path, split, fixture):
    data = path.read_bytes()
    obj = json.loads(data)
    require(obj['synthetic'] and obj['fields'] == split and obj['fixture_sha256'] == fixture, 'wrong fixture')
    observed = obj['observations']
    require([(r['name'], r['required'], r['forbidden']) for r in observed]
            == [(name, len(must), len(avoid)) for name, _, _, must, avoid in cases(split)], 'wrong markers')
    require(all(0 <= r['missing'] <= r['required'] and 0 <= r['extra'] <= r['forbidden']
                for r in observed), 'impossible counts')
    return dict(source_sha256=sha256(data).hexdigest(), cases=len(observed),
                failed=[r['name'] for r in observed if r['extra'] or r['missing']],
                **{k: sum(r[k] for r in observed) for k in ('missing', 'extra', 'required', 'forbidden')})


def live(directory, tag, fixture, scenes=('manifest', 'archive', 'bridge')):
    result = dict(agents={})
    for agent in ('codex', 'kimi-code'):
        group = result['agents'][agent] = dict(cases={})
        for scene in scenes:
            path = directory / f'{agent}-{scene}-{tag}.json'
            case, build, version = read_case(path, agent, scene)
            data = json.loads(path.read_bytes())
            require(data['fixture_sha256'] == fixture, 'different script inputs')
            require(result.setdefault('build', build) == build, 'mixed builds')
            require(group.setdefault('client', version) == version, 'different clients')
            for n, pair in enumerate(case['pairs'], 1):
                for mode, name in [('normal', 'normal'), ('memory', 'clean')]:
                    arm = data['runs'][f'{agent}-{mode}-{n}']
                    pair[name]['prefix'] = checked_prefix(arm, pair[name], mode == 'memory')
            group['cases'][scene] = case
        pairs = [p for c in group['cases'].values() for p in c['pairs']]
        group['delivery'] = delivery([p['clean'] for p in pairs])
        group['totals'] = compare(*(aggregate([p[mode] for p in pairs]) for mode in ('normal', 'clean')))
        group['prefix'] = {mode: {k: sum(p[mode]['prefix'][k] for p in pairs)
                                  for k in ('raw', 'sent', 'raw_common', 'sent_common')}
                           for mode in ('normal', 'clean')}
        group['orders'] = [compare(*(aggregate([p[mode] for p in pairs[n::2]])
                                     for mode in ('normal', 'clean'))) for n in (0, 1)]
    return result


def read_aliases(path):
    data = path.read_bytes()
    r = json.loads(data)
    trials, sources = r['trials'], r['sources']
    require(r['synthetic'] and r['cap_bytes'] == CAP and len(sources) == len(SOURCES)
            and [t['expected'] for t in trials] == [want for _, want in QUERIES], 'partial LAN experiment')
    require(all(r[k] == sum(s[k] for s in sources) for k in ('input', 'output'))
            and r['wall_median_ms'] == median(s['wall_ms'] for s in sources)
            and r['ready_by_ms'] == {str(ms): sum(s['valid'] and s['wall_ms'] <= ms for s in sources)
                                     for ms in (1500, 5000, 10000)}, 'invalid LAN usage')
    require(all(0 <= t['direct_bytes'] <= t['shadow_bytes'] <= CAP
                and set(t['direct']) <= set(t['shadow']) <= set(range(1, len(sources) + 1))
                for t in trials), 'invalid shadow expansion')
    for mode in ('direct', 'shadow'):
        require(all(t[mode] == sorted(set(t[mode])) for t in trials), 'invalid source order')
        require(r[mode] == dict(exact=sum(t['expected'] == t[mode] for t in trials),
                                missing=sum(len(set(t['expected']) - set(t[mode])) for t in trials),
                                extra=sum(len(set(t[mode]) - set(t['expected'])) for t in trials),
                                bytes=sum(t[mode + '_bytes'] for t in trials)), 'invalid source metrics')
    return dict(source_sha256=sha256(data).hexdigest(), **r)


def report(directory, baseline, frozen, revised):
    fixture = sha256(Path(__file__).with_name('dialogue_fields.py').read_bytes()).hexdigest()
    tags = dict(before=baseline, frozen=frozen, regression=revised)
    require(len(set(tags.values())) == 3, 'expected three distinct builds')
    result = dict(synthetic=True, setup_excluded=True, order=['normal_first', 'clean_first'],
                  fixture_sha256=fixture, live=live(directory, frozen, fixture), evidence={})
    for split in ('dev', 'holdout'):
        result['evidence'][split] = {k: evidence(directory / f'{split}{v}.json', split, fixture)
                                     for k, v in tags.items()}
    result['previous'] = {name: compare_evidence(directory / f'{name}{baseline}.json',
                                                  directory / f'{name}{revised}.json', name == 'extra')
                          for name in ('base', 'extra')}
    result['aliases'] = {k: read_aliases(directory / f'aliases{tags[k]}.json') for k in ('frozen', 'regression')}
    require(result['aliases']['frozen']['model'] == result['aliases']['regression']['model'], 'mixed LAN models')
    first, last = [reference(directory, tag) for tag in (frozen, revised)]
    require(first == last, 'reference agent replay changed')
    result['reference'] = dict(first, matching_views=42)
    return result


def reference(directory, tag):
    first = json.loads((directory / f'prefix{tag}b.json').read_bytes())
    scenes = {'bridge', 'manifest', 'archive'}
    require(first['synthetic'] and set(first['cases']) == set(first['views']) == scenes and
            all(len(seq) == 7 and all(len(pair) == 2 and all(len(h) == 64 for h in pair) for pair in seq)
                for seq in first['views'].values()) and all(len(v) == 7 for v in first['cases'].values()),
            'prefix replay incomplete')
    rows = [r for seq in first['cases'].values() for r in seq]
    require(first['totals'] == {k: {m: sum(r[k][m] for r in rows) for m in ('size', 'shared')}
                                for k in ('history', 'clean', 'catalog')}, 'invalid reference totals')
    return first


def audited_sources(directory, tag, ref):
    replay = json.loads((directory / f'sources{tag}.json').read_bytes())
    rows = replay.pop('sources')
    require(replay == ref, 'different source replay')
    require([(r['scene'], r['turn'], r['expected']) for r in rows] ==
            [(k, i, v) for k, turns in PRIMARY.items() for i, v in turns.items()], 'bad primary labels')
    for r in rows:
        want, got = set(r['expected']), set(r['actual'])
        require(sorted(got) == r['actual'] and all(1 <= i <= r['turn'] for i in got)
                and r['extra'] == sorted(got - want) and r['missing'] == sorted(want - got),
                'bad primary counts')
    return dict(rows=rows, exact=sum(r['expected'] == r['actual'] for r in rows),
                **{k: sum(len(r[k]) for r in rows) for k in ('extra', 'missing', 'actual', 'expected')})


def followup(directory, frozen, revised, latest, scene='archive'):
    """Keep a single repeated scene separate from the original client totals."""
    fixture = sha256(Path(__file__).with_name('dialogue_fields.py').read_bytes()).hexdigest()
    before, after = [reference(directory, tag) for tag in (revised, latest)]
    changed = {scene: [[i, race] for i, pair in enumerate(rows, 1) for race, digest in enumerate(pair)
                       if digest != before['views'][scene][i-1][race]]
               for scene, rows in after['views'].items()}
    require(all(not delta for name, delta in changed.items() if name != scene),
            'retest the other affected scenes')
    earlier = live(directory, frozen, fixture, (scene,))
    repeated = live(directory, latest, fixture, (scene,))
    require(earlier['build']['driver'] == repeated['build']['driver']
            and all(a['client'] == repeated['agents'][k]['client'] for k, a in earlier['agents'].items()),
            'driver or client changed')
    return dict(synthetic=True, setup_excluded=True, order=['normal_first', 'clean_first'],
                fixture_sha256=fixture, live=repeated, changed_views=changed, reference=after,
                post_hoc_sources={tag: audited_sources(directory, tag, ref)
                                  for tag, ref in [(revised, before), (latest, after)]},
                evidence={split: evidence(directory / f'{split}{latest}.json', split, fixture)
                          for split in ('dev', 'holdout')},
                previous={name: compare_evidence(directory / f'{name}{revised}.json',
                                                  directory / f'{name}{latest}.json', name == 'extra')
                          for name in ('base', 'extra')})


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('directory', type=Path)
    parser.add_argument('--tags', nargs=3, required=True, metavar=('BEFORE', 'FROZEN', 'REGRESSION'))
    parser.add_argument('--followup', help='separate paired retest on this later build')
    parser.add_argument('--scene', choices=tuple(PRIMARY), default='archive')
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if args.followup:
        require(args.followup not in args.tags, 'follow-up requires a distinct build')
        result = followup(args.directory, *args.tags[1:], args.followup, args.scene)
    else:
        result = report(args.directory, *args.tags)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    for name, a in result['live']['agents'].items():
        print(name, a['totals'], a['delivery'])
