"""Audit one complete client crossover, including setup and episode success."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re

import dialogue_clients as clients
import dialogue_matrix as matrix
from dialogue_budget import paired_checks
from dialogue_clean_report import FIELDS, require
from dialogue_continuity import SCENES
from dialogue_paired import aggregate, read_case
from dialogue_prefix_cost import usage
from dialogue_roster_live import audit
from dialogue_sequence import verify
from dialogue_workflow import digest


def episode(rows):
    # A scenario only succeeds if every scored question in that session was right.
    # Include the cost of unsuccessful attempts in the numerator.
    total = Counter()
    require(bool(rows), 'empty cohort')
    for arm, setup in rows:
        require(arm['probes'] > 0 and setup['turns'] == 1, 'bad episode')
        total.update({k: arm[k] + setup[k] for k in (*FIELDS, 'turns', 'input')})
        total.update(sessions=1, solved=arm['solved'], probes=arm['probes'],
                     completed=int(arm['solved'] == arm['probes']))
    require(total['input'] == total['cache_read'] + total['input_fresh'] + total['cache_write'],
            'inconsistent full input')
    total['total'] = total['input'] + total['output']
    return dict(total, per_completion={k: round(total[k] / total['completed'], 2)
                                      if total['completed'] else None
                                      for k in ('input', 'input_fresh', 'total')})


def cheaper_per_completion(normal, clean, field):
    return min(normal['completed'], clean['completed']) > 0 and (
        clean[field] * normal['completed'] < normal[field] * clean['completed'])


def report(root, tag, agent):
    docs, hashes, setups = {}, {}, {}
    build = dict(cli=digest(root / f'bin{tag}/zam.exe'), server=digest(root / f'bin{tag}/zam-server.exe'),
                 driver=digest(clients.__file__))
    version = None
    seen = set()
    for scene in SCENES:
        path = root / f'{agent}-{scene}-{tag}.json'
        case, recorded, client = read_case(path, agent, scene)
        if version is None:
            version = client
        require(recorded == build and version == client, 'mixed binaries, driver or client')
        raw = json.loads(path.read_bytes())
        work = raw['work_id']
        require(re.fullmatch(r'[0-9a-f]{12}', work) and work not in seen, 'invalid or repeated trial')
        seen.add(work)
        hashes[scene] = case['source_sha256']
        require(digest(path) == hashes[scene], 'trial changed')
        docs[scene] = dict(agents={agent: case})
        case['total' if scene in matrix.SCENES else 'totals'] = {
            m: aggregate([p[m] for p in case['pairs']]) for m in matrix.MODES}
        for j, pair in enumerate(case['pairs'], 1):
            for m, label in zip(matrix.MODES, ('normal', 'memory'), strict=True):
                key = f'{agent}-{label}-{j}'
                setups[scene, j, m] = usage(raw['runs'][key]['turns'][0])
            log = clients.ROOT / 'target/client-acceptance' / work / f'{agent}-memory-{j}/home/.zeroaimemory/logs/proxy.log'
            lines = log.read_text('utf8', errors='replace')
            pair['evidence'] = audit(lines, pair['clean']) if scene == 'roster' else verify(lines, scene, pair['clean'])

    def pool(scenes):
        stats = matrix.group(agent, docs, scenes)
        rows = [(s, j, p) for s in scenes for j, p in enumerate(docs[s]['agents'][agent]['pairs'], 1)]
        full = {m: episode([(p[m], setups[s, j, m]) for s, j, p in rows]) for m in matrix.MODES}
        totals = {m: stats[m] for m in matrix.MODES}
        return dict(measured=totals, delta_percent=stats['change_percent'], counts=stats['counts'],
                    full=full, measured_checks=paired_checks(**totals),
                    empty_detours=all(p['clean'].get('independent_empty') is True for _, _, p in rows),
                    cheaper_per_completion={k: cheaper_per_completion(**full, field=k)
                                            for k in ('input', 'input_fresh', 'total')})

    return dict(synthetic=True, agent=agent, client=version, build=build, workflow=digest(__file__),
                trials=hashes, full_includes_setup=True, overall=pool(SCENES),
                scenes={s: pool([s]) for s in SCENES})


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--tag', type=int, required=True)
    parser.add_argument('--agent', choices=matrix.CLIENTS, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    data = report(args.root, args.tag, args.agent)
    with args.output.open('x', encoding='utf8', newline='\n') as out:
        json.dump(data, out, indent=2)
        out.write('\n')
    print(args.agent, data['overall']['counts'], data['overall']['delta_percent'])
