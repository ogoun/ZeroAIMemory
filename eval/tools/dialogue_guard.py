"""Paired live transfer trial and deterministic provenance checks."""
import argparse
import json
from pathlib import Path
import subprocess
import uuid

import dialogue_clients as clients
import dialogue_transfer as fixture
from dialogue_agent import Agent
from dialogue_http import isolated_server, require, step
from dialogue_workflow import digest


def replay(server):
    rows = []
    story = fixture.transfer()
    cases = [(story[:i], story[i][0], required) for i, required in fixture.REQUIRED.items()]
    cases += list(fixture.controls())
    with isolated_server(server) as send:
        sid = str(uuid.uuid4())
        send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
        for k, (past, query, required) in enumerate(cases):
            a = Agent(send, sid, f'guard-{k}', 'codex')
            a.open()
            for n, (prompt, answer) in enumerate(past, 1):
                event = dict(step(n), prompt=prompt, answer=answer, agent=a.agent)
                require(a.record_step(event)['accepted'] == 1, 'source unavailable')
            packet = a.context('lookup', query, clean=True)
            blocks = {b['seq'] - 1: b['text'] for b in packet['blocks']}
            require(len(blocks) == len(packet['blocks']) and list(blocks) == sorted(blocks), 'bad source')
            missing = []
            for n in required:
                prompt = past[n][0]
                lines = prompt.splitlines()
                needed = [lines[0], lines[fixture.ROWS[n]]] if n in fixture.ROWS else [prompt]
                if not all(s in blocks.get(n, '') for s in needed):
                    missing.append(n)
            overflow = packet['action'] != 'continue' or packet['cost']['required_overflow']
            rows.append(dict(case=k, turn=len(past), selected=list(blocks), required=required,
                             missing=missing, overflow=overflow, size=sum(len(s.encode()) for s in blocks.values())))
    return dict(synthetic=True, fixture=digest(fixture.__file__), workflow=digest(__file__),
                server=digest(server), rows=rows)


def live(args):
    agent = args.agent
    cmd = agent.split('-')[0]
    version = subprocess.run([cmd, '--version'], capture_output=True, encoding='utf8',
                             timeout=20, check=True).stdout.strip()
    args.cli = args.cli.resolve()
    args.clean = True
    args.fields = None
    require(clients.independent_turns(args) == {3}, 'inconsistent independent turn')
    root = clients.ROOT / 'target' / 'client-acceptance' / uuid.uuid4().hex[:12]
    report = dict(simulation=True, independent=False, clean=True, paired=True, fields='transfer',
                  switching=False, task_update=False, long_history=False, bridge=False,
                  constrained=False, detour=0, acl={}, runs={}, work_id=root.name,
                  versions={agent: dict(version=version, model=getattr(args, cmd + '_model'))},
                  script_sha256=digest(clients.__file__), workflow_sha256=digest(__file__),
                  transfer_sha256=digest(fixture.__file__),
                  binary_sha256=dict(cli=digest(args.cli), server=digest(args.server)))
    with isolated_server(args.server, control=True) as control:
        report['acl'][agent] = clients.permissions(control, agent)
        for index, order in enumerate((('normal', 'memory'), ('memory', 'normal')), 1):
            for mode in order:
                key = f'{agent}-{mode}-{index}'
                arm = clients.run_arm(args, control, agent, mode, root / key, fixture.transfer())
                report['runs'][key] = arm
                args.output.write_text(json.dumps(report, indent=2) + '\n', 'utf8')
                print(key, arm['passed'], flush=True)
    return int(any(not row['passed'] for row in report['runs'].values()))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--live', action='store_true')
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--cli', type=Path)
    parser.add_argument('--agent', choices=['codex', 'kimi-code'])
    parser.add_argument('--codex-model')
    parser.add_argument('--kimi-model', default='k3.1-pro')
    parser.add_argument('--kimi-test-home', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require(not args.output.exists(), 'new output path required')
    if args.live:
        require(args.agent and args.cli and getattr(args, args.agent.split('-')[0] + '_model'), 'missing client')
        raise SystemExit(live(args))
    result = replay(args.server)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    print([(r['case'], r['missing'], r['overflow']) for r in result['rows'] if r['missing'] or r['overflow']])
    raise SystemExit(int(any(r['missing'] or r['overflow'] for r in result['rows'])))
