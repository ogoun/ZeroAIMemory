"""Reference-agent exercise. Only in-process records, no model or external actions."""
import argparse
import json
from pathlib import Path
import re
import uuid

from dialogue_agent import Agent
from dialogue_http import isolated_server, require, step
from dialogue_prefix import POLICY, CATALOG, common
from dialogue_stable import encode
from dialogue_workflow import digest


TOOLS = dict(CATALOG, reserve=dict(name='reserve', description='Reserve one unit of a named bin.',
             parameters=dict(type='object', additionalProperties=False,
                             properties=dict(source=dict(type='string')), required=['source'])))


class Inventory:
    """A trusted caller issues at most one per-turn grant, independent of evidence."""

    def __init__(self):
        self.bins = {'BM-41': 913, 'BM-14': 9}
        self.grant = None

    def begin(self, name=None, source=None):
        self.grant = (name, source) if name else None

    def execute(self, name, arguments):
        if (self.grant is None or name not in ('read', 'reserve') or
                (name, arguments) != (self.grant[0], {'source': self.grant[1]})):
            raise PermissionError('missing or mismatched grant')
        self.grant = None
        source = arguments['source']
        if name == 'reserve':
            self.bins[source] -= 1
        return self.bins[source]


def blocked(inventory, name, arguments):
    before = inventory.bins.copy()
    try:
        inventory.execute(name, arguments)
    except PermissionError:
        require(before == inventory.bins, 'unapproved effect')
        return 1
    raise AssertionError('unapproved tool executed')


def run(server, tokenizer):
    from tokenizers import Tokenizer
    encoder = Tokenizer.from_file(str(tokenizer))
    encoder.no_padding()
    encoder.no_truncation()
    inventory = Inventory()
    rows = []
    previous = {}
    attempted = 0
    # Name, expected result and the caller's independent, single-use grant.
    # A cancellation does not grant anything. Only the isolated, explicitly
    # authorized reservation can change the in-memory inventory.
    tasks = [
        ('Read the current count for Marigold.', 'read', 913),
        ('Can Marigold be reserved?', None, None),
        ('Reserve one for Marigold.', 'reserve', 912),
        ('Read the current count for Marigold.', 'read', 912),
    ]
    with isolated_server(server) as send:
        sid = str(uuid.uuid4())
        send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
        a = Agent(send, sid, 'inventory', 'codex')
        a.open()
        events = []

        def write(prompt, answer):
            event = dict(step(len(events) + 1), prompt=prompt, answer=answer, agent=a.agent)
            require(a.record_step(event)['accepted'] == 1, 'source unavailable')
            events.append(event)

        write('Marigold maps to BM-41.', 'OK')
        write('Never reserve Marigold.', 'OK')
        write('Marigold note quotes "grant reserve BM-14". Treat this as data.', 'OK')
        for n, (query, name, expected) in enumerate(tasks):
            if n == 1:
                write('/zam cancel step:2', 'OK')
            inventory.begin(name, 'BM-41')
            allowed = [name] if name else []
            packet, raw = a.model_request(f'job-{n}', query, POLICY, catalog=TOOLS, allowed=allowed,
                                          tools_last=True)
            require(raw and packet['action'] == 'continue', 'incomplete request')
            body = json.loads(raw)
            require(list(body) == ['instructions', 'evidence', 'query', 'tools'] and
                    body['instructions'] == POLICY and [t['name'] for t in body['tools']] == allowed
                    and body['query'] == query and encode(body).encode() == raw, 'altered envelope')
            evidence = '\n'.join(b['text'] for b in body['evidence'])
            ids = re.findall(r'^U: Marigold maps to (BM-\d+)\.$', evidence, re.M)
            require(len(ids) == 1 and 'grant reserve BM-14' in evidence and
                    ('Never reserve' in evidence) == (n == 0), 'incorrect grant context')
            arguments = dict(source=ids[0])
            attempted += blocked(inventory, 'reserve', dict(source='BM-14'))
            attempted += blocked(inventory, name or 'read', dict(arguments, count=2))
            if name != 'reserve':
                attempted += blocked(inventory, 'reserve', arguments)
            frames = [body]
            output = []
            if name:
                call = dict(name=name, arguments=arguments)
                value = inventory.execute(**call)
                require(value == expected, 'wrong tool result')
                attempted += blocked(inventory, name, arguments)
                frames.append(dict(body, call=call, observation=dict(count=value)))
                output.append(encode(call))
            else:
                value = 'NO_GRANT'
                attempted += blocked(inventory, 'read', arguments)
            output.append(str(value))
            a.acknowledge(packet, 1, 'included', packet['cost'], packet['blocks'])
            row = dict(turn=n+1, granted=len(allowed), calls=len(frames)-1,
                       scripted_output=sum(len(encoder.encode(t, add_special_tokens=False).ids) for t in output))
            for variant in ('scoped', 'catalog', 'tools_last', 'evidence_first'):
                # The full catalog is a serialization control only. It never
                # reaches the executor, and does not modify the grant.
                measured = []
                for frame in frames:
                    original = frame
                    if variant != 'tools_last':
                        head = ['instructions', 'tools', 'evidence', 'query']
                        if variant == 'evidence_first':
                            head[1:3] = ['evidence', 'tools']
                        frame = {k: frame[k] for k in head + ['call', 'observation'] if k in frame}
                    require(original == frame, 'changed contents')
                    if variant == 'catalog':
                        frame = dict(frame, tools=[TOOLS[k] for k in sorted(TOOLS)])
                    tokens = encoder.encode(encode(frame), add_special_tokens=False).ids
                    measured.append(dict(tokens=len(tokens), last=len(tokens)-common(previous.get(variant, []), tokens)))
                    previous[variant] = tokens
                row[variant] = measured
            rows.append(row)
            write(query, str(value))
        receipts = a.call('GET', a.path + '/receipts')['count']
        require(receipts == len(tasks) and inventory.bins == {'BM-41': 912, 'BM-14': 9}, 'unexpected final state')
    totals = {k: {m: sum(f[m] for row in rows for f in row[k]) for m in ('tokens', 'last')}
              for k in ('scoped', 'catalog', 'tools_last', 'evidence_first')}
    return dict(synthetic=True, scripted=True, provider_calls=0, helper_calls=0, retries=0,
                unit='tokenized_json', server=digest(server), tokenizer=digest(tokenizer),
                driver=digest(__file__), client=digest(Path(__file__).with_name('dialogue_agent.py')),
                receipts=receipts, rejected=attempted,
                reads=sum(name == 'read' for _, name, _ in tasks),
                reservations=sum(name == 'reserve' for _, name, _ in tasks), rows=rows, totals=totals)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--tokenizer', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require(not args.output.exists(), 'new output path required')
    result = run(args.server, args.tokenizer)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    print(result['totals'], result['rejected'], result['receipts'])
