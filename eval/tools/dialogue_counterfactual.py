"""Synthetic changes to previous answers and source selection. Emit positions and costs only."""
import argparse
import json
from pathlib import Path
import uuid

from dialogue_agent import Agent
from dialogue_http import isolated_server, require, step
import dialogue_migration
import dialogue_transfer
from dialogue_prefix import POLICY, CATALOG
from dialogue_stable import compare_prefix, encode
from dialogue_workflow import digest


def replay(send, sid, name, story, answers, requests=None):
    agent = Agent(send, sid, name, 'codex')
    agent.open()
    rows = {}
    for n, (prompt, default) in enumerate(story):
        if requests is not None:
            packet, raw = agent.model_request(f'query-{n}', prompt, POLICY, catalog=CATALOG)
            require(raw, 'missing request')
            requests.append(json.loads(raw))
        elif not n:
            packet = None
        else:
            packet = agent.context(f'query-{n}', prompt, clean=True)
        if n:
            require(packet['action'] == 'continue' and not packet['cost']['required_overflow'],
                    'cannot compare incomplete projections')
            blocks = packet['blocks']
            rows[n] = {b['seq'] - 1: b['text'] for b in blocks}
            require(len(rows[n]) == len(blocks) and list(rows[n]) == sorted(rows[n])
                    and all(0 <= i < n for i in rows[n]), 'bad source')
        event = dict(step(n + 1), prompt=prompt, answer=answers.get(n, default), agent=agent.agent)
        require(agent.record_step(event)['accepted'] == 1, 'source unavailable')
    return rows


def costs(requests, selections, tokenizer):
    """Post-hoc control. Only remove whole extras at pre-labelled turns."""
    from tokenizers import Tokenizer
    encoder = Tokenizer.from_file(str(tokenizer))
    encoder.no_padding()
    encoder.no_truncation()
    rows, history = [], []
    past = {k: [] for k in ('history', 'clean', 'labelled')}
    for n, (request, (prompt, answer)) in enumerate(zip(requests, dialogue_transfer.transfer(), strict=True)):
        sources = selections.get(n, {})
        required = dialogue_transfer.REQUIRED.get(n, list(sources))
        require(set(required) <= set(sources), 'cannot trim missing evidence')
        kept = []
        for (i, text), block in zip(sources.items(), request['evidence'], strict=True):
            require(block['text'] == text and block['source'] == f'step:{i+1}', 'misaligned projection')
            if i in required:
                kept.append(block)
        row = dict(turn=n, removed=sorted(set(sources) - set(required)))
        for key, body in [('history', dict(request, evidence=history)), ('clean', request),
                          ('labelled', dict(request, evidence=kept))]:
            tokens = encoder.encode(encode(body), add_special_tokens=False).ids
            if n:
                row[key] = compare_prefix(tokens, past[key])
            past[key].append(tokens)
        if n:
            rows.append(row)
        history.append(dict(kind='step', source=f'step:{n+1}', rev=1, text=f'U: {prompt}\nA: {answer}'))
    totals = {k: {m: sum(r[k][m] for r in rows) for m in ('tokens', 'last', 'best')} for k in past}
    return dict(tokenizer=digest(tokenizer), unit='tokenized_json', rows=rows, totals=totals)


def sample(server):
    with isolated_server(server) as send:
        sid = str(uuid.uuid4())
        send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
        requests = []
        other = replay(send, sid, 'transfer', dialogue_transfer.transfer(), {}, requests)
        story = dialogue_migration.migration()
        variants = dict(reference={}, site={12: 'MAPLE'}, labels={12: 'BIRCH|MAPLE'},
                        disputed={12: '4681|4750'}, invented={12: 'MAPLE', 14: 'Светлана'})
        results = {}
        for case, answers in variants.items():
            rows = replay(send, sid, case, story, answers)
            if case == 'reference':
                reference = rows
            selected = {str(n): list(rows[n]) for n in (13, 14, 15)}
            require(all(story[0][0] in rows[n].get(0, '') for n in (13, 14, 15)), 'lost binding')
            for n in (1, 8):
                table = story[n][0].splitlines()
                require(all(table[i] in rows[13].get(n, '') for i in (0, 37)), 'lost value')
            if case == 'disputed':
                require(answers[12] in rows[13].get(12, ''), 'lost disagreement')
            if case == 'invented':
                require(answers[14] in rows[15].get(14, ''), 'lost unsupported name')
            results[case] = selected
        neighbors = {str(n): [i for i, line in enumerate(story[t][0].splitlines()[1:-1], 1)
                              if i != 37 and line in reference[n].get(t, '')] for n, t in [(2, 1), (9, 8)]}
        return other, requests, dict(server=digest(server), variants=results, neighbors=neighbors)


def compare(before, after, tokenizer):
    left, previous, first = sample(before)
    right, current, last = sample(after)
    require(list(left) == list(right), 'incomplete replay')
    changed = [n for n in left if left[n] != right[n] or previous[n] != current[n]]
    return dict(synthetic=True, driver=digest(__file__), migration=digest(dialogue_migration.__file__),
                transfer_cost=costs(current, right, tokenizer),
                transfer=digest(dialogue_transfer.__file__), transfer_turns=len(right),
                transfer_changed=changed, before=first, after=last)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--before', required=True, type=Path)
    parser.add_argument('--after', required=True, type=Path)
    parser.add_argument('--tokenizer', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    result = compare(args.before, args.after, args.tokenizer)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    print(result['transfer_changed'], result['before']['neighbors'], result['after']['neighbors'])
    print(result['transfer_cost']['totals'])
    raise SystemExit(int(bool(result['transfer_changed']) or any(result['after']['neighbors'].values())))
