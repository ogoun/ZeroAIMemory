"""Live synthetic dispatch. Use the existing isolated AB/BA client harness."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import uuid

import dialogue_clients as clients
import dialogue_dispatch as scenario
from dialogue_http import isolated_server, require


def digest(path):
    h = sha256()
    with Path(path).open('rb') as binary:
        for chunk in iter(lambda: binary.read(1 << 20), b''):
            h.update(chunk)
    return h.hexdigest()


def run(args):
    agent = args.agent
    cmd = agent.split('-')[0]
    version = subprocess.run([cmd, '--version'], capture_output=True, encoding='utf8',
                             timeout=20, check=True).stdout.strip()
    args.cli = args.cli.resolve()
    args.clean = True
    args.fields = None
    require(clients.independent_turns(args) == {3}, 'inconsistent independent turn')
    root = clients.ROOT / 'target' / 'client-acceptance' / uuid.uuid4().hex[:12]
    report = dict(simulation=True, independent=False, clean=True, paired=True, fields='dispatch',
                  switching=False, task_update=False, long_history=False, bridge=False,
                  constrained=False, detour=0, acl={}, runs={}, work_id=root.name,
                  versions={agent: dict(version=version, model=getattr(args, cmd + '_model'))},
                  script_sha256=digest(clients.__file__), workflow_sha256=digest(__file__),
                  dispatch_sha256=digest(scenario.__file__),
                  binary_sha256=dict(cli=digest(args.cli), server=digest(args.server)))
    args.output.parent.mkdir(exist_ok=True, parents=True)
    with args.output.open('x', encoding='utf8'):
        pass
    with isolated_server(args.server, control=True) as control:
        report['acl'][agent] = clients.permissions(control, agent)
        for index, order in enumerate((('normal', 'memory'), ('memory', 'normal')), 1):
            for mode in order:
                key = f'{agent}-{mode}-{index}'
                arm = clients.run_arm(args, control, agent, mode, root / key, scenario.dispatch())
                report['runs'][key] = arm
                args.output.write_text(json.dumps(report, indent=2) + '\n', 'utf8')
                print(key, arm['passed'], flush=True)
    return int(any(not row['passed'] for row in report['runs'].values()))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--live', action='store_true', required=True)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--cli', type=Path, required=True)
    parser.add_argument('--agent', choices=['codex', 'kimi-code'], required=True)
    parser.add_argument('--codex-model')
    parser.add_argument('--kimi-model', default='k3.1-pro')
    parser.add_argument('--kimi-test-home', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if args.agent == 'kimi-code' and not args.kimi_test_home:
        parser.error('specify --kimi-test-home')
    if args.agent == 'codex' and not args.codex_model:
        parser.error('specify --codex-model')
    raise SystemExit(run(args))
