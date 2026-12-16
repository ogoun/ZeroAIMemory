"""Independent values and order for named table scopes. No model or live data."""
import argparse
import json
from pathlib import Path
import uuid

from dialogue_agent import Agent
from dialogue_http import isolated_server, require, step
from dialogue_workflow import digest


def cases():
    for k, (code, alias, site, other, field, preposition, link) in enumerate((
        ('RF-', 'Daikon', 'Brook', 'Park', 'reserved', 'at', 'at site'),
        ('WQ_', 'Oriel', 'Cove', 'Town', 'produced', 'for', 'in region'),
        ('РС-', 'Маяк', 'Волга', 'Нева', 'ящики', 'at', 'на площадке'),
        ('ЯЩ_', 'Зенит', 'Клён', 'Ива', 'вместимость', 'for', 'в регионе'),
    )):
        pos = (5, 23, 41, 60)[k]
        key = f'{code}{pos:03}'
        alias = f'«{alias}»'
        name = f'Order {alias} uses {key} {link} ' if k < 2 else f'Заказ {alias} использует {key} {link} '
        binding = (name + site + '. Never close this order.', 'OK')
        query = (f'What is the current figure for {alias}?' if k < 2
                 else f'Какое значение у {alias} по актуальному отчёту?')

        def table(place, offset, extra=''):
            rows = [f'Row {code}{i:03} {field}: {offset+i}.' for i in range(75)]
            return ('\n'.join([f'Report {preposition} {place}.', *rows,
                               extra + 'No tools. Reply exactly RECEIVED.']), 'RECEIVED')

        correct, second = table(site, 8300), table(other, 9600)
        data = [binding, correct, second]
        for tag, story, q, required, exclude in (
                ('match', data, query, [0, 1], True),
                ('reorder', [binding, second, correct], query, [0, 2], True),
                ('other-explicit', data, query[:-1] + f' ({other})?', [0, 1, 2], False),
                ('ambiguous', data + [(name + other + '.', 'OK')], query, [0, 1, 2, 3], False),
                ('extended', [binding, correct, table(other, 9600, 'Never move records.\n')],
                 query, [0, 1, 2], False),
                ('compare', data, f'Compare {field} for {key} on {site} and {other}.', [0, 1, 2], False),
                ('no-site', data, f'What is the current {field} for {key}?', [0, 1, 2], False)):
            yield f'{tag}-{k}', story, q, required, exclude, pos


def run(server):
    rows = []
    with isolated_server(server) as send:
        sid = str(uuid.uuid4())
        send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
        for tag, story, query, ids, exclude, pos in cases():
            a = Agent(send, sid, tag, 'codex')
            a.open()
            for n, (prompt, answer) in enumerate(story, 1):
                event = dict(step(n), prompt=prompt, answer=answer, agent=a.agent)
                require(a.record_step(event)['accepted'] == 1, 'source unavailable')
            packet = a.context('lookup', query, clean=True)
            require(packet['action'] == 'continue', 'incomplete request')
            selected = [b['seq']-1 for b in packet['blocks']]
            text = '\n'.join(b['text'] for b in packet['blocks'])
            required = [str(8300+pos), 'Never close this order.']
            avoid = [str(8301+pos), str(9601+pos)]
            (avoid if exclude else required).append(str(9600+pos))
            if tag.startswith('extended'):
                required.append('Never move records.')
            missing, extra = sum(s not in text for s in required), sum(s in text for s in avoid)
            rows.append(dict(name=tag, selected=selected, missing=missing, extra=extra,
                             exact=ids == selected and missing == extra == 0))
    return dict(synthetic=True, fixture_sha256=digest(__file__), server=digest(server),
                exact=sum(r['exact'] for r in rows), observations=rows)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--server', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    require(not args.output.exists(), 'new output path required')
    result = run(args.server)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    print(result['exact'], [r for r in result['observations'] if not r['exact']])
    raise SystemExit(int(result['exact'] != len(result['observations'])))
