"""Independent Clean-only delivery run. Never pool its costs with paired results."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import uuid

import dialogue_clients as clients
from dialogue_http import isolated_server, require
import dialogue_paired as paired
import dialogue_sequence as sequence
from dialogue_workflow import digest


def hashes(root, tag, scene):
    fixture = dict(festival=sequence.festival, transfer=sequence.transfer,
                   migration=sequence.trial.fixture, detour4=clients)[scene]
    return dict(cli=digest(root / f'bin{tag}/zam.exe'), server=digest(root / f'bin{tag}/zam-server.exe'),
                driver=digest(clients.__file__), workflow=digest(__file__), fixture=digest(fixture.__file__))


def sample(args, path):
    agent, scene = args.agent, args.scene
    cmd = agent.split('-')[0]
    version = subprocess.run([cmd, '--version'], capture_output=True, encoding='utf8',
                             timeout=20, check=True).stdout.strip()
    args.cli = (args.root / f'bin{args.tag}/zam.exe').resolve()
    server = (args.root / f'bin{args.tag}/zam-server.exe').resolve()
    args.clean = True
    args.detour = 4 if scene == 'detour4' else 0
    story = sequence.fixture(scene)[0]
    model = getattr(args, cmd + '_model')
    require(model and (agent == 'codex' or args.kimi_test_home), 'need explicit client model and test profile')
    work = clients.ROOT / 'target/client-acceptance' / uuid.uuid4().hex[:12]
    key = f'{agent}-memory-1'
    doc = dict(synthetic=True, scene=scene, agent=agent, model=model, version=version,
               build=hashes(args.root, args.tag, scene), work_id=work.name)
    with path.open('x', encoding='utf8', newline='\n') as out, isolated_server(server, control=True) as control:
        doc['acl'] = clients.permissions(control, agent)
        doc['run'] = clients.run_arm(args, control, agent, 'memory', work / key, story)
        json.dump(doc, out, indent=2)
        out.write('\n')


def report(root, tag, scene):
    expected = hashes(root, tag, scene)
    doc = dict(synthetic=True, clean_only=True, setup_excluded=True, scene=scene,
               build=expected, audit=digest(sequence.__file__), agents={})
    for agent in ('codex', 'kimi-code'):
        path = root / f'{agent}-{scene}-witness{tag}.json'
        data = json.loads(path.read_bytes())
        acl = data['acl']
        require(data['synthetic'] and data['agent'] == agent and data['scene'] == scene
                and data['build'] == expected and re.fullmatch(r'[0-9a-f]{12}', data['work_id'])
                and all(re.fullmatch(r'[\w. -]{1,60}', data[k]) for k in ('model', 'version'))
                and acl['restored'] and acl['stale_packet_rejected'] and len(acl['revoked']) == 4
                and all(code in (401, 403, 404) for code in acl['revoked']), 'unverified fixture or client')
        log = (clients.ROOT / 'target/client-acceptance' / data['work_id'] /
               f'{agent}-memory-1/home/.zeroaimemory/logs/proxy.log')
        arm = paired.summarize(data['run'], scene, True)
        evidence = sequence.verify(log.read_text('utf8', errors='replace'), scene, arm)
        doc['agents'][agent] = dict(source=digest(path), model=data['model'], version=data['version'],
                                    clean=arm, evidence=evidence)
    return doc


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('root', type=Path)
    parser.add_argument('--tag', type=int, required=True)
    parser.add_argument('--scene', choices=['festival', 'transfer', 'migration', 'detour4'], required=True)
    parser.add_argument('--live', action='store_true')
    parser.add_argument('--agent', choices=['codex', 'kimi-code'])
    parser.add_argument('--codex-model')
    parser.add_argument('--kimi-model')
    parser.add_argument('--kimi-test-home', type=Path)
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    if args.live:
        require(args.agent and not args.output, 'choose one live client')
        sample(args, args.root / f'{args.agent}-{args.scene}-witness{args.tag}.json')
    else:
        require(args.output and not args.agent, 'need output for offline report')
        result = report(args.root, args.tag, args.scene)
        with args.output.open('x', encoding='utf8', newline='\n') as out:
            json.dump(result, out, indent=2)
            out.write('\n')
        for name, a in result['agents'].items():
            print(name, a['clean']['exact'], {k: v for k, v in a['evidence'].items() if k != 'rows'})
        raise SystemExit(int(any(a['evidence'][flag] for a in result['agents'].values()
                                 for flag in ('unverified', 'missing', 'changed'))))
