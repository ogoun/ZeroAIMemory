"""Lossless layouts, offline ablation and cost of a selector. No model calls."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re
import uuid

import dialogue_agent as agent
import dialogue_envelope as envelope
import dialogue_layout as layout
from dialogue_http import isolated_server, require, step
from dialogue_prefix import POLICY, CATALOG
from dialogue_sequence import fixture
from dialogue_stable import compare_prefix
from dialogue_workflow import digest


def read_helper(path, server, tokenizer, sample, texts, count):
    trial = json.loads(path.read_bytes())
    build = trial['builds'][str(sample['tag'])]
    require(trial['synthetic'] and trial['tokenizer'] == tokenizer and build['server'] == server
            and re.fullmatch(r'qwen[\w.-]+', trial['helper'], flags=re.I)
            and re.fullmatch('[a-f0-9]{64}', trial['script'])
            and trial.get('format', 'pilot') in ('free', 'schema', 'pilot'), 'unmatched helper')
    rows = build['scenarios']['festival']['rows']
    _, required, _ = fixture('festival')
    totals = Counter()
    trials = []
    for r, original in zip(rows, sample['festival']['rows'], strict=True):
        require({k:v for k,v in r.items() if k != 'helper'} == original, 'different input or candidate set')
        n = r['turn']
        if 'helper' not in r:
            continue
        data = r['helper']
        ids, usage = data['ids'], data['usage']
        require(n in required and type(data['valid']) is bool
                and all(type(i) is int for i in ids) and sorted(set(ids)) == ids
                and set(ids) <= set(r['ids']) and (data['valid'] or ids == sorted(r['ids']))
                and data['missing'] == sorted(set(required[n]) - set(ids)), 'invalid candidate ids')
        require(all(type(usage[x]) is int and usage[x] >= 0 for x in ('input', 'output', 'ms', 'cached'))
                and usage['input'] > 0 and usage['cached'] <= usage['input'], 'incomplete usage')
        saving = r['clean']['tokens'] - count(restrict(texts[n], ids))
        require(data['saved'] == saving and data['net'] == saving - usage['input'] - usage['output'],
                'wrong net amount')
        totals.update(valid=int(data['valid']), missing_turns=int(bool(data['missing'])), saved=saving,
                      input=usage['input'], output=usage['output'], cached=usage['cached'], ms=usage['ms'],
                      net=data['net'])
        trials.append(dict(turn=n, valid=data['valid'], ids=ids, missing=data['missing'], saved=saving,
                           usage={x:usage[x] for x in ('input', 'output', 'cached', 'ms')}))
    require([r['turn'] for r in trials] == sorted(k for k, v in required.items() if v), 'missing trial')
    return dict(model=trial['helper'], format=trial.get('format', 'pilot'), script=trial['script'],
                raw_sha256=digest(path), totals=totals, trials=trials)


def restrict(raw, ids):
    # Offline only. Keep complete original blocks, including every answer and
    # every line inside a selected block. No fields are generated from labels.
    obj = json.loads(raw)
    obj['evidence'] = [b for b in obj['evidence'] if int(b['source'][5:])-1 in ids]
    require(len(obj['evidence']) == len(ids), 'mandatory source missing')
    return envelope.encode(obj)


def measure(server, scene, reference, tokens):
    script, required, _ = fixture(scene)
    past = {k: [] for k in ('clean', 'smaller', 'labelled')}
    texts, rows = {}, []

    def count(raw):
        return len(tokens(raw))

    with isolated_server(server) as send:
        sid = str(uuid.uuid4())
        send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
        a = agent.Agent(send, sid, 'layout', 'codex')
        a.open()
        for i, (q, answer) in enumerate(script):
            packet, raw = a.model_request(f'query-{i}', q, POLICY, catalog=CATALOG)
            require(packet['action'] == 'continue' and raw is not None, 'incomplete context')
            texts[i] = raw
            short = envelope.smaller(raw, count)
            require(envelope.expand(short) == raw, 'changed facts or order')
            rated = restrict(raw, required[i]) if i in required else raw
            row = dict(turn=i, switched=short != raw, annotated=i in required)
            for k, payload in [('clean', raw), ('smaller', short), ('labelled', rated)]:
                ids = tokens(payload)
                if i:
                    row[k] = compare_prefix(ids, past[k])
                past[k].append(ids)
            if i:
                ref = reference['rows'][i-1]
                require(ref['turn'] == i and row['clean'] == ref['clean'] and not ref['overflow']
                        and not ref.get('missing') and row['smaller']['tokens'] ==
                        min(ref[k]['tokens'] for k in ('clean','columns')), 'layout mismatch')
                rows.append(row)
            event = dict(step(i+1), prompt=q, answer=answer, agent=a.agent)
            require(a.record_step(event)['accepted'] == 1, 'source unavailable')
    totals = {k: {m: sum(r[k][m] for r in rows) for m in ('tokens', 'last', 'best')} for k in past}
    return dict(totals=totals, rows=rows), texts


def report(args):
    from tokenizers import Tokenizer
    enc = Tokenizer.from_file(str(args.tokenizer))
    enc.no_padding()
    enc.no_truncation()
    tokenizer = digest(args.tokenizer)
    server = args.root / f'bin{args.tag}/zam-server.exe'
    src = json.loads(args.reference.read_bytes())
    block = src['builds'][str(args.tag)]
    require(src['synthetic'] and not src['helper'] and src['tokenizer'] == tokenizer
            and src['script'] == digest(layout.__file__) and block['server'] == digest(server), 'different reference')
    data = dict(synthetic=True, tag=args.tag, reference=digest(args.reference), script=digest(__file__),
                consumer=digest(agent.__file__), adapter=digest(envelope.__file__), unit='tokenized_json',
                scenarios={}, helpers=[])

    def tokens(raw):
        return enc.encode(raw.decode(), add_special_tokens=False).ids

    for scene, sample in block['scenarios'].items():
        result, texts = measure(server, scene, sample, tokens)
        data['scenarios'][scene] = result
        print(scene, result['totals'])
        if scene == 'festival':
            for path in args.helper:
                run = read_helper(path, block['server'], tokenizer, dict(tag=args.tag, festival=sample),
                                  texts, lambda raw: len(tokens(raw)))
                data['helpers'].append(run)
                print(run['format'], run['totals'])
    return data


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--root', type=Path, required=True)
    parser.add_argument('--tag', type=int, required=True)
    parser.add_argument('--reference', type=Path, required=True)
    parser.add_argument('--tokenizer', type=Path, required=True)
    parser.add_argument('--helper', type=Path, nargs='*', default=[])
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require(not args.output.exists(), 'output already exists')
    data = report(args)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(data, f, indent=2)
        f.write('\n')
