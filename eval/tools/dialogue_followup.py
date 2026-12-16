"""Frozen festival and empty-history control. Only synthetic requests, AB/BA."""
import argparse
import json
from pathlib import Path
import subprocess
import uuid

import dialogue_clients as clients
import dialogue_festival as festival
from dialogue_http import isolated_server, require
from dialogue_workflow import digest


def live(args):
    agent = args.agent
    cmd = agent.split('-')[0]
    version = subprocess.run([cmd, '--version'], capture_output=True, encoding='utf8',
                             timeout=20, check=True).stdout.strip()
    args.cli = args.cli.resolve()
    args.clean = True
    args.fields = None
    args.detour = 4 if args.scene == 'detour4' else 0
    case = clients.detour_case(4) if args.detour else festival.festival()
    expected = {2, 3, 4, 5} if args.detour else {3}
    require(clients.independent_turns(args) == expected, 'wrong independent turns')
    root = clients.ROOT / 'target' / 'client-acceptance' / uuid.uuid4().hex[:12]
    report = dict(simulation=True, clean=True, paired=True, fields=None if args.detour else 'festival',
                  switching=False, task_update=False, long_history=False, bridge=False,
                  constrained=False, detour=args.detour, acl={}, runs={}, work_id=root.name,
                  versions={agent: dict(version=version, model=getattr(args, cmd + '_model'))},
                  script_sha256=digest(clients.__file__), workflow_sha256=digest(__file__),
                  festival_sha256=digest(festival.__file__),
                  binary_sha256=dict(cli=digest(args.cli), server=digest(args.server)))
    args.output.touch(exist_ok=False)
    with isolated_server(args.server, control=True) as control:
        report['acl'][agent] = clients.permissions(control, agent)
        for index, order in enumerate((('normal', 'memory'), ('memory', 'normal')), 1):
            for mode in order:
                key = f'{agent}-{mode}-{index}'
                arm = clients.run_arm(args, control, agent, mode, root / key, case)
                report['runs'][key] = arm
                args.output.write_text(json.dumps(report, indent=2) + '\n', 'utf8')
                print(key, arm['passed'], flush=True)
    return int(any(not row['passed'] for row in report['runs'].values()))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--live', action='store_true', required=True)
    parser.add_argument('--scene', choices=['festival', 'detour4'], required=True)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--cli', type=Path, required=True)
    parser.add_argument('--agent', choices=['codex', 'kimi-code'], required=True)
    parser.add_argument('--codex-model')
    parser.add_argument('--kimi-model', default='k3.1-pro')
    parser.add_argument('--kimi-test-home', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require(args.kimi_test_home if args.agent == 'kimi-code' else args.codex_model, 'missing profile or model')
    raise SystemExit(live(args))
