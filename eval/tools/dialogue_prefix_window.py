"""Offline upper bounds for reusing identical JSON token prefixes within a session."""
import argparse
from collections import Counter
import json
from pathlib import Path
import uuid

import dialogue_agent as consumer
from dialogue_continuity import SCENES
from dialogue_http import isolated_server, require, step
from dialogue_paired import CASES, FIELD_CASES
from dialogue_prefix import POLICY, CATALOG, common
from dialogue_roster import roster, REQUIRED, ROWS
from dialogue_sequence import fixture
from dialogue_stable import encode
from dialogue_workflow import digest


class Window:
    """Synthetic token IDs only. One instance per mode, dialogue and authorization context."""
    def __init__(self):
        self.recent = []
        self.anchor = None

    def observe(self, tokens, has_evidence):
        # Both two-slot policies admit the last prompt. The second keeps either
        # the previous prompt or the last nonempty one across empty detours.
        last = common(self.recent[-1], tokens) if self.recent else 0
        fifo = max(last, common(self.recent[0], tokens)) if self.recent else 0
        anchor = max(last, common(self.anchor, tokens)) if self.anchor else last
        size = len(tokens)
        self.recent = self.recent[-1:] + [tokens]
        if has_evidence:
            self.anchor = tokens
        return Counter(tokens=size, last=size-last, fifo2=size-fifo, anchored2=size-anchor,
                       block128_last=size-last//128*128, block128_fifo2=size-fifo//128*128,
                       block128_anchored2=size-anchor//128*128)


def scene_report(send, name, encoder):
    story, required, targets = (roster(), REQUIRED, ROWS) if name == 'roster' else fixture(name)
    count, _, detours = (CASES | FIELD_CASES)[name]
    require(count == len(story)-1, 'incomplete dialogue')
    sid = str(uuid.uuid4())
    send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
    agent = consumer.Agent(send, sid, 'window-' + uuid.uuid4().hex, 'codex')
    agent.open()
    windows = {mode: Window() for mode in ('full', 'clean')}
    history = []
    result = dict(overflow=[], missing={}, modes={m: dict(total=Counter(), phases={}) for m in windows})
    for i, (q, answer) in enumerate(story):
        packet, raw = agent.model_request(f'query-{i}', q, POLICY, catalog=CATALOG)
        full = dict(instructions=POLICY, tools=[], evidence=history, query=q)
        if raw is None:
            require(packet['action'] == 'original' and packet['cost']['required_overflow'], 'unexpected recovery')
            result['overflow'].append(i)
            clean = full
        else:
            clean = json.loads(raw)
            require(raw == encode(clean).encode() and dict(clean, evidence=history) == full, 'changed request')
            selected = {int(b['source'].removeprefix('step:'))-1: b['text'] for b in clean['evidence']}
            require(len(selected) == len(clean['evidence']) and all(0 <= n < i for n in selected), 'bad source')
            missing = [n for n in required.get(i, []) if n not in selected or
                       (n in targets and not all(story[n][0].splitlines()[j] in
                        selected[n].removeprefix('U: ').splitlines() for j in (0, targets[n])))]
            if missing:
                result['missing'][i] = missing
        for mode, body in [('full', full), ('clean', clean)]:
            # Encode once. No alternative is allowed to add a token or alter a grant.
            tokens = encoder.encode(encode(body), add_special_tokens=False).ids
            stats = windows[mode].observe(tokens, bool(body['evidence']))
            if not i:
                continue
            phase = 'detour' if i in detours else 'return' if i-1 in detours else 'other'
            totals = result['modes'][mode]
            totals['total'].update(stats)
            totals['phases'].setdefault(phase, Counter()).update(stats)
        event = dict(step(i+1), prompt=q, answer=answer, agent=agent.agent)
        require(agent.record_step(event)['accepted'] == 1, 'missing step')
        history.append(dict(kind='step', source=f'step:{i+1}', rev=1, text=f'U: {q}\nA: {answer}'))
    return result


def report(server, tokenizer):
    from tokenizers import Tokenizer
    encoder = Tokenizer.from_file(str(tokenizer))
    encoder.no_padding()
    encoder.no_truncation()
    with isolated_server(server.resolve()) as send:
        scenes = {s: scene_report(send, s, encoder) for s in SCENES}
    totals = {m: sum((v['modes'][m]['total'] for v in scenes.values()), Counter()) for m in ('full', 'clean')}
    return dict(synthetic=True, setup_excluded=True, provider_calls=0, unit='tokenized_json',
                overflow_policy='full', tokenizer=digest(tokenizer), server=digest(server),
                driver=digest(__file__), consumer=digest(consumer.__file__), scenes=scenes, totals=totals)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--tokenizer', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    data = report(args.server, args.tokenizer)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(data, f, indent=2)
        f.write('\n')
    print(data['totals'])
    raise SystemExit(int(any(v['overflow'] or v['missing'] for v in data['scenes'].values())))
