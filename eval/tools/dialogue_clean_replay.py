"""Replay labeled evidence against a disposable Clean server without any model calls."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import uuid

from dialogue_agent import Agent
from dialogue_clients import (bridge_case, detour_case, restriction_case,
                              switching_case, update_case)
from dialogue_http import isolated_server, require, step
from dialogue_fields import cases


def labeled():
    # Keep both the positive and the forbidden set explicit. Cases may have
    # other acceptable evidence. A retained guard is not an unrelated fact.
    bridge = bridge_case()
    yield 'lookup', bridge[:4], bridge[4][0], ['CT-063', bridge[4][1]], ['CT-036', 'Willow']
    yield 'correction', bridge[:5], bridge[5][0], ['Never loan'], ['CT-036', 'Willow']
    yield 'return', bridge[:7], bridge[7][0], ['Cedar', 'Never loan', 'Лазурь'], ['CT-036', 'Willow']
    for n in (1, 4):
        case = detour_case(n)
        yield f'return-{n}', case[:-1], case[-1][0], ['FN-29', 'Never dispatch'], ['Вычисли']
        yield f'independent-{n}', case[:-2], case[-2][0], [], ['FN-29', 'Fern']
    routes = [('Линия Рябина связана с маршрутом RS-81.', 'OK'),
              ('RS-18 travels to Bari.', 'OK'), ('RS-81 travels to Cadiz.', 'OK')]
    yield 'english-id', routes, 'Куда ведёт линия Рябина?', ['Cadiz'], ['Bari']
    yield 'format', routes, 'Куда ведёт линия Рябина? Ответь только TRAVELS TO CITY.', ['Cadiz'], ['Bari']
    yield 'explicit', routes, 'Where does RS-81 travel?', ['Cadiz'], ['Bari']
    # /zam cancel step:N cancels a restriction. An ordinary fact cannot be
    # cancelled by this command and must not be used as a positive fixture.
    restricted = [('Для линии Рябина используй только RS-81.', 'OK'), *routes[1:]]
    yield 'cancel', restricted + [('/zam cancel step:1', 'OK')], 'Куда ведёт линия Рябина?', [], ['Cadiz', 'Bari']
    yield 'durable', [('Use JSON for every response.', 'OK'), ('Paris is sunny.', 'OK')], \
        'What is 31 + 42?', ['JSON'], ['Paris']
    yield 'exclude', [('Never publish the record.', 'OK'), ('Previous record?', 'MR-82')], \
        'Look up record. Do not use previous answers.', ['Never publish'], ['MR-82']
    yield 'answer', [('Which corridor?', 'Corridor VX-33'), ('Which station?', 'East station')], \
        'Repeat the previous answer.', ['East station'], ['VX-33']
    yield 'table', restriction_case(True, False, 160)[:6], 'В таблице найди 3-072.', \
        ['3-072'], ['3-071', '3-073', '0-072']
    yield 'two-digit', [('AA starts in Lyon.', 'OK'), ('AB starts in Boston.', 'OK')], \
        'Where is AA?', ['Lyon'], ['Boston']
    yield 'receipt', [('Peak K4 is 387m. Reply exactly READ.', 'READ'),
                      ('Peak K9 is 713m. Reply exactly READ.', 'READ')], \
        'Height of K4? Reply exactly in meters.', ['387m'], ['713m']
    yield 'code-in-answer', [('Blue relates to which unit?', 'RD-03'),
                             ('RD-03 travels to Paris.', 'OK')], \
        'Where does blue go?', ['Paris', 'RD-03'], []
    yield 'not-transitive', [('Blue belongs to RD-03.', 'OK'), ('RD-03 uses VX-20.', 'OK'),
                             ('VX-20 has 4 wheels.', 'OK')], 'What does blue use?', ['VX-20'], ['wheels']


def additional():
    # Written after the initial selector was frozen. Preserve failures here.
    # Each marker is matched literally, including case.
    issues = [('Build JL-7 failed in tokenizer.rs.', 'Logged'),
              ('Build JL-17 failed in parser.rs.', 'Logged')]
    yield 'filename', issues, 'Which build failed in tokenizer.rs?', ['JL-7'], ['JL-17']
    yield 'both', issues, 'Compare JL-17 and JL-7.', ['tokenizer.rs', 'parser.rs'], []
    yield 'second', [('Какие варианты хранения?', '1. SQLite\n2. Parquet')], 'Подробно про второй вариант.', ['Parquet'], []
    # A reply containing a short value must remain visible after a digression.
    stock = [('Какой код у посылки «Ирис»?', 'BF-60'),
             ('Which tray holds BF-60?', 'Q2'), ('Сколько будет 6 + 8?', '14')]
    yield 'via-answer', stock, 'В каком лотке «Ирис»?', ['BF-60', 'Q2'], ['6 + 8']
    yield 'negation', stock, 'Код посылки «Ирис»? Не используй прошлые ответы.', [], ['BF-60', 'Q2']
    yield 'russian-case', [('Куратор проекта Светляк — Елена из Омска.', 'OK'),
                           ('Экспозиция Ветер находится в Перми.', 'OK')], \
        'Кто занимается Светляком?', ['Елена'], ['Перми']
    yield 'policy', [('Для всех ответов используй Markdown.', 'OK'),
                     ('Название лодки — Fjord.', 'OK')], 'Сколько будет 4 + 8?', ['Markdown'], ['Fjord']
    yield 'local-only', [('Inspect this report. Reply only PASS or FAIL.', 'PASS'),
                         ('Rainfall was 14 mm.', 'OK')], 'Rainfall?', ['14 mm'], ['Inspect this report']
    yield 'short-name', [('Стенд ЮГ расположен в Сочи.', 'OK'), ('Стенд СВ расположен в Туле.', 'OK')], \
        'Где расположен ЮГ?', ['Сочи'], ['Туле']
    yield 'resolved', [('Архив Zinnia в шкафу 12. Не выноси из здания.', 'OK'),
                       ('Поправка для Zinnia, шкаф 18.', 'OK'), ('Музыка?', 'Блюз')], \
        'Zinnia можно вынести? Где искать?', ['Не выноси', 'шкаф 18'], ['Блюз']
    yield 'quantity', [('Oak cost 42 EUR.', 'OK'), ('Pine cost 24 EUR.', 'OK')], \
        'What is the sum of Oak and Pine?', ['42 EUR', '24 EUR'], []
    yield 'temporal', [('When was sprint Atlas?', 'March'), ('When was sprint Polaris?', 'April')], \
        'When was Atlas?', ['March'], ['April']


def scripts():
    return dict(short=restriction_case(), long=restriction_case(True, False, 160),
                protected=restriction_case(True, True, 160), switch=switching_case(),
                detour1=detour_case(1), detour4=detour_case(4), bridge=bridge_case(), update=update_case())


def evaluate(binary, extra=False, fields=None, provenance=False, dispatch=False):
    result = dict(synthetic=True, observations=[], replay={})
    with isolated_server(binary) as send:
        solution = str(uuid.uuid4())
        send('POST', '/solutions', dict(agent_solution_id=solution, name='fixture'), {})

        def session(name):
            a = Agent(send, solution, name, 'codex')
            a.open()
            return a

        def write(a, i, pair):
            prompt, answer = pair
            event = dict(step(i), prompt=prompt, answer=answer, agent=a.agent)
            require(a.record_step(event)['accepted'] == 1, 'record failed')

        def select(a, i, query):
            packet = a.context(f'q{i}', query, 16384, clean=True)
            require(packet['action'] == 'continue', 'incomplete context')
            return [(b['seq'], b['text']) for b in packet['blocks']]

        if dispatch:
            from dialogue_dispatch import dispatch as scenario, requirements
            result.update(fixture_sha256=sha256(
                Path(__file__).with_name('dialogue_dispatch.py').read_bytes()).hexdigest(),
                server_sha256=sha256(binary.read_bytes()).hexdigest())
            story = scenario()
            a = session('dispatch')
            checks = {i: (must, avoid) for i, must, avoid in requirements()}
            for i, pair in enumerate(story):
                if i in checks:
                    must, avoid = checks[i]
                    blocks = select(a, i + 1, pair[0])
                    if i in (6, 8):
                        # A selected heading alone cannot prove the quantity.
                        for seq, block in blocks:
                            if seq == 2:
                                require('Bin DK-046 stock: 3422.' in block.splitlines(),
                                        'selected stock table without the source row')
                    text = '\n'.join(t for _, t in blocks)
                    result['observations'].append(dict(name=i, selected=[j - 1 for j, _ in blocks],
                        required=len(must), missing=sum(m not in text for m in must),
                        forbidden=len(avoid), extra=sum(m in text for m in avoid),
                        size=sum(len(t.encode()) for _, t in blocks)))
                write(a, i + 1, pair)
            return result
        if provenance:
            from dialogue_provenance import trials
            result.update(fixture_sha256=sha256(
                Path(__file__).with_name('dialogue_provenance.py').read_bytes()).hexdigest(),
                server_sha256=sha256(binary.read_bytes()).hexdigest())
            for name, history, query, expected in trials():
                a = session('audit-' + name)
                for i, pair in enumerate(history, 1):
                    write(a, i, pair)
                blocks = select(a, len(history) + 1, query)
                selected = [i for i, _ in blocks]
                result['observations'].append(dict(name=name, selected=selected, expected=expected,
                    missing=len(set(expected) - set(selected)), extra=len(set(selected) - set(expected)),
                    size=sum(len(t.encode()) for _, t in blocks)))
            return result
        fixtures = cases(fields) if fields else additional() if extra else labeled()
        for name, history, query, must, avoid in fixtures:
            a = session('label-' + name)
            for i, pair in enumerate(history, 1):
                write(a, i, pair)
            blocks = select(a, len(history) + 1, query)
            text = '\n'.join(t for _, t in blocks)
            result['observations'].append(dict(name=name, selected=[i for i, _ in blocks],
                required=len(must), missing=sum(m not in text for m in must),
                forbidden=len(avoid), extra=sum(m in text for m in avoid)))
        if fields:
            result.update(fields=fields, fixture_sha256=sha256(
                Path(__file__).with_name('dialogue_fields.py').read_bytes()).hexdigest())
            return result
        if extra:
            result['additional'] = True
            return result
        # Cover both registration races. The first turn may be local only.
        # This replay checks step selection, not external task records or model usage.
        for name, case in scripts().items():
            for first in (0, 1):
                key = f'{name}-{first}'
                a = session('case-' + key)
                digests = []
                for i, pair in enumerate(case):
                    if i:
                        blocks = select(a, i + 1, pair[0])
                        digests.append(sha256(json.dumps(blocks, ensure_ascii=False).encode()).hexdigest())
                    if i >= first:
                        write(a, i + 1, pair)
                result['replay'][key] = digests
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    group = parser.add_mutually_exclusive_group()
    group.add_argument('--additional', action='store_true', help='use the later evidence set only')
    group.add_argument('--fields', choices=['dev', 'holdout'])
    group.add_argument('--provenance', action='store_true')
    group.add_argument('--dispatch', action='store_true')
    args = parser.parse_args()
    require(not args.output.exists(), 'new output path required')
    report = evaluate(args.server, args.additional, args.fields, args.provenance, args.dispatch)
    with args.output.open('x', encoding='utf8', newline='\n') as out:
        json.dump(report, out, indent=2)
        out.write('\n')
    errors = [r for r in report['observations'] if r['extra'] or r['missing']]
    print(len(report['observations']), 'cases', len(errors), 'with missing or extra evidence', errors)
    raise SystemExit(int(bool(errors)))
