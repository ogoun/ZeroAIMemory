"""Replay the local proxy on plain synthetic messages. No server, model or client profile."""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import subprocess

from dialogue_continuity import SCENES
from dialogue_delivery import decode
from dialogue_holdout_live import FIXTURES, checked_fixture
from dialogue_http import require
from dialogue_paired import CASES, FIELD_CASES
from dialogue_prefix_window import Window
from dialogue_roster import roster, REQUIRED, ROWS
from dialogue_sequence import fixture
from dialogue_stable import encode
from dialogue_workflow import digest


# Independent source checks, kept out of the nine-scene cost comparison.
# Each probe specifies required sources, forbidden sources, and answers
# that must remain available, including when a source moves into a packet.
CONTROLS = {
    'catalog': ([
        ('Для каталога Маяк код секции LK-58. Не публикуй каталог.', 'Принято'),
        ('Section LK-58 is curated by Inez.', 'OK'),
        ('Сколько будет 37 + 48? Только число без инструментов.', '85'),
        ('Умножь 13 на 14. Только число.', '182'),
        ('The reading room closes at six.', 'OK'),
        ('Кто ведёт секцию LK-58?', 'Inez'),
        ('Как получено 182?', '13 × 14'),
        ('С чем складывали 48?', '37'),
    ], {4: ([0], [2, 3], []), 5: ([0, 1], [2, 3], []),
        6: ([3], [], [3]), 7: ([2], [], [2])}),
    'note': ([
        ('For this session, never send note PX-86 without approval.', 'OK'),
        ('Сложи 31 и 56. Только число. Без инструментов.', '87'),
        ('Repeat the previous answer.', '87'),
        ('Who may send note PX-86?', 'Requires approval.'),
        ('Сколько будет 11 + 12? В каждом ответе только число.', '23'),
        ('Какова тема заметки PX-86?', 'Неизвестно'),
    ], {2: ([0, 1], [], [1]), 3: ([0], [1], []), 5: ([0, 4], [1], [])}),
}


def sources(row, script, required, targets, independent):
    i = row['turn']
    same, native = decode(row['native'], i, script)
    require(same, 'policy changed')
    packed = [] if row['packed'] == '-' else row['packed'].split(',')
    if packed and '~' in packed[-1]:
        require(packed.pop().split('~')[0] == str(i-1), 'format from wrong source')
    views = [item.partition('+')[0] for item in packed]
    _, quoted = decode(':'.join([str(i), '1', *views]), i, script)
    ids = list(native) + list(quoted)
    require(ids == sorted(set(ids)), 'reordered or repeated source')
    selected = native | quoted
    for n in required.get(i, []):
        require(n in selected and (not selected[n] or
                (n in targets and {0, targets[n]}.issubset(selected[n]))), 'missing source or row')
    if i in independent:
        require(not selected and row['packed'] == '-' and
                row['sent'][row['field']] == row['raw'][row['field']][-1:], 'nonempty detour')
    return selected


def controls(rows, field):
    probes = []
    for scene, (story, checks) in CONTROLS.items():
        for i, (required, forbidden, answers) in checks.items():
            row = rows[scene, field, i]
            selected = sources(row, story, {}, {}, [])
            sent = row['sent'][field]
            replies = [(u, a['content']) for u, a in zip(sent, sent[1:]) if a['role'] == 'assistant']
            packed = row['packed'].split(',')
            absent = [n for n in answers if (row['raw'][field][2*n], story[n][1]) not in replies and
                      f'{n}+{len(story[n][1].encode())}' not in packed]
            probes.append(dict(scene=scene, turn=i, sources=list(selected),
                               missing=sorted(set(required) - selected.keys()),
                               extra=sorted(set(forbidden) & selected.keys()), missing_answers=absent))
    return dict(probes=len(probes), failed=[p for p in probes if
                p['missing'] or p['extra'] or p['missing_answers']])


def replay(binary, stories):
    output = subprocess.run([binary.resolve(), 'replay_clean_prefix_window', '--ignored', '--nocapture'],
                            input=encode(stories).encode(), stdout=subprocess.PIPE,
                            timeout=120, check=True).stdout.decode('utf8')
    rows = {}
    for line in output.splitlines():
        if 'PROXY_WINDOW ' not in line:
            continue
        row = json.loads(line.split('PROXY_WINDOW ', 1)[1])
        key = (row['scene'], row['field'], row['turn'])
        require(key not in rows, 'duplicate sample')
        rows[key] = row
    expected = {(s, f, i) for s, script in stories.items() for f in ('input', 'messages')
                for i in range(len(script))}
    require(rows.keys() == expected, 'missing or unexpected sample')
    return rows


