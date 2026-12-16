"""Measure real hook processes and delivery after an error. No provider calls."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import time
import uuid

import dialogue_clients as clients
from dialogue_eval import ROOT
from dialogue_http import isolated_server, require


def context(agent, event, raw):
    text = raw.decode('utf8').strip()
    if not text:
        return ''
    if agent == 'kimi-code' and event == 'UserPromptSubmit':
        try:
            return json.loads(text)['message']
        except json.JSONDecodeError:
            return text
    data = json.loads(text)['hookSpecificOutput']
    require(data['hookEventName'] == event, 'wrong hook event')
    return data['additionalContext']


def fixture(agent, hints, command, error):
    """Model the envelopes explicitly. Only hook contents come from the live CLI."""
    codex = agent == 'codex'
    field = 'input' if codex else 'messages'
    items = []
    if hints['start']:
        items.append(dict(role='developer' if codex else 'system', content=hints['start']))

    def prompt(label, text):
        question = dict(role='user', content=text)
        if not hints[label]:
            return [question]
        if codex:
            hook = f'<hook_prompt hook_run_id="{label}">{hints[label]}</hook_prompt>'
            return [dict(role='user', content=hook), question]
        hook = f'<hook_result hook_event="UserPromptSubmit">{hints[label]}</hook_result>'
        return [dict(role='user', content=[dict(type='text', text=hook), dict(type='text', text=text)])]

    def exchange(key):
        call = dict(name='Bash', arguments=json.dumps(dict(command=command)))
        if codex:
            return [dict(type='function_call', call_id=key, **call),
                    dict(type='function_call_output', call_id=key, output=error)]
        return [dict(role='assistant', content=None, tool_calls=[
                    dict(type='function', id=key, function=call)]),
                dict(role='tool', tool_call_id=key, content=error)]

    items.extend(prompt('before', 'Check the fixtures.'))
    items.extend(exchange('first'))
    items.append(dict(role='assistant', content='The test failed.'))
    if hints['failure']:
        items.append(dict(role='developer' if codex else 'user', content=hints['failure']))
    items.extend(prompt('next', 'Continue debugging.'))
    tool = dict(name='Bash', parameters=dict(type='object', properties=dict(command=dict(type='string'))))
    body = {field: items, 'tools': [dict(type='function', **(tool if codex else dict(function=tool)))]}
    switch = [dict(role='assistant', content='Checked.')]
    switch.extend(prompt('switch', 'Unrelated question. Return only the sum of 17 and 24.'))
    return dict(body=body, retry=exchange('retry'), switch=switch)


def replay(binary, agent, hints, command, error):
    require('Orchid' in hints['start'] or 'ZC-59' in hints['start'], 'missing startup task')
    require(not hints['pre'], 'unexpected pre-tool instructions need a separate envelope')
    name = 'cmd::proxy::context::clean::tests::replay_hook_session'
    data = fixture(agent, hints, command, error)
    run = subprocess.run([binary, name, '--ignored', '--exact', '--nocapture'],
                         input=json.dumps(data).encode(), capture_output=True, timeout=30)
    require(run.returncode == 0, 'hook projection or retry failed')
    rows = re.findall(rb'HOOK_SESSION (\w+) (\d+) (\d+)', run.stdout)
    require([step for step, _, _ in rows] == [b'debug', b'switch'], 'missing hook replay')
    return {step.decode(): dict(raw_bytes=int(raw), sent_bytes=int(sent)) for step, raw, sent in rows}


def episode(args, control, agent, work, triggered, codec):
    work.mkdir(parents=True)
    subprocess.run(['git', 'init', '-q'], cwd=work, check=True)
    token, solution, send = clients.project(control, agent, 'normal')
    sid = 'probe-' + uuid.uuid4().hex
    if args.proxy_test:
        seed = clients.Agent(send, solution, sid + '-seed', agent)
        seed.open()
        clients.update_task(seed)
    rows = {}
    hints = {}
    kimi = agent == 'kimi-code'
    with clients.proxy(args.cli, work, control, token, solution, agent, 'normal', {}) as (_, env):
        if kimi:
            # Probe the installed executable. Keep the memory cache private
            # and initially absent. The hook only invokes kimi --version.
            env['KIMI_CODE_HOME'] = str(args.kimi_bin.parent.parent)
        cache = work / 'home/.zeroaimemory/kimi-version.json'
        require(not cache.exists(), 'version cache already exists')

        def measure(cmd, event, label, **extra):
            payload = dict(session_id=sid, cwd=str(work), hook_event_name=event, **extra)
            start = time.perf_counter_ns()
            result = subprocess.run([args.cli, 'hook', cmd, '--agent', agent.split('-')[0]],
                                    input=json.dumps(payload).encode(), cwd=work, env=env,
                                    capture_output=True, check=True, timeout=30)
            ms = (time.perf_counter_ns() - start) // 1_000_000
            value = context(agent, event, result.stdout)
            hints[label] = value
            rows[label] = dict(ms=ms, bytes=len(value.encode()),
                               tokens=len(codec.encode(value, add_special_tokens=False).ids),
                               hit='PORTGUIDE' in value)

        def prompt(label, text):
            measure('prompt', 'UserPromptSubmit', label,
                    prompt=[dict(type='text', text=text)] if kimi else text)

        measure('session-start', 'SessionStart', 'start', source='startup')
        version = json.loads(cache.read_text('utf8')) if cache.exists() else {}
        prompt('before', 'Check the fixtures.')
        # A previously visible hint is intentionally suppressed. Publish the
        # fixture only after the startup digest has been delivered.
        send('POST', '/spaces/knowledge/entries',
             dict(kind='insight', title='PORTGUIDE use an ephemeral port',
                  body='Choose port zero and read the assigned address.',
                  data=dict(kind='gotcha'), triggers=[
                      dict(type='error_regex', pattern='zeta failed' if triggered else 'omega failed')]), {})
        tool = dict(tool_name='Bash', tool_input=dict(command='cargo test fixture'))
        measure('pre-tool', 'PreToolUse', 'pre', **tool)
        message = 'Exit code 1\nzeta failed'
        measure('post-tool', 'PostToolUseFailure', 'failure', **tool,
                error=dict(message=message) if kimi else message)
        prompt('next', 'Continue debugging.')
        prompt('switch', 'Unrelated question. Return only the sum of 17 and 24.')
        report = dict(agent=agent, triggered=triggered, steps=rows, version=version.get('version'),
                      version_timeout=version.get('timed_out', False))
        if args.proxy_test:
            report['synthetic_projection'] = replay(args.proxy_test, agent, hints,
                                                    tool['tool_input']['command'], message)
        return report


def main():
    import tokenizers
    parser = argparse.ArgumentParser()
    for flag in ('server', 'cli', 'output', 'kimi-bin', 'tokenizer'):
        parser.add_argument('--' + flag, type=Path, required=True)
    parser.add_argument('--repeats', type=int, default=3)
    parser.add_argument('--proxy-test', type=Path, help='test executable of zam for hook replay')
    args = parser.parse_args()
    args.cli = args.cli.resolve()
    args.kimi_bin = args.kimi_bin.resolve(strict=True)
    if args.repeats < 1 or args.kimi_bin.parent.name != 'bin' or args.kimi_bin.stem != 'kimi':
        parser.error('specify installed bin/kimi and a positive repeat count')
    codec = tokenizers.Tokenizer.from_file(str(args.tokenizer))
    codec.no_truncation()
    codec.no_padding()
    root = ROOT / 'target' / 'client-acceptance' / uuid.uuid4().hex[:12]
    failed = False
    with args.output.open('x', encoding='utf8') as out:
        for i in range(args.repeats):
            for agent in ('codex', 'kimi-code'):
                for trigger in (bool(i % 2), not i % 2):
                    # Isolate users, previously delivered hints and auth limiters.
                    with isolated_server(args.server, control=True) as control:
                        work = root / f'{agent}-{i}-{trigger}'
                        row = episode(args, control, agent, work, trigger, codec)
                        print(json.dumps(row), file=out, flush=True)
                        hits = [k for k, v in row['steps'].items() if v['hit']]
                        print(i, agent, trigger, row['version'], hits, flush=True)
                        if hits != (['next' if agent == 'kimi-code' else 'failure'] if trigger else []):
                            failed = True
    require(not failed, 'unexpected delivery')


if __name__ == '__main__':
    main()
