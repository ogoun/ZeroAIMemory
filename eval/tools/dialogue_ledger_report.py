"""Verify original step IDs and role-specific text on a disposable Clean server."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import uuid

from dialogue_agent import Agent
from dialogue_http import isolated_server, require, step
import dialogue_ledger as ledger


def score(case, blocks):
    expected = sorted(i for values in case.sources.values() for i in values)
    selected = [b['seq'] for b in blocks]
    require(len(set(expected)) == len(expected) and selected == sorted(set(selected)), 'duplicate sources')
    texts = {b['seq']: b['text'] for b in blocks}
    bad = []
    for i in set(expected).intersection(texts):
        prompt, answer = case.steps[i - 1]
        source = 'U: ' + prompt
        options = [source + '\nA: ' + answer]
        if answer in ('OK', 'SAVED', 'Принято'):
            options.append(source)
        if texts[i] not in options:
            bad.append(i)
    return dict(name=case.name, required=case.sources, selected=selected, incomplete=sorted(bad),
                missing=sorted(set(expected) - set(selected)), extra=sorted(set(selected) - set(expected)),
                leaks=sum(any(s in text for text in texts.values()) for s in case.avoid),
                size=sum(len(t.encode()) for t in texts.values()))


def variations():
    """Unseen values and keys after development. Reuse the supported grammar."""
    for i, (identifier, left, right, x, y) in enumerate((
            ('AR-003', 'capacity', 'occupied', 141, 81),
            ('SLOT_32', 'allocated', 'consumed', 3150, 3150),
            ('ЖД-19', 'план', 'затраты', 9255, 105),
            ('BR-83', 'inflow', 'outflow', 17003, 0),
            ('ZR_012', 'opening', 'deducted', 999999, 191))):
        question = f'For {identifier}, what is current {left} minus {right}? Return only the number.'
        initial = [(f'{identifier} {right}: {y}.', 'OK'), (f'{identifier} {left}: {x}.', 'OK')]
        computed = question, str(x - y)
        wrong = question, str(x - y + 3)
        change = (f'Correction for {identifier}. {left}: {x+3}.', 'SAVED')
        # A wrong answer may accidentally match the later version. Keep its basis.
        versions = [('plain', initial + [computed], dict(inputs=[1, 2])),
                    ('changed', initial + [computed, change], dict(inputs=[1], current=[4])),
                    ('mismatch', initial + [wrong, change], dict(inputs=[1, 2], conflict=[3], current=[4])),
                    ('late', [computed, *initial], dict(inputs=[2, 3], unverified=[1])),
                    ('condition', [*initial, (question + ' Never publish.', computed[1])],
                     dict(inputs=[1, 2], restriction=[3]))]
        for variant, history, sources in versions:
            yield ledger.Case(f'variation-{i}-{variant}', history, question, sources)


def evaluate(server, vary=False):
    rows = []
    with isolated_server(server) as send:
        sid = str(uuid.uuid4())
        send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
        for case in variations() if vary else ledger.cases():
            a = Agent(send, sid, 'ledger-' + case.name, 'codex')
            a.open()
            for i, (prompt, answer) in enumerate(case.steps, 1):
                event = dict(step(i), prompt=prompt, answer=answer, agent=a.agent)
                require(a.record_step(event)['accepted'] == 1, 'source unavailable')
            packet = a.context('check', case.query, 16384, clean=True)
            require(packet['action'] == 'continue', 'incomplete request')
            rows.append(score(case, packet['blocks']))
    fixture = __file__ if vary else ledger.__file__
    return dict(synthetic=True, fixture_sha256=sha256(Path(fixture).read_bytes()).hexdigest(),
                server_sha256=sha256(server.read_bytes()).hexdigest(), observations=rows,
                exact=sum(not any(row[k] for k in ('missing', 'incomplete', 'extra', 'leaks')) for row in rows),
                size=sum(row['size'] for row in rows))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--variations', action='store_true')
    args = parser.parse_args()
    require(not args.output.exists(), 'new output path required')
    result = evaluate(args.server, args.variations)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    print(result['exact'], len(result['observations']), result['size'])
    for row in result['observations']:
        if any(row[k] for k in ('missing', 'incomplete', 'extra', 'leaks')):
            print(row['name'], row['selected'], row['missing'], row['incomplete'], row['extra'], row['leaks'])
    raise SystemExit(int(result['exact'] != len(result['observations'])))
