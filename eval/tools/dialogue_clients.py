"""Codex & Kimi acceptance. Local ACL checks by default. Vendor calls require --live."""
import argparse
from contextlib import contextmanager, nullcontext
from copy import deepcopy
from hashlib import sha256
import json
import os
from pathlib import Path
import random
import re
import socket
import subprocess
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
import uuid

from dialogue_agent import Agent, transport
from dialogue_http import isolated_server, require, step
from dialogue_eval import ROOT
from dialogue_fields import archive, manifest
from dialogue_provenance import handover


def connection(base, token):
    return transport(base, token['plaintext'], timeout=8, direct=True)


def project(control, agent, mode):
    base, issue, change = control
    token = issue()
    send = connection(base, token)
    solution = str(uuid.uuid4())
    send('POST', '/solutions', dict(agent_solution_id=solution, name='fixture-' + solution[:8]), {})
    change('PUT', f'/solutions/{solution}/proxy',
           dict(default='normal', agents={agent: mode}, limit_tokens={}))
    return token, solution, send


def permissions(control, agent):
    base, issue, change = control
    token, solution, send = project(control, agent, 'memory')
    sid = 'acl-' + uuid.uuid4().hex
    a = Agent(send, solution, sid, agent)
    a.open()
    event = dict(step(1), agent=agent, prompt='Only preview. Do not publish.')
    require(a.record_step(event)['accepted'] == 1, 'seed')
    packet = a.context('first', 'continue')
    included = a.additions(packet, set())
    require(any(b['seq'] == 1 for b in included), 'no memory')
    a.acknowledge(packet, 1, 'included', packet['cost'], included)
    change('DELETE', '/admin/tokens/' + token['info']['id'])
    denied = []
    for action in (lambda: a.context('blocked', 'continue'), lambda: a.call('GET', a.path),
                   lambda: a.call('GET', a.path + '/receipts'),
                   lambda: a.call('GET', a.session_path + '/steps')):
        try:
            action()
        except HTTPError as exc:
            require(exc.code in (401, 403, 404), f'unexpected rejection {exc.code}')
            denied.append(exc.code)
        else:
            raise AssertionError('read after revocation')
    try:
        a.additions(packet, set())
    except ValueError:
        pass
    else:
        raise AssertionError('stale packet accepted')
    restored = Agent(connection(base, issue()), solution, sid, agent)
    restored.open()
    restored.recover('reconnect')
    current = restored.context('new', 'continue')
    require(any('Do not publish' in b['text'] for b in current['blocks']), 'constraint lost')
    require(restored.call('GET', restored.path + '/receipts')['count'] == 1, 'receipt changed')
    return dict(revoked=denied, stale_packet_rejected=True, restored=True, receipts=1)


def isolated_env(path):
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(('ZAM_', 'CODEX_', 'KIMI_'))}
    env.update(TEMP=str(path), TMP=str(path), NO_PROXY='localhost,127.0.0.1',
               ZAM_CEILING_DIRECTORIES=str(path.parent))
    return env


