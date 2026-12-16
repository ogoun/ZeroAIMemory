"""Join per-turn usage to message prefix observations by sequence number, including gaps."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re

import dialogue_budget as budget
import dialogue_clients as clients
import dialogue_cost as cost
from dialogue_clean_report import FIELDS, require
from dialogue_continuity import SCENES
from dialogue_matrix import ALL, CLIENTS, MODES
from dialogue_paired import read_case
from dialogue_workflow import digest


def phase(turns, i):
    prev = turns[i-1]['independent']
    if turns[i]['independent']:
        return 'detour' if prev else 'leave'
    if prev:
        return 'return'
    return 'probe' if turns[i]['probe'] else 'write'


def samples(lines, arm):
    """Never infer event numbers by index. Only the original client supplies authority."""
    rows = [s for s in lines.splitlines() if 'context prefix ' in s]
    prefix = clients.prefix_trace(lines)
    service = clients.service_trace(lines)
    parts = cost.DIAGNOSTIC.findall(lines)
    require(prefix == arm['message_prefix'] and service == arm['service'] and
            len(rows) == len(parts) == len(prefix) == len(service), 'prefix mismatch')
    found = {}
    last = 0
    for line, p, svc, (a, b) in zip(rows, prefix, service, parts, strict=True):
        m = budget.PATTERN.search(line)
        require(m, 'missing sequence')
        n = int(m[1]) - 1
        require(last < n < len(arm['turns']), 'unexpected sequence')
        last = n
        for key in ('raw', 'sent'):
            require(p[key+'_common'] % 128 == 0 and p[key+'_common'] <= min(524288, p[key]),
                    'invalid message prefix')
        before, after = cost.parts(a, p['raw']), cost.parts(b, p['sent'])
        require(before['policy'] == after['policy'], 'policy size changed by projection')
        measured = None if m[2] == 'na' else budget.budget(m[2], dict(raw=before, sent=after, **svc))
        found[n] = dict(raw_common=p['raw_common'], sent_common=p['sent_common'],
                        raw_suffix=p['raw'] - p['raw_common'], sent_suffix=p['sent'] - p['sent_common'],
                        policy=before['policy'], budget=measured,
                        service_change=any(svc[k + '_changed'] for k in ('head', 'instructions', 'tools')))
    return found


def environment(samples, n):
    # A size change is positive evidence. Equal lengths do not prove equal directives.
    current, previous = samples.get(n), samples.get(n-1)
    if current and current['service_change']:
        return 'service_change'
    if not current or not previous or current['budget'] is None or previous['budget'] is None:
        return 'no_pair'
    if current['policy'] != previous['policy']:
        return 'policy_size_change'
    if current['budget']['protected'] != previous['budget']['protected']:
        return 'protected_size_change'
    return 'no_visible_change'


def usage(row):
    u = row['usage']
    require(all(type(u[k]) is int and u[k] >= 0 for k in FIELDS), 'bad usage')
    return Counter({k: u[k] for k in FIELDS}, turns=1,
                   input=sum(u[k] for k in FIELDS if k != 'output'), zero_reads=int(u['cache_read'] == 0))


def accumulate(groups, name, amounts, sample):
    c = groups.setdefault(name, Counter())
    c.update(amounts)
    if not sample:
        return
    c.update(sampled=1, **{k: sample[k] for k in ('raw_common', 'sent_common', 'raw_suffix', 'sent_suffix')})
    if sample['budget'] is not None:
        b = sample['budget']
        c.update(layouts=1, **{k: b[k] for k in ('body', 'sent', 'history', 'remaining', 'tools', 'protected')})


def paired_reads(runs, i):
    # Compare each arm with its own registration. This is an observable
    # count, not a claim about cache eviction or server-side routing.
    low = []
    for mode in MODES:
        turns, _ = runs[mode]
        base = turns[0]['usage']['cache_read']
        if not base:
            return 'no_setup_read'
        if turns[i]['usage']['cache_read'] <= base:
            low.append(mode)
    if len(low) == 2:
        return 'both_at_or_below'
    return low[0] + '_at_or_below' if low else 'both_above'


def collect(root, tag, matrix, agent, scenes):
    result = {m: dict(setup=Counter(), phases={}, environment={}, order={}, cache={}, matched={},
                      paired_reads={}, overall={}, unsampled=[]) for m in MODES}
    for scene in scenes:
        path = root / f'{agent}-{scene}-{tag}.json'
        case, build, client = read_case(path, agent, scene)
        if scenes == SCENES:
            require(matrix['trials'][agent][scene] == case['source_sha256'], 'different raw trial')
        data = json.loads(path.read_bytes())
        work = data['work_id']
        require(re.fullmatch(r'[0-9a-f]{12}', work) and build == matrix['build']
                and client == matrix['agents'][agent]['client'], 'wrong trial')
        for j, pair in enumerate(case['pairs'], 1):
            runs = {}
            for mode, name in zip(MODES, ('normal', 'memory'), strict=True):
                key = f'{agent}-{name}-{j}'
                arm = data['runs'][key]
                log = clients.ROOT / 'target/client-acceptance' / work / key / 'home/.zeroaimemory/logs/proxy.log'
                observed = samples(log.read_text('utf8', errors='replace'), arm)
                turns = arm['turns']
                result[mode]['setup'].update(usage(turns[0]))
                require(pair[mode]['turns'] == len(turns)-1, 'coverage')
                runs[mode] = (turns, observed)
            for i in range(1, pair['normal']['turns'] + 1):
                require(phase(runs['normal'][0], i) == phase(runs['clean'][0], i), 'unpaired phases')
                matched = all(i in obs and obs[i]['budget'] is not None for _, obs in runs.values())
                category_read = paired_reads(runs, i)
                for mode, (turns, observed) in runs.items():
                    r = result[mode]
                    item = observed.get(i)
                    amount = usage(turns[i])
                    category = phase(turns, i)
                    if item is None:
                        r['unsampled'].append([scene, j, i])
                    accumulate(r['overall'], 'all', amount, item)
                    accumulate(r['phases'], category, amount, item)
                    accumulate(r['environment'], environment(observed, i), amount, item)
                    accumulate(r['order'], str(j), amount, item)
                    accumulate(r['cache'], 'read' if amount['cache_read'] else 'no_read', amount, item)
                    accumulate(r['paired_reads'], category_read, amount, item)
                    if matched:
                        accumulate(r['matched'], category, amount, item)
    for mode, stats in result.items():
        total = stats['overall'] = stats['overall']['all']
        for k in (*FIELDS, 'turns', 'input'):
            require(total[k] == matrix['agents'][agent]['overall'][mode][k], 'usage differs from matrix')
            for split in ('phases', 'environment', 'order', 'cache', 'paired_reads'):
                require(sum(c[k] for c in stats[split].values()) == total[k], 'lost usage')
    return result


def episode_matrix(data):
    agent = data['agent']
    require(data['synthetic'] is True and data['full_includes_setup'] is True and agent in CLIENTS
            and tuple(data['trials']) == SCENES and tuple(data['scenes']) == SCENES,
            'unexpected episode')
    return dict(build=data['build'], trials={agent: data['trials']},
                agents={agent: dict(client=data['client'], overall=data['overall']['measured'])})


def episode_report(root, tag, path):
    data = json.loads(path.read_bytes())
    matrix = episode_matrix(data)
    agent = data['agent']
    stats = collect(root, tag, matrix, agent, SCENES)
    for mode, values in stats.items():
        for field in (*FIELDS, 'turns', 'input'):
            require(values['setup'][field] + values['overall'][field] == data['overall']['full'][mode][field],
                    'usage differs including setup')
    return dict(synthetic=True, chunk_bytes=128, prefix_limit_bytes=524288, episode=digest(path),
                setup_separate=True, build=matrix['build'], workflow=digest(__file__), agents={agent: stats})


def report(root, tag, path):
    matrix = json.loads(path.read_bytes())
    scenes = tuple(matrix['sources'])
    require(scenes in (ALL, SCENES) and matrix['synthetic'] and matrix['setup_excluded'], 'unexpected matrix')
    return dict(synthetic=True, chunk_bytes=128, prefix_limit_bytes=524288, matrix=digest(path),
                setup_separate=True, build=matrix['build'], workflow=digest(__file__),
                agents={a: collect(root, tag, matrix, a, scenes) for a in CLIENTS})


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--tag', type=int, required=True)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument('--matrix', type=Path)
    source.add_argument('--episode', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    result = (episode_report(args.root, args.tag, args.episode) if args.episode
              else report(args.root, args.tag, args.matrix))
    with args.output.open('x', encoding='utf8', newline='\n') as out:
        json.dump(result, out, indent=2)
        out.write('\n')
    for a, modes in result['agents'].items():
        print(a, [v['overall']['input_fresh'] for v in modes.values()])
