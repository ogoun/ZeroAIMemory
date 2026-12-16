"""Audit only synthetic, plain-text sessions. No prompt or digest from a request is logged."""
import argparse
import json
from pathlib import Path
import re

import dialogue_clients as clients
import dialogue_cost as cost
import dialogue_trial as trial
import dialogue_transfer as transfer
from dialogue_http import require
from dialogue_workflow import digest


def decode(token, index, story):
    if token == 'na':
        return None
    require(re.fullmatch(r'\d+:[01](?::\d+(?:\.\d+)*)*', token), 'invalid proof')
    size, policy, *items = token.split(':')
    require(int(size) == index, 'unmatched raw turn')
    sources = {}
    for item in items:
        n, *lines = map(int, item.split('.'))
        require(n < index and n not in sources and lines == sorted(set(lines)), 'invalid position')
        require(not lines or lines[-1] < len(story[n][0].splitlines()), 'bad excerpt')
        sources[n] = lines
    require(list(sources) == sorted(sources), 'reordered history')
    return policy == '1', sources


def align(tokens, count):
    """Missing diagnostics never shift evidence onto a different turn."""
    if len(tokens) == count:
        return tokens
    require(len(tokens) < count, 'duplicate diagnostics')
    aligned = ['na'] * count
    last = 0
    for token in tokens:
        # A plain-text synthetic turn adds one user prompt. Require an
        # explicit, strictly increasing source count for every surviving row.
        index, _, _ = token.partition(':')
        require(index.isdecimal() and last < int(index) <= count, 'ambiguous partial diagnostics')
        last = int(index)
        aligned[last - 1] = token
    return aligned


def verify(lines, scene, clean):
    original = scene == 'migration'
    story = trial.fixture.migration() if original else transfer.transfer()
    required = trial.SOURCES if original else transfer.REQUIRED
    target = {1: 37, 8: 37} if original else transfer.ROWS
    tokens = re.findall(r'context prefix [^\r\n]*? evidence=(\S+)', lines)
    count = len(story) - 1
    require(count == clean['turns'] and not clean['skipped'], 'incomplete trial')
    tokens = align(tokens, count)
    rows = []
    for i, token in enumerate(tokens, 1):
        info = decode(token, i, story)
        row = dict(turn=i, proven=info is not None)
        rows.append(row)
        if info is None:
            continue
        same, selected = info
        require(not clean['packet_bytes'][i-1] and len(selected) == clean['retained'][i-1]
                and [len(s) for s in selected.values() if s] == clean['table_lines'][i-1],
                'projection and diagnostic disagree')
        row.update(unchanged=same, sources={str(n): lines for n, lines in selected.items()})
        neighbors = sum(1 for n, view in selected.items() if n in target
                        for r in (view or range(len(story[n][0].splitlines())))
                        if r not in (0, target[n], len(story[n][0].splitlines())-1))
        row['neighbors'] = neighbors
        if i not in required:
            continue
        missing = [n for n in required[i] if n not in selected or
                   (selected[n] and (n not in target or not {0, target[n]}.issubset(selected[n])))]
        row.update(missing=missing,
                   extra_sources=sorted(set(selected).difference(required[i])))
    return dict(rows=rows, unverified=[r['turn'] for r in rows if not r['proven']],
                changed=[r['turn'] for r in rows if r.get('unchanged') is False],
                missing=[r['turn'] for r in rows if r.get('missing')],
                probe_neighbors=sum(r.get('neighbors', 0) for r in rows if r['turn'] in required),
                neighbors=sum(r.get('neighbors', 0) for r in rows))


def report(root, tag, scene):
    samples = [(a, root / f'{a}-{scene}-{tag}.json', None) for a in ('codex', 'kimi-code')]
    result = cost.report(samples, scene)
    result['audit_sha256'] = digest(__file__)
    for agent, path, _ in samples:
        case = result['agents'][agent]
        case['policy_bytes'] = cost.policy_audit(case)
        work = json.loads(path.read_bytes())['work_id']
        for k, pair in enumerate(case['pairs'], 1):
            log = clients.ROOT / 'target/client-acceptance' / work / f'{agent}-memory-{k}/home/.zeroaimemory/logs/proxy.log'
            pair['evidence'] = verify(log.read_text('utf8', errors='replace'), scene, pair['clean'])
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('root', type=Path)
    parser.add_argument('--tag', type=int, required=True)
    parser.add_argument('--scene', choices=['migration', 'transfer'], required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    result = report(args.root, args.tag, args.scene)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, ensure_ascii=False, indent=2)
        f.write('\n')
    for name, case in result['agents'].items():
        print(name, case['total']['change_percent'], case['delivery'])
        for pair in case['pairs']:
            print({k: v for k, v in pair['evidence'].items() if k != 'rows'})
    raise SystemExit(int(any(pair['evidence'][flag] for c in result['agents'].values()
                             for pair in c['pairs'] for flag in ('unverified', 'missing', 'changed', 'neighbors'))))