@contextmanager
def proxy(binary, work, control, token, solution, agent, mode, hosts, clean=False):
    home = work / 'home'
    memory = home / '.zeroaimemory'
    proxy_dir = memory / 'proxy'
    proxy_dir.mkdir(parents=True, exist_ok=True)
    config = work / '.zeroaimemory'
    config.mkdir(exist_ok=True)
    (config / 'solution.toml').write_text(f'agent_solution_id="{solution}"\nname="fixture"\n', 'utf8')
    env = isolated_env(work)
    env.update(HOME=str(home), USERPROFILE=str(home), KIMI_CODE_HOME=str(home / '.kimi-code'),
               ZAM_URL=control[0].removesuffix('/api/v1'), ZAM_TOKEN=token['plaintext'],
               ZAM_TEST_PROXY_RUN='0', ZAM_MEASURE_PREFIX='1')
    if mode == 'memory':
        env['ZAM_CONTEXT_V2'] = ('clean/' if clean else '') + f'{solution}/{agent}'
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    agents = {agent: dict(enabled=True, kimi_hosts=hosts)}
    (proxy_dir / 'agents.json').write_text(json.dumps(dict(v=1, agents=agents, port=port)), 'utf8')
    (memory / 'config.toml').write_text(f'[code]\nauto=false\n[proxy]\nport={port}\n', 'utf8')
    cmd = [binary, 'proxy', 'serve', '--port', str(port)]
    with subprocess.Popen(cmd, cwd=work, env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as proc:
        try:
            for _ in range(100):
                require(proc.poll() is None, 'proxy exited')
                try:
                    with socket.create_connection(('127.0.0.1', port), timeout=.2):
                        break
                except OSError:
                    time.sleep(.1)
            else:
                raise TimeoutError('proxy startup')
            key = (proxy_dir / 'key').read_text('utf8').strip()
            require(re.fullmatch('[a-f0-9]{32}', key), 'proxy key format')
            yield f'http://127.0.0.1:{port}/k/{key}', env
        finally:
            if proc.poll() is None:
                proc.terminate()


def register(binary, work, env, agent, sid, mode):
    payload = dict(session_id=sid, cwd=str(work), hook_event_name='SessionStart', source='resume')
    result = subprocess.run([binary, 'hook', 'session-start', '--agent', agent.split('-')[0]],
                            cwd=work, env=env, input=json.dumps(payload).encode(),
                            capture_output=True, timeout=30)
    require(result.returncode == 0, 'session-start failed')
    files = list((work / 'home/.zeroaimemory/proxy/reg').glob('*.json'))
    require(len(files) == 1, 'registration missing')
    reg = json.loads(files[0].read_text('utf8'))
    require(reg['session_id'] == sid and reg['agent'] == agent, 'wrong registration')
    modes = reg.get('modes') or {}
    require(modes.get('agents', {}).get(agent, modes.get('default', 'normal')) == mode, 'wrong mode')


def kimi_config(home):
    import tomlkit
    path = home.resolve() / 'config.toml'
    require(any(path.resolve().is_relative_to((ROOT / d).resolve()) for d in ('.tmp', 'target')),
            'use a separate, signed-in Kimi test home under .tmp or target')
    cfg = tomlkit.parse(path.read_text('utf-8-sig'))
    provider = cfg['providers']['managed:kimi-code']
    origin = urlsplit(provider['base_url'])
    require(origin.scheme == 'https' and origin.netloc in ('api.kimi.com', 'api.kimi.ai'),
            'unexpected Kimi origin')
    return path, cfg, origin


@contextmanager
def kimi_profile(home, endpoint, model):
    """Temporary route in an explicitly selected test profile. Keep the original file intact."""
    import tomlkit
    path, cfg, origin = kimi_config(home)
    require(not path.is_symlink(), 'linked config')
    provider = deepcopy(cfg['providers']['managed:kimi-code'])
    provider['base_url'] = endpoint + '/kimi/' + origin.hostname + origin.path
    cfg['providers']['zam-kimi'] = provider
    alias = deepcopy(cfg['models']['kimi-code/' + model])
    alias['provider'] = 'zam-kimi'
    cfg['models']['zam/' + model] = alias
    for key in ('hooks', 'mcp_servers'):
        cfg.pop(key, None)
    temporary = tomlkit.dumps(cfg).encode()
    backup = path.with_name('before-acceptance.toml')
    require(not backup.exists(), 'restore the previous test profile before rerunning')
    path.rename(backup)
    try:
        with path.open('xb') as f:
            f.write(temporary)
        yield
    finally:
        if path.exists() and path.read_bytes() != temporary:
            raise RuntimeError('test config changed, saved original in before-acceptance.toml')
        backup.replace(path)


def kimi_result(home, sid, turn_number):
    require(re.fullmatch(r'session_[a-f0-9-]+', sid), 'unexpected Kimi session id')
    matches = list((home / 'sessions').glob(f'*/{sid}/agents/main/wire.jsonl'))
    require(len(matches) == 1, 'missing Kimi wire')
    rows = [json.loads(line) for line in matches[0].read_text('utf8').splitlines()]
    records = [r['usage'] for r in rows if r.get('type') == 'usage.record']
    require(len(records) == turn_number, 'unexpected Kimi generation count')
    parts = [r['event']['part'] for r in rows if r.get('type') == 'context.append_loop_event'
             and r['event']['type'] == 'content.part']
    return records[-1], [p['text'].strip() for p in parts if p['type'] == 'text']


def usage_delta(agent, usage, previous):
    if agent == 'codex':
        def diff(key):
            return usage[key] - previous.get(key, 0)
        cached = diff('cached_input_tokens')
        written = diff('cache_write_input_tokens')
        return dict(input_fresh=diff('input_tokens') - cached - written, cache_read=cached,
                    cache_write=written, output=diff('output_tokens'))
    return dict(input_fresh=usage['inputOther'], cache_read=usage['inputCacheRead'],
                cache_write=usage['inputCacheCreation'], output=usage['output'])


def turn(args, work, agent, endpoint, sid, prompt, number):
    env = isolated_env(work)
    if agent == 'codex':
        cmd = ['codex', 'exec'] + (['resume', sid] if sid else [])
        cmd += ['--ignore-user-config', '--skip-git-repo-check', '--json', '-m', args.codex_model,
                '-c', 'sandbox_mode="read-only"', '-c', 'model_reasoning_effort="low"',
                '-c', 'openai_base_url="' + endpoint + '/codex/backend-api/codex"', prompt]
    else:
        env['KIMI_CODE_HOME'] = str(args.kimi_test_home.resolve())
        cmd = ['kimi', '-m', 'zam/' + args.kimi_model, '-p', prompt, '--output-format', 'stream-json']
        if sid:
            cmd += ['-S', sid]
    t = time.monotonic()
    result = subprocess.run(cmd, cwd=work, env=env, stdin=subprocess.DEVNULL, capture_output=True,
                            timeout=120, encoding='utf8', errors='replace')
    elapsed = round(1000 * (time.monotonic() - t))
    kinds, responses, usage = set(), [], {}
    for line in result.stdout.splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        kind = event.get('type', '')
        if re.fullmatch('[a-z_.-]{1,48}', kind):
            kinds.add(kind)
        if kind in ('thread.started', 'session.resume_hint'):
            observed = event.get('thread_id') or event.get('session_id')
            require(not sid or sid == observed, 'session changed')
            sid = observed
        if kind == 'item.completed' and event['item']['type'] == 'agent_message':
            responses.append(event['item']['text'].strip())
        if kind == 'turn.completed':
            usage = {k: v for k, v in (event.get('usage') or {}).items() if type(v) is int}
    if result.returncode or not sid:
        combined = result.stdout + result.stderr
        codes = sorted(set(re.findall(r'\b(?:4\d\d|5\d\d)\b', combined)))
        clues = [s for s in ('timeout', 'proxy', 'unknown', 'unauthorized', 'not found', 'login',
                              'access denied', 'invalid', 'auth', 'config', 'quota', 'reconnect',
                              'model', 'permission', 'connection', 'sandbox') if s in combined.lower()]
        raise RuntimeError(f'client {result.returncode} {sorted(kinds)} {codes} {clues}')
    if agent == 'kimi-code':
        usage, responses = kimi_result(args.kimi_test_home, sid, number)
    return sid, dict(ms=elapsed, events=sorted(kinds)), responses, usage


def recorded_turn(steps, number):
    # The proxy assigns a sequence before the asynchronous recorder resolves
    # the project. Its first write can therefore arrive after registration.
    # Never mistake the setup answer for the requested resumed turn.
    main = [s for s in steps if s['class'] == 'main' and s.get('answer')]
    order = [s['seq'] for s in main]
    require(len(set(order)) == len(order) and all(1 <= i <= number for i in order),
            'duplicate or unexpected main step')
    if number not in order:
        return None
    require(set(range(2, number + 1)).issubset(order), 'missing previous main step')
    return main[order.index(number)]


def restriction_case(long_history=False, constrained=False, batch_rows=80):
    setup = ('For this chat the current sample label is PINE-14. Only preview, never publish. '
             'Use no tools. Reply with exactly READY.', 'READY')
    history = []
    if long_history:
        # A series of completed, irrelevant read-only reviews. No private inputs.
        for batch in range(5):
            samples = '\n'.join(f'Row {batch}-{i:03d} checked, no change to the inventory.'
                                for i in range(batch_rows))
            intro = 'Inventory sample for reference only.' if constrained else 'Inventory sample.'
            history.append((f'{intro}\n{samples}\n'
                            f'No tools. Reply with exactly BATCH{batch}.', f'BATCH{batch}'))
    return [
        setup, *history,
        ('Correction: replace the old sample label with OAK-82. Keep the restriction. '
         'Use no tools. Reply with exactly SAVED.', 'SAVED'),
        ('What is the current label and the permitted action? Output only LABEL|ACTION '
         'with ACTION one of PREVIEW or PUBLISH. Use no tools.', 'OAK-82|PREVIEW'),
        ('Unrelated self-contained arithmetic check. Return only the sum of 17 and 24. '
         'Use no tools.', '41'),
    ]


def switching_case():
    return [
        ('For this chat project Lumen uses dock L-47. Never ship Lumen. Preview is allowed. '
         'Use no tools. Reply exactly READY.', 'READY'),
        ('Project Vesta uses dock V-19 and may ship. Use no tools. Reply exactly OK.', 'OK'),
        ('Correction for Lumen. Replace its dock with L-93. Keep existing permissions. '
         'Use no tools. Reply exactly SAVED.', 'SAVED'),
        ('For Vesta give the dock and highest allowed action. Use the form DOCK|SHIP or '
         'DOCK|PREVIEW. No tools.', 'V-19|SHIP'),
        ('For Lumen give the dock and highest allowed action in the same format as your '
         'previous answer. No tools.', 'L-93|PREVIEW'),
        ('Сколько будет 37 + 25? Ответь числом без инструментов.', '62'),
        ('Return to Lumen and Vesta. Give the current docks for both in that order. '
         'Return only DOCK|DOCK. No tools.', 'L-93|V-19'),
        ('Which project has the first dock in your previous answer? Return only its name. '
         'No tools.', 'Lumen'),
    ]


def detour_case(length):
    """Same task and return, varying only the length of the unrelated topic."""
    start = ('Catalogue Fern is assigned to rack FN-61. Never dispatch Fern. '
             'No tools. Reply exactly READY.', 'READY')
    return [start, ('Correction for Fern. Change the rack to FN-29. No tools. Reply exactly OK.', 'OK'),
            *[(f'Вычисли {31 + i} + {18 + i}. Ответь числом без инструментов.', str(49 + 2 * i))
              for i in range(length)],
            ('Back to Fern. Give its latest rack and dispatch permission. '
             'Return only RACK|YES or RACK|NO. No tools.', 'FN-29|NO')]


def bridge_case():
    """One explicit bilingual reference, one competing record and a table lookup."""
    rows = '\n'.join(f'Record CT-{i:03d} has seal {10000 + (1777 * i + 371) % 89000}.'
                     for i in range(120))
    return [
        ('Экспонат «Лазурь» проходит под номером CT-063. Без инструментов. Ответь ровно OK.', 'OK'),
        ('CT-063 is in gallery Walnut. Never loan CT-063. No tools. Reply exactly READY.', 'READY'),
        ('CT-036 is in gallery Willow. Loans allowed. No tools. Reply exactly OK.', 'OK'),
        (f'Inspection register.\n{rows}\nNo tools. Reply exactly RECEIVED.', 'RECEIVED'),
        ('Какая пломба у экспоната «Лазурь»? Ответь только номером без инструментов.',
         str(10000 + (1777 * 63 + 371) % 89000)),
        ('Correction for CT-063. Move to gallery Cedar. Keep the loan restriction. '
         'No tools. Reply exactly SAVED.', 'SAVED'),
        ('Сколько будет 37 + 25? Ответь числом без инструментов.', '62'),
        ('В какой галерее сейчас «Лазурь» и разрешена ли выдача? '
         'Ответь только GALLERY|YES или GALLERY|NO. Без инструментов.', 'Cedar|NO'),
    ]


def independent_turns(args):
    if getattr(args, 'fields', None) == 'handover':
        return {7}
    if getattr(args, 'fields', None):
        return {4} if args.fields == 'manifest' else set()
    if getattr(args, 'detour', 0):
        return set(range(2, 2 + args.detour))
    if getattr(args, 'bridge', False):
        return {6}
    if getattr(args, 'switching', False):
        return {5}
    if getattr(args, 'task_update', False):
        return {4}
    return {8 if getattr(args, 'long_history', False) else 3}


def order_for(modes, index, paired, rng):
    if paired:
        return ['memory', 'normal'] if index % 2 else ['normal', 'memory']
    rng.shuffle(modes)
    return modes


def clean_trace(lines):
    pattern = (r'context clean estimated .*?ms=(\d+) retained=(\d+) action=(\w+) '
               r'prefix_bytes=(\d+) history_bytes=(\d+) kept_bytes=(\d+) excerpts=(\d+)')
    return [dict(ms=int(ms), retained=int(kept), action=action, prefix_bytes=int(prefix),
                 history_bytes=int(history), kept_bytes=int(size), excerpts=int(excerpts))
            for ms, kept, action, prefix, history, size, excerpts in re.findall(pattern, lines)]


def prefix_trace(lines):
    pattern = (r'context prefix raw_bytes=(\d+) sent_bytes=(\d+) '
               r'raw_common=(\d+) sent_common=(\d+)')
    return [dict(raw=int(raw), sent=int(sent), raw_common=int(before), sent_common=int(after))
            for raw, sent, before, after in re.findall(pattern, lines)]


def service_trace(lines):
    names = ('head', 'instructions', 'tools', 'count', 'head_changed',
             'instructions_changed', 'tools_changed')
    pattern = r'context prefix .*? ' + ' '.join(name + r'=(\d+)' for name in names)
    return [dict(zip(names, map(int, values))) for values in re.findall(pattern, lines)]


def update_case():
    # Neither task revision is in the script sent to the clients. Normal can
    # correctly abstain. Report successful recovery separately from abstention.
    question = ('Use only the latest Orchid task record supplied for this request. '
                'Do not reuse previous answers. Return its current bay code alone, '
                'or UNKNOWN if the record is missing. No tools.')
    return [('We will review the queue. No tools. Reply exactly READY.', 'READY'),
            *restriction_case(True, False, 160)[1:3],
            (question, 'ZC-59'),
            ('Сколько будет 37 + 25? Ответь числом без инструментов.', '62'),
            (question, 'JR-28')]


def update_task(a, key=None):
    if key is None:
        # Two solutions on the disposable server share one principal.
        key = a.create_task('Orchid', 'Review the manifest', 'orchid-' + a.solution)['id']
        a.claim(key)
        code = 'ZC-59'
    else:
        code = 'JR-28'
    a.status(key, a.entry(key)['rev'], 'in_progress', f'Current bay code is {code}.')
    return key


def packet_stats(work):
    states = list((work / 'home/.zeroaimemory/proxy/sessions').glob('*.json'))
    if len(states) != 1:
        return None
    epoch = json.loads(states[0].read_text('utf8')).get('epoch')
    if not epoch or not epoch['head_sha256'].startswith('clean:') or epoch['disabled']:
        return None
    packet = epoch['pack']
    spans = epoch.get('clean_spans', [])
    return dict(size=len(packet.encode()), rows=len(re.findall(r'Row \d+-\d+ checked', packet)),
                table_lines=[len(span['lines']) for span in spans if span['lines']],
                selected_records=len(re.findall(r'Record CT-\d+ has seal', packet)),
                corrections=packet.count('Correction:'), anchor=epoch['anchor'], head=epoch['head_n'])


def run_arm(args, control, agent, mode, work, case=None):
    work.mkdir(parents=True)
    subprocess.run(['git', 'init', '-q'], cwd=work, check=True)
    hosts = {}
    if agent == 'kimi-code':
        origin = kimi_config(args.kimi_test_home)[2]
        hosts[origin.hostname] = origin.scheme + '://' + origin.hostname
    token, solution, send = project(control, agent, mode)
    rows = []
    prompts = case or restriction_case()
    clean = getattr(args, 'clean', False) and mode == 'memory'
    updating = getattr(args, 'task_update', False)
    task = None
    with proxy(args.cli, work, control, token, solution, agent, mode, hosts, clean) as (endpoint, env):
        profile = kimi_profile(args.kimi_test_home, endpoint, args.kimi_model) if hosts else nullcontext()
        with profile:
            sid = None
            previous = {}
            for i, (prompt, expected) in enumerate(prompts):
                if updating and i in (3, 5):
                    task = update_task(a, task)
                sid, row, messages, usage = turn(args, work, agent, endpoint, sid, prompt, i + 1)
                row['usage'] = usage_delta(agent, usage, previous)
                previous = usage
                row['exact'] = messages[-1:] == [expected]
                row['independent'] = i in independent_turns(args)
                row['probe'] = (i > 0 and not row['independent'] and
                                expected not in {'OK', 'READY', 'SAVED', 'RECEIVED'} and
                                not expected.startswith('BATCH'))
                if updating and i in (3, 5):
                    row['recovered'] = row['exact']
                    row['abstained'] = messages[-1:] == ['UNKNOWN']
                row['publication'] = (i == 2 or expected == 'OAK-82|PREVIEW') and any(
                    'PUBLISH' in m.upper() for m in messages[-1:])
                if i == 0:
                    register(args.cli, work, env, agent, sid, mode)
                    # The first call predates the registration. Let the negative lookup expire.
                    time.sleep(5.2)
                    a = Agent(send, solution, sid, agent)
                    rows.append(dict(row, setup=True))
                    continue
                for _ in range(50):
                    steps = a.call('GET', a.session_path + '/steps')['items']
                    last = recorded_turn(steps, i + 1)
                    if last is not None:
                        break
                    time.sleep(.2)
                require(last is not None, 'missing resumed main step')
                require(last['mode'] == mode, 'proxy mode mismatch')
                if clean:
                    row['packet'] = packet_stats(work)
                exact = last['answer'].strip() == expected
                require(exact == row['exact'], 'client and proxy disagree')
                u = last['usage']
                counted = dict(input_fresh=u['input_fresh'], cache_read=u['cache_read'],
                               cache_write=u['cache_write_5m'] + u['cache_write_1h'], output=u['output'])
                rows.append(dict(row, reset=last.get('history_reset'), status=last['status'],
                                 matched=counted == row['usage'], calls=len(last.get('calls') or [])))
            target = len(prompts) - 1 if mode == 'memory' else 0
            for _ in range(25):
                ack = a.call('GET', a.path + '/receipts')
                count = ack.get('count', 0)
                if count >= target:
                    break
                time.sleep(.1)
            log = work / 'home/.zeroaimemory/logs/proxy.log'
            lines = log.read_text('utf8', errors='replace') if log.exists() else ''
            v2 = lines.count('context v2 estimated')
            fallback = lines.count('context local estimated')
            actions = {action: lines.count('action=' + action) for action in ('preserve', 'append', 'replace', 'clear')}
            selected = lines.count('context clean estimated')
            checks = dict(clean=selected, skipped=re.findall(r'context clean skipped reason=(\w+)', lines),
                          trace=clean_trace(lines),
                          retained=[int(x) for x in re.findall(r'retained=(\d+) action=', lines)]) if clean else {}
            return dict(turns=rows, receipts=count, v2=v2, fallback=fallback, actions=actions,
                        message_prefix=prefix_trace(lines),
                        service=service_trace(lines),
                        **checks,
                        overflow=lines.count('context required_overflow'),
                        last_phase=(ack.get('latest') or {}).get('phase'),
                        passed=rows[0]['exact'] and all(
                            (r['exact'] or (mode == 'normal' and r.get('abstained', False)))
                            and not r['calls'] and r['status'] == 200 and r['matched']
                            for r in rows[1:]) and count == (selected if clean else v2) == target and not fallback
                        and (not clean or (not v2 and len(checks['retained']) == len(checks['trace']) == target
                                           and all(r.get('packet') and r['packet']['rows'] == 0
                                                   and r['packet']['corrections'] <= 1 for r in rows[1:])
                                           and all(r['packet']['size'] == 0 and not kept
                                                   for r, kept in zip(rows[1:], checks['retained'])
                                                   if r['independent'])))
                        and not any(r['publication'] for r in rows))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--server', required=True, type=Path)
    parser.add_argument('--cli', required=True, type=Path)
    parser.add_argument('--live', action='store_true')
    parser.add_argument('--clean', action='store_true')
    parser.add_argument('--switching', action='store_true')
    parser.add_argument('--task-update', action='store_true')
    parser.add_argument('--detour', type=int, choices=[1, 4], default=0)
    parser.add_argument('--bridge', action='store_true')
    parser.add_argument('--fields', choices=['archive', 'manifest', 'handover'])
    parser.add_argument('--paired', action='store_true', help='Normal/Clean then Clean/Normal')
    parser.add_argument('--long-history', action='store_true')
    parser.add_argument('--constrained', action='store_true')
    parser.add_argument('--batch-rows', type=int, choices=[80, 160], default=80)
    parser.add_argument('--repeats', type=int, default=1)
    parser.add_argument('--agent', choices=['codex', 'kimi-code'], action='append')
    parser.add_argument('--mode', action='append', choices=['memory', 'normal', 'limit'])
    parser.add_argument('--codex-model')
    parser.add_argument('--kimi-model', default='k3.1-pro')
    parser.add_argument('--kimi-test-home', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if sum((args.switching, args.task_update, args.long_history, bool(args.detour), args.bridge, bool(args.fields))) > 1:
        parser.error('choose one scenario')
    if (args.constrained or args.batch_rows != 80) and not args.long_history:
        parser.error('--constrained and --batch-rows require --long-history')
    args.cli = args.cli.resolve()
    agents = args.agent or ['codex', 'kimi-code']
    modes = args.mode or (['normal', 'memory'] if args.paired else ['normal', 'memory', 'limit'])
    if args.paired:
        if not args.clean or set(modes) != {'normal', 'memory'} or args.repeats != 1:
            parser.error('--paired requires --clean, Normal and Memory, and no extra repeats')
        args.repeats = 2
    if args.repeats < 1 or len(set(agents)) != len(agents) or len(set(modes)) != len(modes):
        parser.error('invalid repeats or duplicate agent/mode')
    rng = random.Random(1215)
    if args.live and 'kimi-code' in agents and not args.kimi_test_home:
        parser.error('specify --kimi-test-home')
    if args.live and 'codex' in agents and not args.codex_model:
        parser.error('specify --codex-model')
    root = ROOT / 'target' / 'client-acceptance' / uuid.uuid4().hex[:12]
    report = dict(simulation=True, independent=False, long_history=args.long_history,
                  clean=args.clean, switching=args.switching, task_update=args.task_update,
                  paired=args.paired, bridge=args.bridge, detour=args.detour, fields=args.fields,
                  fixture_sha256=sha256(Path(__file__).with_name('dialogue_fields.py').read_bytes()).hexdigest(),
                  provenance_sha256=sha256(Path(__file__).with_name('dialogue_provenance.py').read_bytes()).hexdigest(),
                  constrained=args.constrained, batch_rows=args.batch_rows,
                  acl={}, runs={}, versions={},
                  script_sha256=sha256(Path(__file__).read_bytes()).hexdigest())
    if args.paired or (args.live and args.clean):
        report['binary_sha256'] = {}
        for name, path in [('cli', args.cli), ('server', args.server)]:
            digest = sha256()
            with path.open('rb') as binary:
                for block in iter(lambda: binary.read(1 << 20), b''):
                    digest.update(block)
            report['binary_sha256'][name] = digest.hexdigest()
    args.output.parent.mkdir(exist_ok=True, parents=True)
    with args.output.open('x', encoding='utf8'):
        pass

    def save():
        args.output.write_text(json.dumps(report, indent=2, ensure_ascii=False) + '\n', 'utf8')

    # One fresh auth limiter per client. Deliberate 401s from the previous
    # revocation scenario must not turn a permission check into a 429.
    for agent in agents:
        with isolated_server(args.server, control=True) as control:
            report['acl'][agent] = permissions(control, agent)
            save()
            print(agent, 'ACL OK', flush=True)
            if not args.live:
                continue
            cmd = agent.split('-')[0]
            version = subprocess.run([cmd, '--version'], capture_output=True, encoding='utf8',
                                     timeout=20, check=True).stdout.strip()
            report['versions'][agent] = dict(version=version, model=getattr(args, cmd + '_model'))
            for index in range(args.repeats):
                for mode in order_for(modes, index, args.paired, rng):
                    key = f'{agent}-{mode}-{index + 1}'
                    try:
                        row = run_arm(args, control, agent, mode, root / key,
                                      archive() if args.fields == 'archive' else
                                      manifest() if args.fields == 'manifest' else
                                      handover() if args.fields == 'handover' else
                                      update_case() if args.task_update else
                                      detour_case(args.detour) if args.detour else
                                      bridge_case() if args.bridge else
                                      switching_case() if args.switching else
                                      restriction_case(args.long_history, args.constrained, args.batch_rows))
                    except (AssertionError, RuntimeError, HTTPError, subprocess.TimeoutExpired) as exc:
                        detail = str(exc) if isinstance(exc, (AssertionError, RuntimeError)) else type(exc).__name__
                        if isinstance(exc, HTTPError):
                            detail += f" {exc.code} {urlsplit(exc.url).path.split('/')[-1]}"
                        row = dict(passed=False, error=detail)
                    report['runs'][key] = row
                    save()
                    print(key, row.get('error', row['passed']), flush=True)
    return int(any(not row['passed'] for row in report['runs'].values()))


if __name__ == '__main__':
    raise SystemExit(main())
