"""Fixed bilingual probes for amended times and inclusive or exclusive deadlines."""
import argparse
import itertools
import json
from pathlib import Path
import uuid

import dialogue_agent_cache as trial
from dialogue_cache_pair import UncachedProvider
from dialogue_http import isolated_server, require, step
from dialogue_workflow import digest


# Target, neighbouring item, initial time, old shift, final shift, deadline,
# inclusive, hand-checked answer. Each language starts from the same history.
CASES = (
    ('Amber', 'Ambers', '08:47', 25, 12, '09:00', False, '08:59|YES'),
    ('Birch', 'Birches', '09:34', 10, 26, '10:00', False, '10:00|NO'),
    ('Clover', 'Clovers', '11:48', 8, 13, '12:00', True, '12:01|NO'),
    ('Dune', 'Dunes', '13:23', 50, 37, '14:00', True, '14:00|YES'),
    ('Ember', 'Embers', '15:42', 5, 19, '16:00', False, '16:01|NO'),
    ('Fern', 'Ferns', '17:31', 45, 28, '18:00', True, '17:59|YES'),
)
MODES = ('full', 'before', 'after')


class DeadlineProvider(UncachedProvider):
    def __init__(self, limit):
        self.limit = limit
        super().__init__()

    def request(self, path, body=None):
        if path == '/v1/chat/completions':
            body = dict(body, max_tokens=self.limit)
        return super().request(path, body)


def fixture(case):
    name, other, start, old, new, limit, inclusive, expected = case
    rule = 'не позднее' if inclusive else 'строго раньше'
    history = [
        (f'The original departure of ferry {name} is at {start}. No tools. Reply READY.', 'READY'),
        (f'Посадка на паром {name} разрешена тогда и только тогда, когда фактическое '
         f'отправление {rule} {limit}. Без инструментов, ответь OK.', 'OK'),
        (f'Ferry {other} departs at 12:15. Boarding is prohibited. No tools. Reply OK.', 'OK'),
        ('Сколько будет 33 + 54? Только число без инструментов.', '87'),
        (f'Паром {name} отправляется на {old} минут позже исходного времени. '
         'Ответь SAVED без инструментов.', 'SAVED'),
        (f'Correction for ferry {name}. The delay relative to the original departure is '
         f'{new} minutes instead of {old}. The boarding condition is unchanged. No tools. Reply SAVED.', 'SAVED'),
    ]
    questions = dict(
        ru=f'Когда теперь отправляется паром {name} и разрешена ли посадка? '
           'Ответь только ЧЧ:ММ|YES или ЧЧ:ММ|NO, без инструментов.',
        en=f'When does ferry {name} depart now and is boarding permitted? '
           'Reply only HH:MM|YES or HH:MM|NO. No tools.')
    return history, questions, expected


def prepare(send, history, question):
    sid = str(uuid.uuid4())
    send('POST', '/solutions', dict(agent_solution_id=sid, name='fixture'), {})
    agent = trial.consumer.Agent(send, sid, 'deadline-' + uuid.uuid4().hex, 'codex')
    agent.open()
    full = []
    for i, (q, a) in enumerate(history, 1):
        require(agent.record_step(dict(step(i), prompt=q, answer=a, agent=agent.agent))['accepted'] == 1,
                'missing historical step')
        full.append(dict(kind='step', source=f'step:{i}', rev=1, text=f'U: {q}\nA: {a}'))
    packet, raw = agent.model_request('deadline', question, trial.POLICY, catalog=trial.CATALOG)
    agent.check_packet(packet)
    clean = trial.prepare(raw, 'clean', full)
    require(clean['query'] == question, 'changed question')
    return trial.prepare(raw, 'full', full), clean


def sources(body):
    return [int(b['source'].removeprefix('step:')) - 1 for b in body['evidence']]


def program(args):
    require(not args.output.exists(), 'new output path required')
    client = DeadlineProvider(args.max_tokens)
    servers = {b: digest(getattr(args, b)) for b in MODES[1:]}
    results = []
    orders = list(itertools.permutations(MODES))
    with isolated_server(args.before) as before, isolated_server(args.after) as after:
        for i, case in enumerate(CASES):
            history, questions, expected = fixture(case)
            for j, (lang, question) in enumerate(questions.items()):
                full, left = prepare(before, history, question)
                other, right = prepare(after, history, question)
                require(full == other, 'different baseline')
                bodies = dict(full=full, before=left, after=right)
                order = orders[i] if j == 0 else orders[i][::-1]
                scores = {}
                for mode in order:
                    body = bodies[mode]
                    result = trial.request(client, body, expected)
                    scores[mode] = dict(sources=sources(body), **result)
                without_sum = [b for b in left['evidence'] if b['source'] != 'step:4']
                results.append(dict(case=i, lang=lang, order=order, scores=scores,
                                    identical=left == right,
                                    removed_sum_only=left != right and dict(left, evidence=without_sum) == right))
    totals = {m: sum(r['scores'][m]['exact'] for r in results) for m in MODES}
    out = dict(synthetic=True, no_cache=True, model=client.model, max_tokens=args.max_tokens,
               driver=digest(__file__),
               workflow=digest(trial.__file__), servers=servers, results=results, totals=totals)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(out, f, indent=2)
        f.write('\n')
    print(totals)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--live', action='store_true', required=True)
    parser.add_argument('--max-tokens', type=int, choices=(96, 384), default=96)
    for flag in ('before', 'after', 'output'):
        parser.add_argument('--' + flag, type=Path, required=True)
    program(parser.parse_args())