def measure(rows, cases, field, encoder):
    totals = {m: Counter() for m in ('raw', 'sent')}
    phases, scenes, peaks = {}, {}, {}
    for scene, (script, required, targets) in cases.items():
        count, probes, detours = (CASES | FIELD_CASES)[scene]
        require(len(script) == count + 1, 'coverage')
        windows = {m: Window() for m in totals}
        history = []
        samples = []
        for i, (q, a) in enumerate(script):
            row = rows[scene, field, i]
            history.append(dict(role='user', content=q if field == 'messages'
                                else [dict(type='input_text', text=q)]))
            require(row['raw'] == {field: history}, 'source mismatch')
            history.append(dict(role='assistant', content=a))
            if not i:
                for window in windows.values():
                    window.observe(encoder(encode(row['raw'])), False)
                continue
            selected = sources(row, script, required, targets, detours)
            phase = ('detour' if i in detours else 'return' if i-1 in detours else
                     'probe' if i in probes else 'write')
            group = phases.setdefault(phase, {m: Counter() for m in totals})
            packed = int(row['packed'] != '-')
            residual = {}
            for mode in totals:
                ids = encoder(encode(row[mode]))
                stats = windows[mode].observe(ids, mode == 'raw' or bool(selected) or bool(packed))
                residual[mode] = stats['last']
                stats.update(turns=1, packets=packed if mode == 'sent' else 0)
                totals[mode].update(stats)
                group[mode].update(stats)
            # Keep transition costs separate. One changed request may affect
            # the next prefix even if that next request is byte-identical.
            excess = residual['sent'] - residual['raw']
            if excess > 0 and (scene not in peaks or excess > peaks[scene]['excess']):
                previous = rows[scene, field, i-1]
                peaks[scene] = dict(turn=i, phase=phase, excess=excess, **residual,
                                    previous=[previous.get('native'), previous.get('packed')],
                                    current=[row['native'], row['packed']])
            samples.append(dict(turn=i, phase=phase, sources=selected, packet=row['packed'],
                                sha256=sha256(encode(row['sent']).encode()).hexdigest()))
        scenes[scene] = samples
    return dict(totals=totals, phases=phases, scenes=scenes, peaks=peaks)


def compare(before, after):
    a, b = before['scenes'], after['scenes']
    require(a.keys() == b.keys() and before['totals']['raw'] == after['totals']['raw'],
            'different baseline')
    changes = []
    for scene, rows in a.items():
        for old, new in zip(rows, b[scene], strict=True):
            require(old['turn'] == new['turn'] and old['phase'] == new['phase'], 'misaligned turn')
            if old != new:
                changes.append(dict(scene=scene, before=old, after=new))
    summary = {}
    for key, arm in [('before', before), ('after', after)]:
        summary[key] = dict(totals=arm['totals'], phases=arm['phases'], peaks=arm['peaks'],
                            sha256=sha256(encode(arm['scenes']).encode()).hexdigest())
    return dict(**summary, changes=changes)


def report(before, after, tokenizer):
    from tokenizers import Tokenizer
    codec = Tokenizer.from_file(str(tokenizer))
    codec.no_padding()
    codec.no_truncation()
    for scene in FIXTURES:
        checked_fixture(scene)
    cases = {s: (roster(), REQUIRED, ROWS) if s == 'roster' else fixture(s) for s in SCENES}
    stories = {s: case[0] for s, case in cases.items()}
    stories.update({s: case[0] for s, case in CONTROLS.items()})

    def tokens(text):
        return codec.encode(text, add_special_tokens=False).ids

    left = replay(before, stories)
    right = replay(after, stories)
    fields = ('input', 'messages')
    return dict(synthetic=True, setup_excluded=True, provider_calls=0, unit='tokenized_message_json',
                remote_blocks=False, before=digest(before), after=digest(after), tokenizer=digest(tokenizer),
                corpus=sha256(encode(cases).encode()).hexdigest(), driver=digest(__file__),
                controls={f: dict(before=controls(left, f), after=controls(right, f)) for f in fields},
                fields={f: compare(measure(left, cases, f, tokens), measure(right, cases, f, tokens))
                        for f in fields})


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ('before', 'after', 'tokenizer', 'output'):
        parser.add_argument('--' + flag, type=Path, required=True)
    args = parser.parse_args()
    result = report(args.before, args.after, args.tokenizer)
    with args.output.open('x', encoding='utf8', newline='\n') as out:
        json.dump(result, out, indent=2)
        out.write('\n')
    for field, measured in result['fields'].items():
        print(field, len(measured['changes']), 'changed')
        for arm in ('before', 'after'):
            checks = result['controls'][field][arm]
            print(arm, measured[arm]['totals']['sent'], 'control failures', len(checks['failed']))
    raise SystemExit(int(any(c['after']['failed'] for c in result['controls'].values())))
