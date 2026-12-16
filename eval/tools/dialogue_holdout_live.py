"""Independent paired sample. Never merge its results into the development series."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import uuid

import dialogue_clients as clients
import dialogue_holdout
import dialogue_authority
from dialogue_http import isolated_server, require
from dialogue_paired import FIELD_CASES, read_case, aggregate
import dialogue_sequence as sequence
from dialogue_workflow import digest

FROZEN = 'b37226728debb98a8893b538b0be2a6735f1f4239a16322ebddd799cc45553d3'
AUTHORITY = '357359bc5f9cffcf7f16860df437938cb86a80a8d383137a059420c2e0adbc23'
LEGACY_WORKFLOW = 'c7f7c16ff61902c95aa4a3312533a4793f1f5c641b7f6ed54510b55198e5e155'
FIXTURES = {'freight': (dialogue_holdout, FROZEN), 'venue': (dialogue_holdout, FROZEN),
            'edition': (dialogue_authority, AUTHORITY), 'permits': (dialogue_authority, AUTHORITY)}


def checked_fixture(scene):
    fixture, expected = FIXTURES[scene]
    story, _, required = fixture.CASES[scene]
    require(digest(fixture.__file__) == expected and FIELD_CASES[scene] == (
        len(story()) - 1, sorted(set(required) - {3}), [3]), 'fixture changed')
    return story, expected


def live(args):
    story, frozen = checked_fixture(args.scene)
    a = args.agent
    cmd = a.split('-')[0]
    version = subprocess.run([cmd, '--version'], capture_output=True, encoding='utf8',
                             timeout=20, check=True).stdout.strip()
    args.cli = args.cli.resolve()
    args.clean = True
    args.fields = None
    root = clients.ROOT / 'target' / 'client-acceptance' / uuid.uuid4().hex[:12]
    result = dict(simulation=True, clean=True, paired=True, fields=args.scene, switching=False,
                  task_update=False, long_history=False, bridge=False, constrained=False, detour=0,
                  work_id=root.name, runs={}, acl={}, fixture_sha256=frozen, workflow_sha256=digest(__file__),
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
                arm = clients.run_arm(args, control, a, mode, root / key, story())
                result['runs'][key] = arm
                args.output.write_text(json.dumps(result, indent=2) + '\n', 'utf8')
                print(key, arm['passed'], flush=True)
    return int(any(not row['passed'] for row in result['runs'].values()))


def report(root, tag, scene):
    _, frozen = checked_fixture(scene)
    workflows = {digest(__file__)}
    if frozen == FROZEN:
        workflows.add(LEGACY_WORKFLOW)
    result = dict(synthetic=True, held_out=True, scene=scene, fixture_sha256=frozen,
                  audit_sha256=digest(sequence.__file__), agents={})
    for a in ('codex', 'kimi-code'):
        path = root / f'{a}-{scene}-{tag}.json'
        raw = json.loads(path.read_bytes())
        case, build, client = read_case(path, a, scene)
        require(raw['fixture_sha256'] == frozen and raw['workflow_sha256'] in workflows
                and result.setdefault('workflow', raw['workflow_sha256']) == raw['workflow_sha256']
                and build == dict(driver=digest(clients.__file__), cli=digest(root / f'bin{tag}/zam.exe'),
                                  server=digest(root / f'bin{tag}/zam-server.exe'))
                and result.setdefault('build', build) == build
                and re.fullmatch(r'[a-f0-9]{12}', raw['work_id'])
                and all(re.fullmatch(r'[\w. -]{1,60}', v) for v in client.values()), 'identity')
        case['client'] = client
        for j, pair in enumerate(case['pairs'], 1):
            log = (clients.ROOT / 'target/client-acceptance' / raw['work_id'] /
                   f'{a}-memory-{j}/home/.zeroaimemory/logs/proxy.log')
            pair['evidence'] = sequence.verify(log.read_text('utf8', errors='replace'), scene, pair['clean'])
        case['totals'] = {k: aggregate([p[k] for p in case['pairs']]) for k in ('normal', 'clean')}
        result['agents'][a] = case
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--scene', choices=FIXTURES, required=True)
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
    if args.live:
        require(args.agent and args.cli and args.server and (
            args.kimi_test_home if args.agent == 'kimi-code' else args.codex_model), 'missing live arguments')
        raise SystemExit(live(args))
    data = report(args.root, args.tag, args.scene)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(data, f, indent=2)
        f.write('\n')
    for key, case in data['agents'].items():
        print(key, [(r['solved'], r['input'], r['input_fresh']) for r in case['totals'].values()])
    raise SystemExit(int(any(not p['clean']['passed'] or not p['normal']['passed'] or
                             any(not r.get('unchanged') or r.get('missing') for r in p['evidence']['rows'])
                             for c in data['agents'].values() for p in c['pairs'])))
