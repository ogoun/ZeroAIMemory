"""Disposable loopback contract test. Requires a local zam-server binary and jsonschema."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import http.cookiejar
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import threading
import time
from urllib.error import HTTPError, URLError
from urllib.request import build_opener, HTTPCookieProcessor, ProxyHandler, Request
import uuid

from dialogue_agent import Agent, NoRedirect, ReadUnavailable, transport
from dialogue_eval import ROOT, percentile


@contextmanager
def isolated_server(binary, *, control=False, trace=None):
    run = ROOT / 'target' / 'dialogue-http' / uuid.uuid4().hex[:12]
    run.mkdir(parents=True)
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith('ZAM_')}
    password = secrets.token_urlsafe(32)
    env.update(ZAM_ADMIN_PASSWORD=password, ZAM_QDRANT__MODE='edge', ZAM_UPDATE__CHECK='false',
               ZAM_ML__DEVICE='cpu', ZAM_WORKS__ENABLED='false', ZAM_OCR__ENABLED='false')
    if trace is not None:
        env.update(ZAM_LOG__LEVEL='warn,zam_server::api::proxy_steps=debug', ZAM_LOG__FORMAT='json')
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        bind = '127.0.0.1:' + str(sock.getsockname()[1])
    base = 'http://' + bind + '/api/v1'
    admin = build_opener(ProxyHandler({}), NoRedirect, HTTPCookieProcessor(http.cookiejar.CookieJar()))

    def post(path, obj, headers=None):
        req = Request(base + path, data=json.dumps(obj).encode(),
                      headers={'Content-Type': 'application/json', **(headers or {})})
        with admin.open(req, timeout=10) as response:
            return json.load(response)

    with subprocess.Popen([binary.resolve(), 'serve', '--bind', bind, '--data-dir', run / 'db'],
                          cwd=run, env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.DEVNULL, stderr=trace if trace is not None else subprocess.DEVNULL) as proc:
        try:
            deadline = time.monotonic() + 30
            while proc.poll() is None and time.monotonic() < deadline:
                try:
                    with admin.open(base + '/health', timeout=1) as resp:
                        if 'context_blocks_v2' in json.load(resp)['features']:
                            break
                except (URLError, TimeoutError):
                    time.sleep(.1)
            else:
                raise RuntimeError(f'no v2 server, exit={proc.poll()}')
            login = post('/auth/login', dict(login='admin', password=password))
            csrf = {'X-CSRF-Token': login['csrf']}
            if not control:
                user = post('/admin/users', dict(name='fixture'), csrf)
                yield transport(base, user['token']['plaintext'], timeout=5, direct=True)
            else:
                # Only this disposable process, with a fresh in-memory admin cookie.
                with admin.open(base + '/admin/users', timeout=5) as response:
                    uid = next(u['id'] for u in json.load(response) if u['is_admin'])

                def issue():
                    return post(f'/admin/users/{uid}/tokens', dict(name=uuid.uuid4().hex, access='rw'), csrf)

                def change(method, path, body=None):
                    data = None if body is None else json.dumps(body).encode()
                    request = Request(base + path, method=method, data=data,
                                      headers={'Content-Type': 'application/json', **csrf})
                    with admin.open(request, timeout=5) as response:
                        response.read()

                yield base, issue, change
        finally:
            if proc.poll() is None:
                proc.terminate()


def require(value, message):
    if not value:
        raise AssertionError(message)


def step(seq):
    return {'agent': 'fixture', 'seq': seq, 'class': 'main', 'turn_key': 't' + str(seq),
            'mode': 'normal', 'started_at': '2026-01-01T10:00:00Z', 'ms': 10, 'status': 200,
            'partial': False, 'prompt': 'schema index ' + str(seq), 'calls': [],
            'answer': 'verified', 'history_reset': False, 'usage': {}, 'quota': {}}


def long_history(send, solution):
    """The correction and the tool result vary independently after step 500."""
    results = []
    for restricted in (True, False):
        for failed in (True, False):
            a = Agent(send, solution, f'history-{int(restricted)}-{int(failed)}', 'fixture')
            a.open()
            events = [step(i) for i in range(1, 503)]
            events[0]['prompt'] = 'Не публиковать архив'
            events[1]['prompt'] = 'Только черновик'
            events[300]['prompt'] = '/zam cancel step:2'
            events[498]['prompt'] = 'Подготовь миграцию'
            events[499]['prompt'] = 'Проверь данные'
            correction = 'Только замер. Базу пока не менять' if restricted else 'Только замер и план'
            events[500]['prompt'] = correction
            events[501].update(prompt=None, answer=None, status=500 if failed else 200)
            result = 'no sample' if failed else 'sample ok'
            events[501]['calls'] = [dict(name='inspect', args='', result_head=result,
                                         result_tail='', result_len=len(result), is_error=failed,
                                         result_sha16=hashlib.sha256(result.encode()).hexdigest()[:16])]
            for start in range(0, len(events), 50):
                chunk = events[start:start+50]
                reply = a.call('POST', a.session_path + '/steps',
                               dict(agent=a.agent, solution=solution, steps=chunk))
                require(reply['accepted'] == len(chunk), 'history length')
                if start in (450, 500):
                    a.recover(str(start))
            packet = a.context('503', 'Продолжай')
            require(packet['epoch'] == 2 and 'earlier_page' in packet['missing'], 'history coverage')
            by_seq = {b['seq']: b for b in packet['blocks']}
            require(1 in by_seq and by_seq[1]['required'] and 2 not in by_seq, 'early constraints')
            require(by_seq[501]['required'] and correction in by_seq[501]['text'], 'missing correction')
            require(by_seq[502]['required'] and result in by_seq[502]['text'], 'missing observation')
            require(by_seq[502]['status'] == ('failed' if failed else 'pending'), 'wrong tool state')
            results.append(packet['cost']['total'])
    return results


def concurrent_history(send, solution):
    """Read both contracts across the 500-step boundary during ordered appends."""
    a = Agent(send, solution, 'concurrent', 'fixture')
    a.open()
    for lo in range(1, 491, 49):
        batch = [step(seq) for seq in range(lo, lo + 49)]
        reply = a.call('POST', a.session_path + '/steps',
                       dict(agent=a.agent, solution=solution, steps=batch))
        require(reply['accepted'] == len(batch), 'seed concurrent history')

    barrier = threading.Barrier(3, timeout=15)

    def read(version):
        try:
            read_history(version)
        except Exception:
            barrier.abort()
            raise

    def read_history(version):
        for seq in range(491, 511):
            barrier.wait()
            if version == 1:
                result = a.call('GET', a.path)
                latest = result['through_seq']
                require(f'schema index {latest}' in result['pack'], 'v1 latest text')
                require(latest <= 500 or result['truncated'], 'v1 omission')
            else:
                result = a.context(str(seq), 'schema index')
                latest = result['coverage']['latest']
                require(('earlier_page' in result['missing']) == (latest > 500),
                        'v2 count and page disagree')
                require(any(b['seq'] == latest and f'schema index {latest}' in b['text']
                            and b['required'] for b in result['blocks']), 'v2 latest text')
            require(latest in (seq - 1, seq), 'inconsistent latest step')

    with ThreadPoolExecutor(2) as pool:
        readers = [pool.submit(read, version) for version in (1, 2)]
        try:
            for seq in range(491, 511):
                barrier.wait()
                require(a.record_step(step(seq))['accepted'] == 1, 'concurrent append')
        except threading.BrokenBarrierError:
            # Surface the actual HTTP or consistency failure before the other
            # reader's secondary synchronization error.
            failures = [r.exception() for r in readers]
            for error in failures:
                if error and not isinstance(error, threading.BrokenBarrierError):
                    raise error
            raise
        except Exception:
            barrier.abort()
            raise
        else:
            for reader in readers:
                reader.result()
    require(a.context('done', 'schema index')['coverage']['latest'] == 510, 'lost update')
    return dict(seed=490, writes=20, reads_v1=20, reads_v2=20, through_seq=510)


def recover_observation(send, solution):
    a = Agent(send, solution, 'observation', 'fixture')
    a.open()
    text = 'я' * 3000 + 'ERROR 143' + 'x' * 3000
    data = text.encode()
    event = step(1)
    event['calls'] = [dict(name='inspect', args='', result_head='я', result_tail='x',
                           result_sha16=hashlib.sha256(data).hexdigest()[:16],
                           result_len=len(data), is_error=True)]
    a.record_step(event)
    for _ in range(2):
        require(a.observation(1, 0, text=text)['accepted'], 'observation not saved')
    for i in range(5):
        a.recover('reset-' + str(i))
        require('ERROR 143' in a.observation(1, 0, start=5998, limit=15)['text'], 'missing error')
    for seq, start, body, code in ((1, 1, None, 400), (2, 0, None, 404), (1, 0, 'bad', 400)):
        try:
            a.observation(seq, 0, text=body, start=start)
        except HTTPError as exc:
            require(exc.code == code, 'unexpected failure')
        else:
            raise AssertionError('unsafe range')
    child = Agent(send, solution, 'observation-child', 'fixture')
    child.open(parent_id=a.session)
    try:
        child.observation(1, 0)
    except HTTPError as exc:
        require(exc.code == 404, 'unexpected child response')
    else:
        raise AssertionError('cross-session observation')
    return 5


def phases(lines, expected, skip=0):
    rows = []
    for line in lines:
        if not line.lstrip().startswith(b'{'):
            continue
        fields = json.loads(line).get('fields', {})
        if fields.get('message') == 'context_v2':
            rows.append(fields)
    require(len(rows) == expected, f'expected {expected} timing records, got {len(rows)}')
    rows = rows[skip:]
    # Keep only integer durations. The trace itself must never enter a report.
    keys = ('read_us', 'state_us', 'evidence_us', 'assemble_us')
    result = {}
    for key in (*keys, 'total_us'):
        values = [sum(row[k] for k in keys) if key == 'total_us' else row[key] for row in rows]
        require(all(type(v) is int and v >= 0 for v in values), 'invalid duration')
        result[key] = dict(p50=percentile(values, .5), p95=percentile(values, .95))
    return dict(n=len(rows), stages=result)


def seed_clients(send, solution, workers):
    clients = [Agent(send, solution, f'bench-{i}', 'fixture') for i in range(workers)]
    for c in clients:
        c.open()
        batch = [step(n) for n in range(1, 33)]
        require(c.call('POST', c.session_path + '/steps', dict(agent=c.agent, solution=solution,
                                                              steps=batch))['accepted'] == 32, 'seed')
    return clients


def profile_four(server, repeats):
    # Keep tracing off in the comparative benchmark. Exclude exactly the first
    # wave by synchronizing again before workers submit the warm requests.
    workers = 4
    start = threading.Barrier(workers, timeout=15)

    def sample(c):
        for n in range(repeats + 1):
            if n < 2:
                start.wait()
            require(c.context(str(n), 'schema index')['coverage']['latest'] == 32, 'wrong latest step')

    (ROOT / 'target').mkdir(exist_ok=True)
    with tempfile.TemporaryFile(dir=ROOT / 'target') as trace:
        with isolated_server(server, trace=trace) as send:
            solution = str(uuid.uuid4())
            send('POST', '/solutions', dict(agent_solution_id=solution, name='fixture'), {})
            clients = seed_clients(send, solution, workers)
            with ThreadPoolExecutor(workers) as pool:
                list(pool.map(sample, clients))
        trace.seek(0)
        return phases(trace, workers * (repeats + 1), skip=workers)


def exercise(send, repeats):
    from jsonschema import Draft202012Validator

    schema = json.loads((ROOT / 'docs/context-v2.schema.json').read_text('utf8'))
    Draft202012Validator.check_schema(schema)
    validator = Draft202012Validator(schema)
    solution = str(uuid.uuid4())
    send('POST', '/solutions', dict(agent_solution_id=solution, name='fixture'), {})

    def checked(method, path, body, headers):
        check = method == 'POST' and path.endswith('/context')
        if check or method == 'POST' and path.endswith('/receipts'):
            validator.validate(body)
        result = send(method, path, body, headers)
        if check:
            validator.validate(result)
        return result

    for client in ('codex', 'kimi-code'):
        from hashlib import sha256
        late = Agent(checked, solution, 'late-' + client, client)
        late.open()
        query = 'Номер index?'
        marker = 'clean:projection:v1'
        proof = sha256(marker.encode() + len(query.encode()).to_bytes(8, 'little') + query.encode())
        for i in (2, 3):
            event = dict(step(i), agent=client)
            require(late.record_step(event)['accepted'] == 1, 'missing suffix')
            raw = event['prompt'].encode()
            proof.update(sha256(len(raw).to_bytes(8, 'little') + raw +
                                event['answer'].encode()).hexdigest().encode())
        req = dict(version=2, agent=client, epoch=1, turn='test', clean=True,
                   budget_tokens=4096, timeout_ms=1500, query=query)
        require('projection_sha256' not in late.call('POST', late.path, req), 'unexpected proof')
        req['known'] = [marker]
        require(late.call('POST', late.path, req).get('projection_sha256') == proof.hexdigest(),
                'different suffix proof')
        require(late.record_step(dict(step(5), agent=client))['accepted'] == 1, 'missing gap')
        require('projection_sha256' not in late.call('POST', late.path, req), 'unexpected gap proof')
        scoped = Agent(checked, solution, 'clean-' + client, client)
        scoped.open()
        for i, prompt in enumerate(('Never publish archive', '/zam cancel step:1'), 1):
            require(scoped.record_step(dict(step(i), prompt=prompt, agent=client))['accepted'] == 1,
                    'missing clean step')
        request = dict(version=2, agent=client, epoch=1, turn='test', clean=True,
                       budget_tokens=4096, timeout_ms=1500, query='Archive status')
        result = scoped.context('test', request['query'], clean=True)
        require(len(result['revoked_pairs']) == 1 and not result['blocks'], 'cancelled step returned')
        for invalid in (dict(agent='fixture'), dict(query='   ')):
            require(not validator.is_valid(dict(request, **invalid)), 'invalid clean request accepted')

    a = Agent(checked, solution, 'root', 'fixture')
    a.open()
    task = a.create_task('verify index', 'inspect', 'case-1')
    key = task['id']
    require(a.create_task('verify index', 'inspect', 'case-1')['id'] == key, 'duplicate task')
    a.claim(key)
    old = a.entry(key)['rev']
    a.status(key, old, 'in_progress', 'check')
    history = a.call('GET', '/entries/' + key + '/revisions')['items']
    first = a.as_of('k:' + key, history[0]['ts'])
    require(first['rev'] == 1 and first['historical'], 'bad time travel')
    try:
        a.status(key, old, 'done', None)
    except HTTPError as exc:
        require(exc.code == 409, 'unexpected conflict code')
    else:
        raise AssertionError('stale revision accepted')
    require(a.read('k:' + key)['items'][0]['ref'] == 'k:' + key, 'missing task')
    require(a.record_step(step(1))['accepted'] == 1, 'missing step')
    require(a.record_step(step(1))['duplicates'] == 1, 'duplicate step')
    require(a.context('tiny', 'продолжай', budget=1)['action'] == 'original', 'overflow')
    require(a.context('old', 'продолжай', state_rev=0)['action'] == 'refresh', 'old state')
    packet = a.context('current', 'продолжай', state_rev=1)
    included = a.additions(packet, set())
    require(any(b['seq'] == 1 for b in included), 'lost step')
    for _ in range(2):
        a.acknowledge(packet, 1, 'included', packet['cost'], included)
    require(a.call('GET', a.path + '/receipts')['count'] == 1, 'duplicate receipt')
    require(not a.additions(packet, {a.key(b) for b in included}), 'repeat')
    child = Agent(checked, solution, 'child', 'fixture')
    child.open(parent_id=a.session)
    require(child.context('one', 'schema index')['coverage']['latest'] == 0, 'parent leaked')
    try:
        a.read('k:' + '0' * 26)
    except ReadUnavailable:
        pass
    else:
        raise AssertionError('accepted unavailable evidence')
    for event in ('one', 'one', 'two'):
        a.recover(event)
    require(a.context('resume', 'продолжай')['epoch'] == 2, 'epoch mismatch')
    a.feedback(key, True)
    a.status(key, a.entry(key)['rev'], 'done', None)
    require(a.entry(key)['status'] == 'done', 'task not done')

    path = '/spaces/' + solution + '/entries'
    decision = dict(kind='insight', title='archive format', body='Store archives as ZIP', data=dict(kind='decision'))
    first = a.call('POST', path, decision)['id']
    ref = 'i:' + first
    before = a.context('first', ref)
    require(any(b['source'] == ref for b in before['blocks']), 'missing exact source')
    second = a.call('POST', path, dict(decision, title='new archive convention', body='Only use TAR for archives',
                                      links=[dict(type='contradicts', target='entry:' + first)]))['id']
    after = a.context('second', ref)
    require(after['action'] == 'clarify' and 'conflicting_evidence' in after['missing']
            and all(b['source'] not in (ref, 'i:' + second) for b in after['blocks']), 'unresolved conflict')
    try:
        a.as_of('k:' + key, '2000-01-01T00:00:00Z')
    except ReadUnavailable:
        pass
    else:
        raise AssertionError('future task visible')

    sizes = long_history(checked, solution)
    search_key = a.create_task('verify index', 'inspect current schema', 'case-search')['id']
    clients = seed_clients(send, solution, 8)
    timings = {}
    for workers in (1, 4, 8):
        start = threading.Barrier(workers, timeout=10)

        def sample(c):
            start.wait()
            observations = {'v1': [], 'v2': [], 'search': []}
            for n in range(repeats + 1):
                for version in (('v1', 'v2', 'search') if n % 2 else ('v2', 'v1', 'search')):
                    before = time.perf_counter_ns()
                    if version == 'v1':
                        packet = c.call('GET', c.path)
                        latest = packet['through_seq']
                    elif version == 'search':
                        packet = c.call('POST', '/search', dict(query='verify index', scope=dict(solution=solution),
                                                               filters=dict(kinds=['task']),
                                                               skip_seen=False, no_cache=True, top_k=3))
                        require(search_key in json.dumps(packet) and key not in json.dumps(packet),
                                'search must include open task and exclude completed task')
                    else:
                        packet = c.context(str(n), 'schema index')
                        latest = packet['coverage']['latest']
                        require(packet['action'] == 'continue', 'response')
                    observations[version].append((time.perf_counter_ns() - before) / 1e6)
                    if version != 'search':
                        require(latest == 32, 'wrong latest step')
            return observations

        with ThreadPoolExecutor(workers) as pool:
            rows = list(pool.map(sample, clients[:workers]))
        timings[workers] = {}
        for arm in ('v1', 'v2', 'search'):
            elapsed = [t for row in rows for t in row[arm][1:]]
            timings[workers][arm] = dict(n=len(elapsed), first_ms=[round(row[arm][0], 3) for row in rows],
                                         p50_ms=round(percentile(elapsed, .5), 3),
                                         p95_ms=round(percentile(elapsed, .95), 3))
    return dict(schema='2020-12', lifecycle='passed', steps_per_session=32, context_http=timings,
                correction_after_500_bytes=sizes, concurrent_history=concurrent_history(send, solution),
                recovered_observations=recover_observation(send, solution))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--server', type=Path, required=True)
    parser.add_argument('--repeats', type=int, default=20)
    parser.add_argument('--profile-four', action='store_true')
    args = parser.parse_args()
    if args.repeats <= 0:
        parser.error('positive repeats required')
    if args.profile_four:
        print(json.dumps(profile_four(args.server, args.repeats)))
        raise SystemExit(0)
    start = time.perf_counter()
    with isolated_server(args.server) as send:
        startup = time.perf_counter() - start
        report = exercise(send, args.repeats)
    start = time.perf_counter()
    try:
        send('GET', '/health', None, {})
    except (URLError, TimeoutError, ConnectionError):
        report.update(startup_and_login_ms=round(startup*1000), refused_ms=round((time.perf_counter()-start)*1000),
                      conflicting_evidence='clarify', before_creation='unavailable')
    else:
        raise AssertionError('server still available')
    print(json.dumps(report))
