"""Paired live migration trial or deterministic evidence replay. No live tools."""
import argparse
import json
from pathlib import Path
import subprocess
import uuid

import dialogue_clients as clients
import dialogue_migration as fixture
from dialogue_agent import Agent
from dialogue_http import isolated_server, require, step
from dialogue_prefix import POLICY, CATALOG
from dialogue_stable import compare_prefix, encode
from dialogue_workflow import digest


SOURCES = {3: [], 4: [0, 1], 6: [0, 1, 2, 5], 10: [0, 1, 9], 11: [0, 2, 7, 9],
           12: [0, 1, 8], 13: [0, 1, 8], 14: [0], 15: [0]}


def score(n, blocks, required, avoid):
    ids = [b['seq'] - 1 for b in blocks]
    require(ids == sorted(set(ids)) and all(0 <= i < n for i in ids), 'invalid sources')
    text = '\n'.join(b['text'] for b in blocks)
    missing = [i for i, t in enumerate(required) if t not in text]
    extra = [i for i, t in enumerate(avoid) if t in text]
    return dict(turn=n, selected=ids, missing=missing, extra=extra, size=len(text.encode()),
                exact=not missing and not extra and ids == SOURCES[n])


def replay(server, tokenizer):
    from tokenizers import Tokenizer
    encoder = Tokenizer.from_file(str(tokenizer))
    encoder.no_padding()
    encoder.no_truncation()
    checks = {n: (must, avoid) for n, must, avoid in fixture.requirements()}
    require(set(checks) == set(SOURCES), 'missing labels')
    observations, rows, history, overflows = [], [], [], []
    past = {'clean': [], 'history': []}
    with isolated_server(server) as send:
        sid = str(uuid.uuid4())
        send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
        a = Agent(send, sid, 'migration', 'codex')
        a.open()
        for n, (prompt, answer) in enumerate(fixture.migration()):
            packet, raw = a.model_request(str(n+1), prompt, POLICY, catalog=CATALOG)
            if not raw and packet['cost']['required_overflow']:
                overflows.append(n)
                packet, raw = a.model_request(f'wide-{n+1}', prompt, POLICY, catalog=CATALOG, budget=16384)
            require(raw and packet['action'] == 'continue', 'incomplete request')
            body = json.loads(raw)
            if n in checks:
                observations.append(score(n, packet['blocks'], *checks[n]))
            row = dict(turn=n)
            for key, obj in [('clean', body), ('history', dict(body, evidence=history))]:
                tokens = encoder.encode(encode(obj), add_special_tokens=False).ids
                if n:
                    row[key] = compare_prefix(tokens, past[key])
                past[key].append(tokens)
            if n:
                rows.append(row)
            event = dict(step(n+1), prompt=prompt, answer=answer, agent=a.agent)
            require(a.record_step(event)['accepted'] == 1, 'source unavailable')
            history.append(dict(kind='step', source=f'step:{n+1}', rev=1, text=f'U: {prompt}\nA: {answer}'))
    totals = {k: {m: sum(r[k][m] for r in rows) for m in ('tokens', 'last', 'best')} for k in past}
    return dict(synthetic=True, fixture_sha256=digest(fixture.__file__), workflow_sha256=digest(__file__),
                server=digest(server), tokenizer=digest(tokenizer), observations=observations,
                exact=sum(o['exact'] for o in observations), size=sum(o['size'] for o in observations),
                default_overflow=overflows, unit='tokenized_json', rows=rows, totals=totals)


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
    report = dict(simulation=True, independent=False, clean=True, paired=True, fields='migration',
                  switching=False, task_update=False, long_history=False, bridge=False,
                  constrained=False, detour=0, acl={}, runs={}, work_id=root.name,
                  versions={agent: dict(version=version, model=getattr(args, cmd + '_model'))},
                  script_sha256=digest(clients.__file__), workflow_sha256=digest(__file__),
                  migration_sha256=digest(fixture.__file__),
                  binary_sha256=dict(cli=digest(args.cli), server=digest(args.server)))
    with isolated_server(args.server, control=True) as control:
        report['acl'][agent] = clients.permissions(control, agent)
        for index, order in enumerate((('normal', 'memory'), ('memory', 'normal')), 1):
            for mode in order:
                key = f'{agent}-{mode}-{index}'
                arm = clients.run_arm(args, control, agent, mode, root / key, fixture.migration())
                report['runs'][key] = arm
                args.output.write_text(json.dumps(report, indent=2) + '\n', 'utf8')
                print(key, arm['passed'], flush=True)
    return int(any(not row['passed'] for row in report['runs'].values()))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--live', action='store_true')
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--cli', type=Path)
    parser.add_argument('--tokenizer', type=Path)
    parser.add_argument('--agent', choices=['codex', 'kimi-code'])
    parser.add_argument('--codex-model')
    parser.add_argument('--kimi-model', default='k3.1-pro')
    parser.add_argument('--kimi-test-home', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if args.live:
        if not (args.agent and args.cli and (args.kimi_test_home if args.agent == 'kimi-code' else args.codex_model)):
            parser.error('specify --agent, --cli and the matching model or test home')
        args.output.touch(exist_ok=False)
        raise SystemExit(live(args))
    if not args.tokenizer:
        parser.error('specify --tokenizer for offline replay')
    result = replay(args.server, args.tokenizer)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    print(result['exact'], result['size'], result['totals'])
    for row in result['observations']:
        print(row)
