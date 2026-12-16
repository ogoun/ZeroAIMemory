"""Post-hoc control on short synthetic histories. No changes to the proxy or acceptance labels."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import uuid

import dialogue_clients as clients
import dialogue_migration as fixture
from dialogue_http import isolated_server, require
from dialogue_workflow import digest


def pattern(previous, query):
    """Describe one previous numeric response without copying any of its values."""
    prompt, answer = previous
    suffix = r'\b(?:Reply|Return) only ([A-Z]{2,20}(?:\|[A-Z]{2,20}){1,5})\.(?: No tools\.)?$'
    before, current = (re.search(suffix, text) for text in (prompt, query))
    if not before or not current:
        return None
    ids = [re.findall(r'\b[A-Z]{2,8}-[0-9]{2,8}\b', text) for text in (prompt, query)]
    labels = before[1].split('|')
    values = answer.split('|')
    if (len(ids[0]) != 1 or ids[0] != ids[1] or len(values) != len(labels)
            or len(set(labels)) != len(labels) or not all(re.fullmatch('[0-9]{1,16}', s) for s in values)):
        return None
    return 'Previous format: ' + before[1] + ' → ' + '|'.join('number' for _ in values) + '.'


def scenario(add_shape):
    story = fixture.migration()
    query = story[12]
    shape = pattern(story[11], query[0])
    require(shape, 'unrecognized example')
    result = [story[0]]
    for n in (1, 8):
        lines = story[n][0].splitlines()
        kept = [lines[0], lines[37]]
        if add_shape and n == 8:
            kept.append(shape)
        result.append(('\n'.join([*kept, lines[-1], '[…]']), story[n][1]))
    return [*result, query]


def run(args):
    a = args.agent
    args.cli = args.cli.resolve()
    args.fields = 'format'
    cmd = a.split('-')[0]
    version = subprocess.run([cmd, '--version'], capture_output=True, encoding='utf8',
                             timeout=20, check=True).stdout.strip()
    require(re.fullmatch(r'[\w. -]{1,60}', version), 'unknown version')
    model = getattr(args, cmd + '_model')
    require(re.fullmatch(r'[\w.-]{1,60}', model), 'unknown model')
    root = clients.ROOT / 'target' / 'client-acceptance' / uuid.uuid4().hex[:12]
    result = dict(synthetic=True, posthoc=True, mode='normal', client=a, version=version, model=model,
                  fixture=digest(fixture.__file__), workflow=digest(__file__), driver=digest(clients.__file__),
                  cli=digest(args.cli), server=digest(args.server), trials=[])
    args.output.touch(exist_ok=False)
    with isolated_server(args.server, control=True) as control:
        for i, shape in enumerate([False, True, True, False]):
            data = clients.run_arm(args, control, a, 'normal', root / f'{a}-control-{i}', scenario(shape))
            rows = data['turns']
            require(not (data['v2'] or data['receipts'] or data['fallback'] or data['overflow'])
                    and len(rows) == 4 and all(t['exact'] for t in rows[:-1])
                    and all(not t['calls'] and t['matched'] and t['status'] == 200 for t in rows[1:]),
                    'different history, unexpected tools or failed usage check')
            last = rows[-1]
            result['trials'].append(dict(shape=shape, exact=last['exact'], usage=last['usage']))
            args.output.write_text(json.dumps(result, indent=2) + '\n', 'utf8')
            print(a, shape, last['exact'], flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--live', action='store_true', required=True)
    parser.add_argument('--agent', choices=['codex','kimi-code'], required=True)
    parser.add_argument('--cli', type=Path, required=True)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--codex-model')
    parser.add_argument('--kimi-test-home', type=Path)
    parser.add_argument('--kimi-model', default='k3.1-pro')
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require(args.kimi_test_home if args.agent == 'kimi-code' else args.codex_model, 'missing profile')
    run(args)
