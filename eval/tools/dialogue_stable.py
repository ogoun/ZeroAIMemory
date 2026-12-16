"""Reference agent. Count tokens of the exact JSON; no completions or vendor cache assumptions."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import uuid

from dialogue_agent import Agent
from dialogue_clients import bridge_case
from dialogue_fields import archive, manifest
from dialogue_http import isolated_server, require, step
from dialogue_prefix import POLICY, CATALOG, common
from dialogue_provenance import handover


def compare_prefix(tokens, past):
    shared = [common(p, tokens) for p in past]
    return dict(tokens=len(tokens), last=len(tokens)-shared[-1],
                best=len(tokens)-max(shared))


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(',', ':'), allow_nan=False)


def operand_control(n, obj, ids):
    """Post-hoc dispatch ablation only. Never apply this to a live request."""
    # Turn numbers include setup at zero. Only omit the previously
    # calculated answers if the inputs and prior outputs are as labelled.
    cases = {6: ([0, 1, 4, 5], [4]), 8: ([0, 1, 4, 6, 7], [4, 6]),
             9: ([0, 5, 6, 7, 8], [6, 8])}
    if n not in cases:
        return obj, []
    from dialogue_dispatch import dispatch
    script = dispatch()
    expected, drop = cases[n]
    require(ids == [i + 1 for i in expected] and len(ids) == len(obj['evidence'])
            and script[n][0] == obj['query'], 'different operand trial')
    keep = []
    for i, block in zip(expected, obj['evidence']):
        require(block['source'] == f'step:{i + 1}' and block['kind'] == 'step', 'wrong source')
        if i == 1:
            require('Bin DK-046 stock: 3422.' in block['text'].splitlines(), 'missing stock row')
        else:
            prompt, answer = script[i]
            # Acknowledgements on the original user records may be absent.
            require(block['text'] == f'U: {prompt}\nA: {answer}' or
                    (i not in drop and block['text'] == f'U: {prompt}'), 'changed source')
        if i not in drop:
            keep.append(block)
    return dict(obj, evidence=keep), [i + 1 for i in drop]


def evaluate(tokenizer, server, *, dispatch=False, operands=False):
    require(not operands or dispatch, 'operands requires dispatch')
    from tokenizers import Tokenizer
    encoder = Tokenizer.from_file(str(tokenizer))
    encoder.no_padding()
    encoder.no_truncation()
    result = dict(synthetic=True, tokenizer=sha256(tokenizer.read_bytes()).hexdigest(),
                  server=sha256(server.read_bytes()).hexdigest(),
                  unit='tokenized_json', cases={})
    if dispatch:
        import dialogue_dispatch
        scenarios = [('dispatch', dialogue_dispatch.dispatch())]
        result['fixture_sha256'] = sha256(Path(dialogue_dispatch.__file__).read_bytes()).hexdigest()
        if operands:
            fixture = Path(dialogue_dispatch.__file__).read_text(encoding='utf8')
            require(sha256(fixture.encode()).hexdigest() ==
                    '1072cc118c4a27b731770705b8ad1dafa9d10fdc8ebadb4564c1853b33839604',
                    'operand labels apply only to the frozen dispatch fixture')
            result['posthoc'] = True
            result['setup_id'] = 1
    else:
        scenarios = [('bridge', bridge_case()), ('archive', archive()),
                     ('manifest', manifest()), ('handover', handover())]
    with isolated_server(server) as send:
        sid = str(uuid.uuid4())
        send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
        for scene, script in scenarios:
            a = Agent(send, sid, scene, 'codex')
            a.open()
            past, history, rows = {}, [], []
            for n, (prompt, answer) in enumerate(script):
                packet, selected = a.model_request(str(n+1), prompt, POLICY, catalog=CATALOG)
                require(selected is not None, 'incomplete request')
                obj = json.loads(selected)
                require(obj['tools'] == [] and obj['instructions'] == POLICY and
                        obj['query'] == prompt and encode(obj).encode() == selected, 'unexpected envelope')
                ids = [b['seq'] for b in packet['blocks']]
                require(ids == sorted(set(ids)), 'evidence reordered')
                record = dict(selected=ids, digest=sha256(selected).hexdigest())
                variants = dict(clean=obj, history=dict(obj, evidence=history),
                                id_first=dict(turn=n+1, **obj), id_last=dict(obj, turn=n+1))
                if dispatch:
                    # Size-only control. Never grant a tool on a no-tools request.
                    variants['catalog'] = dict(obj, tools=[CATALOG[k] for k in sorted(CATALOG)])
                    if operands:
                        variants['operands'], record['omitted'] = operand_control(n, obj, ids)
                for key, body in variants.items():
                    tokens = encoder.encode(encode(body), add_special_tokens=False).ids
                    require(tokens and all(type(t) is int for t in tokens), 'invalid tokenizer response')
                    previous = past.setdefault(key, [])
                    if previous:
                        record[key] = compare_prefix(tokens, previous)
                    previous.append(tokens)
                if n:
                    rows.append(record)
                event = dict(step(n+1), prompt=prompt, answer=answer, agent=a.agent)
                require(a.record_step(event)['accepted'] == 1, 'source unavailable')
                history.append(dict(kind='step', source=f'step:{n+1}', rev=1,
                                    text=f'U: {prompt}\nA: {answer}'))
            result['cases'][scene] = rows
    result['totals'] = {key: {metric: sum(row[key][metric] for rows in result['cases'].values() for row in rows)
                              for metric in ('tokens', 'last', 'best')} for key in past}
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--tokenizer', type=Path, required=True)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--dispatch', action='store_true')
    parser.add_argument('--operands', action='store_true', help='post-hoc dispatch size control only')
    args = parser.parse_args()
    require(not args.output.exists(), 'new output path required')
    result = evaluate(args.tokenizer, args.server, dispatch=args.dispatch, operands=args.operands)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    print(result['totals'])
