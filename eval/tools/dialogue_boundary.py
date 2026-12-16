"""Focused Codex replay. Keep both orders, including any full-history bypasses."""
import argparse
import json
from pathlib import Path

from dialogue_budget import distribution, PATTERN
import dialogue_clients as clients
import dialogue_cost as cost
from dialogue_http import require
import dialogue_sequence as sequence
from dialogue_workflow import digest


def report(root, tags):
    doc = dict(synthetic=True, scene='festival', diagnostic_only=True, script=digest(__file__),
               sequence=digest(sequence.__file__), budget=digest(Path(__file__).with_name('dialogue_budget.py')),
               builds={})
    for tag in tags:
        path = root / f'codex-festival-{tag}.json'
        data = cost.report([('codex', path, None)], 'festival')
        arm = data['agents']['codex']
        require(doc.setdefault('client', arm['client']) == arm['client'] and
                all(doc.setdefault(k, data[k]) == data[k] for k in ('workflow_sha256','festival_sha256')),
                'unmatched trials')
        for k, binary in [('cli', 'zam.exe'), ('server', 'zam-server.exe')]:
            require(data['build'][k] == digest(root / f'bin{tag}' / binary), 'wrong binary')
        raw = json.loads(path.read_bytes())
        runs = clients.ROOT / 'target/client-acceptance' / raw['work_id']
        orders = []
        for j, pair in enumerate(arm['pairs'], 1):
            order = {}
            for key, name in [('normal','normal'), ('memory','clean')]:
                folder = runs / f'codex-{key}-{j}' / 'home/.zeroaimemory'
                lines = (folder / 'logs/proxy.log').read_text('utf8', errors='replace')
                events = [PATTERN.search(s) for s in lines.splitlines() if 'context prefix ' in s]
                require(all(m and m[2] != 'na' for m in events), 'missing measurements')
                stats = pair[name]
                stats['composition']['turn_ids'] = [int(m[1])-1 for m in events]
                row = {k:stats[k] for k in ('turns','exact','solved','probes','input','input_fresh','missed')}
                row['interleaved'] = [int(m[1])-1 for m in events if int(m[2].split(',')[2])]
                if key == 'memory':
                    row['skipped'] = stats['skipped']
                    row['evidence'] = sequence.verify(lines, 'festival', stats)
                    row['verified_interleaved'] = [n for n in row['interleaved']
                        if row['evidence']['rows'][n-1].get('unchanged')]
                order[name] = row
            orders.append(order)
        doc['builds'][tag] = dict(build=data['build'], raw=arm['source_sha256'], orders=orders,
                                  total=arm['total'], bytes=distribution(arm, raw, 'codex'))
    return doc


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('root', type=Path)
    parser.add_argument('--tags', type=int, nargs='+', required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require(len(set(args.tags)) == len(args.tags) and not args.output.exists(), 'invalid run')
    data = report(args.root, args.tags)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(data, f, indent=2)
        f.write('\n')
    for tag, case in data['builds'].items():
        print(tag, case['total']['change_percent'])
        for pair in case['orders']:
            c = pair['clean']
            print(c['solved'], c['skipped'], c['interleaved'], c['verified_interleaved'])
