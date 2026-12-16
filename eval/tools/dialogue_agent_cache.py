"""Live synthetic reference-agent benchmark, separate from Codex/Kimi acceptance.

Only public fixtures may enter the model. After scoring a reply, the next
request uses the fixed historical answer in every arm (teacher forcing).
"""
import argparse
import json
from pathlib import Path
import time
import uuid

import dialogue_agent as consumer
import dialogue_choice as choice
import dialogue_envelope as envelope
from dialogue_continuity import SCENES as CONTINUITY
from dialogue_holdout_live import FIXTURES, checked_fixture
from dialogue_http import isolated_server, require, step
from dialogue_paired import CASES, FIELD_CASES
from dialogue_prefix import POLICY, CATALOG
from dialogue_roster import roster, REQUIRED, ROWS
from dialogue_sequence import fixture
from dialogue_workflow import digest

SCENES = ('migration', 'detour4', 'festival', 'transfer')
MODES = ('full', 'clean', 'columns')


def request(provider, data, expected):
    slots = provider.request('/slots')
    require(slots and all(s.get('is_processing') is False for s in slots), 'model busy')
    payload = dict(model=provider.model, temperature=0, max_tokens=96, stream=False,
                   chat_template_kwargs=dict(enable_thinking=False),
                   messages=[dict(role='system', content=POLICY),
                             dict(role='user', content=envelope.encode(data).decode())])
    start = time.monotonic()
    response = provider.request('/v1/chat/completions', payload)
    usage = choice.cost(response['usage'])
    usage['ms'] = round((time.monotonic()-start)*1000)
    # Some backends provide only timing counters. Keep those separate.
    for name in ('cache_n', 'prompt_n'):
        value = response.get('timings', {}).get(name)
        if value is not None:
            require(type(value) is int and value >= 0, 'invalid timing counter')
            usage[name] = value
    require(len(response['choices']) == 1, 'unexpected choices')
    turn = response['choices'][0]
    message = turn['message']
    require(not message.get('tool_calls'), 'unexpected tool request')
    return dict(exact=turn['finish_reason'] == 'stop' and message.get('content') == expected,
                stopped=turn['finish_reason'] == 'stop', usage=usage)


def prepare(raw, mode, history):
    require(mode in MODES and raw is not None, 'incomplete request or unknown format')
    body = json.loads(raw)
    require(body['instructions'] == POLICY and body['tools'] == [], 'unexpected grant')
    if mode == 'full':
        body['evidence'] = history.copy()
    if mode == 'columns':
        body = json.loads(envelope.fixed(raw))
    # Trusted instructions stay outside the untrusted evidence/query.
    del body['instructions']
    return body


def run_arm(send, provider, scene, mode):
    story, required, table_rows = (roster(), REQUIRED, ROWS) if scene == 'roster' else fixture(scene)
    _, probes, _ = (FIELD_CASES | CASES)[scene]
    sid = str(uuid.uuid4())
    send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
    agent = consumer.Agent(send, sid, 'layout-' + uuid.uuid4().hex, 'codex')
    agent.open()
    history, results = [], []
    for i, (q, expected) in enumerate(story):
        packet, raw = agent.model_request(f'query-{i}', q, POLICY, catalog=CATALOG)
        data = prepare(raw, mode, history)
        require(data['query'] == q, 'changed query')
        sources = {int(b['source'].removeprefix('step:'))-1: b['text'] for b in packet['blocks']}
        require(len(sources) == len(packet['blocks']) and all(0 <= n < i for n in sources), 'unknown source')
        missing = [n for n in required.get(i, []) if n not in sources or
                   (n in table_rows and not all(story[n][0].splitlines()[r] in
                    sources[n].removeprefix('U: ').splitlines() for r in (0, table_rows[n])))]
        require(not missing, 'missing source')
        agent.check_packet(packet)
        result = request(provider, data, expected)
        result.update(turn=i, setup=i == 0, probe=i in probes, records=len(history if mode == 'full' else sources))
        results.append(result)
        if mode != 'full':
            require(all(b['required'] for b in packet['blocks']), 'optional block')
            size = len(envelope.encode(data['evidence']))
            wrap = 1 + len(sources) if mode != 'columns' else size-len(envelope.encode(data['evidence']['rows']))+2
            actual = dict(packet['cost'], required=size-wrap, wrapper=wrap, optional=0, total=size)
            agent.acknowledge(packet, 1, 'included', actual, packet['blocks'])
        require(agent.record_step(dict(step(i+1), prompt=q, answer=expected, agent=agent.agent))['accepted'] == 1,
                'missing historical step')
        history.append(dict(kind='step', source=f'step:{i+1}', rev=1, text=f'U: {q}\nA: {expected}'))
    return results


