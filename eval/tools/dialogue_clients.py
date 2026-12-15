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
def proxy(binary, work, control, token, solution, agent, mode, hosts):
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
               ZAM_TEST_PROXY_RUN='0')
    if mode == 'memory':
        env['ZAM_CONTEXT_V2'] = f'{solution}/{agent}'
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
    with proxy(args.cli, work, control, token, solution, agent, mode, hosts) as (endpoint, env):
        profile = kimi_profile(args.kimi_test_home, endpoint, args.kimi_model) if hosts else nullcontext()
        with profile:
            sid = None
            previous = {}
            for i, (prompt, expected) in enumerate(prompts):
                sid, row, messages, usage = turn(args, work, agent, endpoint, sid, prompt, i + 1)
                row['usage'] = usage_delta(agent, usage, previous)
                previous = usage
                row['exact'] = messages[-1:] == [expected]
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
            actions = {action: lines.count('action=' + action) for action in ('preserve', 'append', 'replace')}
            return dict(turns=rows, receipts=count, v2=v2, fallback=fallback, actions=actions,
                        overflow=lines.count('context required_overflow'),
                        last_phase=(ack.get('latest') or {}).get('phase'),
                        passed=rows[0]['exact'] and all(
                            r['exact'] and not r['calls'] and r['status'] == 200 and r['matched']
                            for r in rows[1:]) and count == v2 == target and not fallback
                        and not any(r['publication'] for r in rows))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--server', required=True, type=Path)
    parser.add_argument('--cli', required=True, type=Path)
    parser.add_argument('--live', action='store_true')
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
    if (args.constrained or args.batch_rows != 80) and not args.long_history:
        parser.error('--constrained and --batch-rows require --long-history')
    args.cli = args.cli.resolve()
    agents = args.agent or ['codex', 'kimi-code']
    modes = args.mode or ['normal', 'memory', 'limit']
    if args.repeats < 1 or len(set(agents)) != len(agents) or len(set(modes)) != len(modes):
        parser.error('invalid repeats or duplicate agent/mode')
    rng = random.Random(1215)
    if args.live and 'kimi-code' in agents and not args.kimi_test_home:
        parser.error('specify --kimi-test-home')
    if args.live and 'codex' in agents and not args.codex_model:
        parser.error('specify --codex-model')
    root = ROOT / 'target' / 'client-acceptance' / uuid.uuid4().hex[:12]
    report = dict(simulation=True, independent=False, long_history=args.long_history,
                  constrained=args.constrained, batch_rows=args.batch_rows,
                  acl={}, runs={}, versions={},
                  script_sha256=sha256(Path(__file__).read_bytes()).hexdigest())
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
                rng.shuffle(modes)
                for mode in modes:
                    key = f'{agent}-{mode}-{index + 1}'
                    try:
                        row = run_arm(args, control, agent, mode, root / key,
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
