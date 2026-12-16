"""Independent paired sample. Never merge its results into the development series."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import uuid

import dialogue_clients as clients
import dialogue_roster as fixture
from dialogue_http import isolated_server, require
from dialogue_paired import FIELD_CASES, read_case, aggregate
from dialogue_sequence import indexed, decode, packet_size
from dialogue_workflow import digest

FROZEN = '5ac37012aaac494264f546b3cfa17c1055d2227981717869931526343994c4e6'


def live(args):
    a = args.agent
    cmd = a.split('-')[0]
    version = subprocess.run([cmd, '--version'], capture_output=True, encoding='utf8',
                             timeout=20, check=True).stdout.strip()
    args.cli = args.cli.resolve()
    args.clean = True
    args.fields = None
    root = clients.ROOT / 'target' / 'client-acceptance' / uuid.uuid4().hex[:12]
    result = dict(simulation=True, clean=True, paired=True, fields='roster', switching=False,
                  task_update=False, long_history=False, bridge=False, constrained=False, detour=0,
                  work_id=root.name, runs={}, acl={}, roster_sha256=FROZEN, workflow_sha256=digest(__file__),
                  versions={a: dict(version=version, model=getattr(args, cmd + '_model'))},
                  script_sha256=digest(clients.__file__),
                  binary_sha256=dict(cli=digest(args.cli), server=digest(args.server)))
    require(clients.independent_turns(args) == {3}, 'unexpected control')
    args.output.touch(exist_ok=False)
    with isolated_server(args.server, control=True) as control:
        result['acl'][a] = clients.permissions(control, a)
        for j, order in enumerate((('normal', 'memory'), ('memory', 'normal')), 1):
            for mode in order:
                key = f'{a}-{mode}-{j}'
                arm = clients.run_arm(args, control, a, mode, root / key, fixture.roster())
                result['runs'][key] = arm
                args.output.write_text(json.dumps(result, indent=2) + '\n', 'utf8')
                print(key, arm['passed'], flush=True)
    return int(any(not row['passed'] for row in result['runs'].values()))


def audit(lines, clean):
    story = fixture.roster()
    events = indexed(lines, len(story)-1)
    results = []
    for i in range(1, len(story)):
        row = dict(turn=i, proven=False)
        results.append(row)
        token, packed, size = events.get(i, ('na', [], 0))
        data = decode(token, i, story)
        if data is None:
            continue
        unchanged, selected = data
        _, blocks = decode(':'.join([str(i), '1', *(s.split('+')[0] for s in packed)]), i, story)
        answers = {n: int(s.split('+')[1]) for n, s in zip(blocks, packed, strict=True) if '+' in s}
        require(packet_size(story, blocks, answers) == size, 'inconsistent wrapper')
        if not clean['skipped']:
            require(size == clean['packet_bytes'][i-1] and len(selected) == clean['retained'][i-1]
                    and [len(s) for s in selected.values() if s] == clean['table_lines'][i-1],
                    'inconsistent snapshot')
        require(list(selected) + list(blocks) == sorted(set(selected) | set(blocks)), 'source order')
        selected.update(blocks)
        row.update(proven=True, unchanged=unchanged, sources=selected)
        if i in fixture.REQUIRED:
            row['missing'] = [n for n in fixture.REQUIRED[i] if n not in selected or
                              (selected[n] and (n not in fixture.ROWS or
                                                not {0, fixture.ROWS[n]}.issubset(selected[n])))]
            row['extra'] = sorted(set(selected).difference(fixture.REQUIRED[i]))
            row['neighbors'] = sum(1 for n in selected if n in fixture.ROWS
                                   for line in selected[n] or range(len(story[n][0].splitlines()))
                                   if line not in (0, fixture.ROWS[n], len(story[n][0].splitlines())-1))
    return results


def report(root, tag):
    result = dict(synthetic=True, held_out=True, roster_sha256=FROZEN, workflow=digest(__file__), agents={})
    for a in ('codex', 'kimi-code'):
        path = root / f'{a}-roster-{tag}.json'
        raw = json.loads(path.read_bytes())
        case, build, client = read_case(path, a, 'roster')
        require(raw['roster_sha256'] == FROZEN and raw['workflow_sha256'] == digest(__file__)
                and build == dict(driver=digest(clients.__file__), cli=digest(root / f'bin{tag}/zam.exe'),
                                  server=digest(root / f'bin{tag}/zam-server.exe'))
                and result.setdefault('build', build) == build
                and re.fullmatch(r'[a-f0-9]{12}', raw['work_id'])
                and all(re.fullmatch(r'[\w. -]{1,60}', v) for v in client.values()), 'identity')
        case['client'] = client
        for j, pair in enumerate(case['pairs'], 1):
            log = (clients.ROOT / 'target/client-acceptance' / raw['work_id'] /
                   f'{a}-memory-{j}/home/.zeroaimemory/logs/proxy.log')
            pair['evidence'] = audit(log.read_text('utf8', errors='replace'), pair['clean'])
        case['totals'] = {k: aggregate([p[k] for p in case['pairs']]) for k in ('normal', 'clean')}
        result['agents'][a] = case
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--live', action='store_true')
    parser.add_argument('--agent', choices=['codex', 'kimi-code'])
    parser.add_argument('--cli', type=Path)
    parser.add_argument('--server', type=Path)
    parser.add_argument('--codex-model')
    parser.add_argument('--kimi-test-home', type=Path)
    parser.add_argument('--kimi-model', default='k3.1-pro')
    parser.add_argument('--root', type=Path)
    parser.add_argument('--tag', type=int)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require(digest(fixture.__file__) == FROZEN and FIELD_CASES['roster'] == (
        len(fixture.roster())-1, fixture.PROBES, [3]), 'fixture changed')
    if args.live:
        require(args.agent and args.cli and args.server and (
            args.kimi_test_home if args.agent == 'kimi-code' else args.codex_model), 'missing live arguments')
        raise SystemExit(live(args))
    data = report(args.root, args.tag)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(data, f, indent=2)
        f.write('\n')
    for key, case in data['agents'].items():
        print(key, [(r['solved'], r['input'], r['input_fresh']) for r in case['totals'].values()])
    raise SystemExit(int(any(not p['clean']['passed'] or not p['normal']['passed'] or
                             any(not r.get('unchanged') or r.get('missing') for r in p['evidence'])
                             for c in data['agents'].values() for p in c['pairs'])))