def validate(rows, scene):
    count, probes, _ = (FIELD_CASES | CASES)[scene]
    require(len(rows) == count+1 and [r['turn'] for r in rows] == list(range(count+1))
            and [r['turn'] for r in rows if r['setup']] == [0]
            and [r['turn'] for r in rows if r['probe']] == probes, 'incomplete run')
    for r in rows:
        u = r['usage']
        require(type(r['exact']) is bool and type(r['stopped']) is bool and (not r['exact'] or r['stopped'])
                and all(type(u[k]) is int and u[k] >= 0 for k in ('input','output','ms')) and u['input'] > 0
                and ((u['cached'] is None and u['fresh'] is None) or
                     (all(type(u[k]) is int and u[k] >= 0 for k in ('fresh', 'cached'))
                      and u['fresh'] + u['cached'] == u['input'])), 'bad usage')


def total(rows):
    measured = [r for r in rows if not r['setup']]
    summary = dict(turns=len(measured), exact=sum(r['exact'] for r in measured),
                   probes=sum(r['probe'] for r in measured),
                   solved=sum(r['probe'] and r['exact'] for r in measured),
                   incomplete=sum(not r['stopped'] for r in measured))
    for k in ('input','output','cached','fresh','ms','cache_n','prompt_n'):
        v = [r['usage'].get(k) for r in measured]
        summary[k] = None if None in v else sum(v)
    return summary


def program(args):
    config = dict(synthetic=True, teacher_forced=True, model=None,
                  workflow=digest(__file__), consumer=digest(consumer.__file__), adapter=digest(envelope.__file__),
                  server=digest(args.server), scenes=list(args.scenes))
    require(len(set(args.scenes)) == len(args.scenes), 'duplicate scene')
    for scene in args.scenes:
        if scene in FIXTURES:
            checked_fixture(scene)
    provider = choice.Provider()
    config['model'] = provider.model
    output = args.output.resolve()
    data = dict(config=config, arms=[])
    if args.resume:
        data = json.loads(output.read_bytes())
        require(data['config'] == config, 'different trial')
    else:
        output.touch(exist_ok=False)
    plan = [(scene, i, mode) for i, modes in enumerate((MODES, MODES[::-1]))
            for scene in args.scenes for mode in modes]
    require([(r['scene'], r['order'], r['mode']) for r in data['arms']] == plan[:len(data['arms'])],
            'bad arm order')
    for r in data['arms']:
        validate(r['rows'], r['scene'])
    with isolated_server(args.server) as send:
        for scene, i, mode in plan[len(data['arms']):]:
            rows = run_arm(send, provider, scene, mode)
            validate(rows, scene)
            data['arms'].append(dict(scene=scene, order=i, mode=mode, rows=rows))
            output.write_text(json.dumps(data, indent=2)+'\n', 'utf8')
            print(scene, i, mode, total(rows), flush=True)
    data['totals'] = {m: total([r for a in data['arms'] if a['mode'] == m for r in a['rows']]) for m in MODES}
    output.write_text(json.dumps(data, indent=2)+'\n', 'utf8')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--live', action='store_true', required=True)
    parser.add_argument('--server', type=Path, required=True)
    group = parser.add_mutually_exclusive_group()
    group.add_argument('--scenes', nargs='+', choices=CONTINUITY, default=SCENES)
    group.add_argument('--continuity', dest='scenes', action='store_const', const=CONTINUITY,
                       help='all nine frozen dialogues in continuity order')
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--resume', action='store_true')
    program(parser.parse_args())
