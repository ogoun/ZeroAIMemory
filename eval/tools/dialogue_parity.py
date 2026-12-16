"""Replay the same public history against two local servers without calling a model."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import uuid

import dialogue_agent as consumer
from dialogue_http import isolated_server, require, step
from dialogue_matrix import ALL
from dialogue_prefix import POLICY, CATALOG
from dialogue_roster import roster, REQUIRED, ROWS
from dialogue_sequence import fixture
from dialogue_workflow import digest


BUDGET, WIDE = 4096, 16384


def describe(raw, overflow, story, turn, required, targets):
    """Keep only digests, sizes and source positions, including on diagnostic retries."""
    body = json.loads(raw)
    require(body['instructions'] == POLICY and body['tools'] == [] and body['query'] == story[turn][0],
            'changed instructions, permissions or query')
    sources, tables = [], {}
    for block in body['evidence']:
        number = int(block['source'].removeprefix('step:')) - 1
        require(block['source'] == f'step:{number+1}' and block['kind'] == 'step'
                and 0 <= number < turn and number not in sources, 'invalid source')
        sources.append(number)
        if number in targets:
            lines = block['text'].removeprefix('U: ').splitlines()
            original = story[number][0].splitlines()
            if number in required:
                require(all(original[j] in lines for j in (0, targets[number])), 'missing table row')
            tables[str(number)] = len(lines)
    require(set(required).issubset(sources), 'missing source')
    return dict(overflow=overflow, request_bytes=None if overflow else len(raw),
                diagnostic_bytes=len(raw) if overflow else None, sha256=sha256(raw).hexdigest(),
                sources=sources, table_lines=tables)


def replay(binary, scenes=ALL):
    rows = {}
    with isolated_server(binary.resolve()) as send:
        for scene in scenes:
            story, required, targets = (roster(), REQUIRED, ROWS) if scene == 'roster' else fixture(scene)
            sid = str(uuid.uuid4())
            send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
            agent = consumer.Agent(send, sid, 'replay-' + uuid.uuid4().hex, 'codex')
            agent.open()
            for i, (query, expected) in enumerate(story):
                packet, raw = agent.model_request(f'query-{i}', query, POLICY, catalog=CATALOG, budget=BUDGET)
                overflow = raw is None
                if overflow:
                    require(packet['cost']['required_overflow'], 'unexpected recovery')
                    _, raw = agent.model_request(f'wide-{i}', query, POLICY, catalog=CATALOG, budget=WIDE)
                    require(raw is not None, 'diagnostic budget insufficient')
                rows[scene, i] = describe(raw, overflow, story, i, required.get(i, []), targets)
                # No model call or delivery acknowledgement. Append only the fixed history.
                event = dict(step(i+1), prompt=query, answer=expected, agent=agent.agent)
                require(agent.record_step(event)['accepted'] == 1, 'missing historical step')
    return rows


def compare(before, after):
    require(before and before.keys() == after.keys(), 'different coverage')
    changes = [dict(scene=s, turn=t, before=before[s, t], after=after[s, t])
               for s, t in before if before[s, t] != after[s, t]]
    def summary(data):
        payload = json.dumps([(s, t, row) for (s, t), row in data.items()], sort_keys=True).encode()
        return dict(sha256=sha256(payload).hexdigest(),
                    overflow=[dict(scene=s, turn=t) for (s, t), row in data.items() if row['overflow']])
    return dict(turns=len(before), before=summary(before), after=summary(after), changes=changes)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--authority', action='store_true', help='include Edition and Permits')
    for name in ('before', 'after', 'output'):
        parser.add_argument('--' + name, type=Path, required=True)
    args = parser.parse_args()
    scenes = ALL
    if args.authority:
        from dialogue_continuity import SCENES, NEW, checked_fixture
        for scene in NEW:
            checked_fixture(scene)
        scenes = SCENES
    result = dict(synthetic=True, setup_included=True, scenes=scenes, budget=BUDGET, diagnostic_budget=WIDE,
                  workflow=digest(__file__), consumer=digest(consumer.__file__),
                  servers=dict(before=digest(args.before), after=digest(args.after)),
                  **compare(replay(args.before, scenes), replay(args.after, scenes)))
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    print(result['turns'], 'turns, changed', [(r['scene'], r['turn']) for r in result['changes']])
