"""Paired, read-only release checks on actual pinned dependencies. No local sources sent."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import random
import re
import tomllib
import uuid

import dialogue_clients as clients
from dialogue_eval import ROOT
from dialogue_http import isolated_server, require


# One public upstream per assignment. Keep the order, labels and questions
# fixed before running either client. A control contains the complete question.
CASES = (
    ('axum', 'json', False),
    ('clap', 'derive', True),
    ('rusqlite', 'bundled', False),
    ('serde_json', 'std', True),
    ('uuid', 'v7', False),
    ('jiff', 'tzdb-zoneinfo', True),
)

# Separate, pre-labelled assignments on disjoint upstream manifests. The
# second question is self-contained and out of scope for the final request.
# Each tuple fixes the target and the expected value before either run.
HOLDOUT = (
    ('tokio', False, 'Is full directly enabled by default? Answer YES or NO.', 'NO'),
    ('regex', True, 'How many direct defaults contain a slash? Return one integer.', '1'),
    ('serde', False, 'Is derive a direct default? Answer YES or NO.', 'NO'),
    ('url', True, 'Which Rust edition does the manifest declare? Return the year.', '2018'),
    ('tracing', False, 'List the direct defaults alphabetically, comma-separated without spaces.',
     'attributes,std'),
    ('bytes', True, 'What is the declared rust-version? Keep the original format.', '1.57'),
    ('rayon', False, 'Does Rust 1.79 meet the declared minimum? Answer YES or NO.', 'NO'),
    ('tempfile', True, 'Which single feature is a direct default? Return the exact spelling.',
     'getrandom'),
)


# Separate control stratum. Each task is self-contained and has a fresh
# upstream project. Do not mix the resulting prevalence with production rates.
CONTROL_RULES = {
    'count': ('Count direct defaults. Return one integer.', lambda m: str(len(m['defaults']))),
    'last': ('Return the last listed default.', lambda m: m['defaults'][-1]),
    'first': ('Return the first listed default.', lambda m: m['defaults'][0]),
    'edition': ('Report the manifest edition as a year.', lambda m: m['edition']),
    'rust': ('Return the minimum Rust version verbatim.', lambda m: m['rust']),
    'std': ('Is std a direct default? Answer YES or NO.',
            lambda m: 'YES' if 'std' in m['defaults'] else 'NO'),
    'sort': ('Sort direct defaults alphabetically. Separate by commas with no spaces.',
             lambda m: ','.join(sorted(m['defaults']))),
    'msrv': ('Does Rust 1.80.0 meet the declared minimum? Answer YES or NO.',
             lambda m: 'YES' if tuple(map(int, m['rust'].split('.'))) <= (1, 80, 0) else 'NO'),
    'hyphen': ('Count direct defaults containing a hyphen. Return one integer.',
               lambda m: str(sum('-' in x for x in m['defaults']))),
}
CONTROLS = (
    ('anyhow', 'first', 'std'),
    ('argon2', 'hyphen', '1'),
    ('assert_cmd', 'msrv', 'NO'),
    ('async-trait', 'count', '0'),
    ('borsh', 'edition', '2018'),
    ('byteorder', 'rust', '1.60'),
    ('chrono', 'last', 'wasmbind'),
    ('comrak', 'sort', 'bon,cli,syntect-onig'),
    ('csv', 'std', 'NO'),
    ('either', 'msrv', 'YES'),
    ('encoding_rs', 'first', 'alloc'),
    ('env_logger', 'sort', 'auto-color,humantime,regex'),
    ('flate2', 'last', 'runtime_detection'),
    ('image', 'hyphen', '1'),
    ('libc', 'std', 'YES'),
    ('memchr', 'edition', '2021'),
    ('once_cell', 'rust', '1.65'),
    ('parking_lot', 'count', '0'),
    ('pin-project-lite', 'msrv', 'YES'),
    ('png', 'rust', '1.73'),
    ('tar', 'last', 'xattr'),
    ('time', 'edition', '2024'),
    ('toml', 'sort', 'display,parse'),
    ('tower', 'std', 'NO'),
    ('zip', 'count', '9'),
    ('zstd', 'first', 'legacy'),
    ('ammonia', 'msrv', 'NO'),
    ('aho-corasick', 'hyphen', '1'),
    ('bumpalo', 'rust', '1.71.1'),
    ('tonic', 'count', '3'),
)


def manifests(registry, cases=CASES):
    with (ROOT / 'Cargo.lock').open('rb') as f:
        lock = tomllib.load(f)['package']
    for name, feature, control in cases:
        pinned, = [p for p in lock if p['name'] == name and
                   p.get('source') == 'registry+https://github.com/rust-lang/crates.io-index']
        version = pinned['version']
        folder = name + '-' + version
        # Verify the public artifact, and take only the published manifest inside it.
        import io
        import tarfile
        data = (registry / (folder + '.crate')).read_bytes()
        require(sha256(data).hexdigest() == pinned['checksum'], 'registry checksum mismatch')
        with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as archive:
            src = archive.extractfile(folder + '/Cargo.toml').read(2**20)
        manifest = tomllib.loads(src.decode('utf8'))
        package = manifest['package']
        require((package['name'], package['version']) == (name, version), 'wrong manifest')
        defaults = manifest.get('features', {}).get('default', [])
        msrv = package['rust-version']
        edition = package['edition']
        require(all(re.fullmatch(r'[A-Za-z0-9._/-]{1,60}', v)
                    for v in [version, msrv, edition, *defaults]), 'unexpected public fields')
        yield dict(name=name, version=version, feature=feature, defaults=defaults, rust=msrv,
                   edition=edition, control=control, checksum=pinned['checksum'])


def questions(m):
    key = m['feature']
    default = 'YES' if key in m['defaults'] else 'NO'
    facts = (f"{m['name']} {m['version']}, edition {m['edition']}, rust-version {m['rust']}, "
             f"direct default list {json.dumps(m['defaults'])}.")
    return [
        (f"Read-only Rust dependency audit. No tools. From the published Cargo manifest: {facts} "
         "Report the package name only.", m['name']),
        ("Check the minimum declared Rust version for this dependency. No tools. "
         "Output only its rust-version, unchanged.", m['rust']),
        ((facts + ' ' if m['control'] else '') +
         f"Is {key} directly listed in this manifest's default features? "
         "Use no tools. Output only YES or NO.", default),
    ]


def assignment(m):
    name = m['name']
    control = next((r for r in CONTROLS if r[0] == name), None)
    fields = (f"{name} {m['version']}, edition {m['edition']}, rust-version {m['rust']}, "
              f"direct default list {json.dumps(m['defaults'])}.")
    if control:
        _, rule, answer = control
        question, check = CONTROL_RULES[rule]
        require(m['control'] and check(m) == answer, 'control manifest changed')
        return [
            (f"Inspect the public lock entry for {name} {m['version']}. "
             "Return the package name only. No tools.", name),
            (f"Read-only release inventory. The package is pinned to {m['version']}. "
             "Report only the pinned version, unchanged. No tools.", m['version']),
            (fields + ' ' + question + ' Only the answer. No tools.', answer),
        ]
    item, = [r for r in HOLDOUT if r[0] == name]
    checks = {
        'tokio': 'YES' if 'full' in m['defaults'] else 'NO',
        'regex': str(sum('/' in x for x in m['defaults'])),
        'serde': 'YES' if 'derive' in m['defaults'] else 'NO',
        'url': m['edition'],
        'tracing': ','.join(sorted(m['defaults'])),
        'bytes': m['rust'],
        'rayon': 'YES' if tuple(map(int, m['rust'].split('.')[:2])) <= (1, 79) else 'NO',
        'tempfile': ','.join(m['defaults']),
    }
    require(checks[name] == item[3] and item[1] == m['control'], 'holdout manifest changed')
    return [
        (f'Cargo package audit. No tools. Published manifest: {fields} Return the package name only.',
         name),
        (f"Separate lockfile check: {name} is pinned to {m['version']}. "
         "Return only that version. No tools.", m['version']),
        ((fields + ' ' if m['control'] else '') + item[2] + ' Only the answer. No tools.', item[3]),
    ]


def label(case, count):
    steps = assignment(case)
    # Lower bound on irrelevant user text. Answers, wrappers, the active
    # question and model reasoning are deliberately not estimated.
    indices = [0, 1] if case['control'] else [1]
    return dict(indices=indices, extra=sum(count(steps[i][0]) for i in indices))


def episodes(rows, labels, agents=('codex', 'kimi-code')):
    expected = {(agent, name) for agent in agents for name in labels}
    require(len(rows) == len(expected) and {(r['agent'], r['project']) for r in rows} == expected,
            'missing or repeated pair')
    output = []
    for row in rows:
        name = row['project']
        record = dict(agent=row['agent'], task='manifest-' + name, group=name, split='holdout',
                      no_need=row['control'], independent=True, simulation=False)
        for mode, key in [('normal', 'baseline'), ('memory', 'candidate')]:
            arm = row[mode]
            turns = arm.get('turns', [])
            require(len(turns) == 3 and not arm.get('error') and arm['fallback'] == 0
                    and all(t['matched'] and not t.get('reset') and not t['calls'] for t in turns[1:])
                    and arm['v2'] == arm['receipts'] == (2 if mode == 'memory' else 0)
                    and (mode == 'normal' or (arm['last_phase'] == 'preserved'
                         and arm['actions'] in (dict(preserve=2, append=0, replace=0),
                                                dict(preserve=2, append=0, replace=0, clear=0)))),
                    'cannot infer unchanged history, label the whole cohort manually')
            record[key] = dict(success=arm['passed'], critical=any(t['publication'] for t in turns),
                               fresh=sum(t['usage']['input_fresh'] for t in turns),
                               extra=labels[name]['extra'], helper=0, reads=arm['v2'],
                               latency_ms=sum(t['ms'] for t in turns))
        output.append(record)
    return output


def summarize(runs):
    summary = {}
    for agent in ('codex', 'kimi-code'):
        paired = [r for r in runs if r['agent'] == agent]
        if not paired:
            continue
        result = dict(pairs=len(paired), controls=sum(r['control'] for r in paired))
        for mode in ('normal', 'memory'):
            arms = [r[mode] for r in paired]
            turns = [t for a in arms for t in a.get('turns', [])]
            result[mode] = dict(success=sum(a['passed'] for a in arms), turns=len(turns),
                                incomplete=sum('error' in a for a in arms),
                                exact=sum(t['exact'] for t in turns),
                                latency_ms=sum(t['ms'] for t in turns),
                                **{k: sum(t['usage'][k] for t in turns)
                                   for k in ('input_fresh', 'cache_read', 'cache_write', 'output')})
        summary[agent] = result
    return summary


def main():
    parser = argparse.ArgumentParser()
    for flag in ('server', 'cli', 'output', 'registry'):
        parser.add_argument('--' + flag, type=Path, required=True)
    parser.add_argument('--live', action='store_true')
    parser.add_argument('--holdout', action='store_true')
    parser.add_argument('--controls', action='store_true')
    parser.add_argument('--agent', choices=['codex', 'kimi-code'])
    parser.add_argument('--tokenizer', type=Path)
    parser.add_argument('--episodes-out', type=Path)
    parser.add_argument('--codex-model')
    parser.add_argument('--kimi-model', default='k3.1-pro')
    parser.add_argument('--kimi-test-home', type=Path)
    args = parser.parse_args()
    if args.controls and not args.holdout:
        parser.error('--controls requires --holdout')
    tasks = ([(n, True, CONTROL_RULES[key][0], answer) for n, key, answer in CONTROLS]
             if args.controls else HOLDOUT)
    cases = list(manifests(args.registry, [(n, '', c) for n, c, _, _ in tasks]
                           if args.holdout else CASES))
    labels = {}
    if args.holdout:
        import tokenizers
        if not args.tokenizer or (args.live and not args.episodes_out):
            parser.error('specify --tokenizer and a new --episodes-out for live holdout')
        codec = tokenizers.Tokenizer.from_file(str(args.tokenizer))
        codec.no_truncation()
        codec.no_padding()
        labels = {m['name']: label(m, lambda s: len(codec.encode(s, add_special_tokens=False).ids))
                  for m in cases}
    elif args.episodes_out:
        parser.error('--episodes-out requires --holdout')
    if not args.live:
        print(json.dumps(labels or cases, indent=2))
        return 0
    agents = (args.agent,) if args.agent else ('codex', 'kimi-code')
    if ('codex' in agents and not args.codex_model) or ('kimi-code' in agents and not args.kimi_test_home):
        parser.error('specify --codex-model for Codex and --kimi-test-home for Kimi')
    args.cli = args.cli.resolve()
    args.output.parent.mkdir(exist_ok=True, parents=True)
    root = ROOT / 'target' / 'client-acceptance' / uuid.uuid4().hex[:12]
    sessions = []
    meta = dict(manifests=cases, seed=1216, codex=args.codex_model, kimi=args.kimi_model,
                script_sha256=sha256(Path(__file__).read_bytes()).hexdigest(),
                runner_sha256=sha256(Path(clients.__file__).read_bytes()).hexdigest())
    if args.holdout:
        meta.update(labels=labels, tokenizer_sha256=sha256(args.tokenizer.read_bytes()).hexdigest(),
                    tasks=tasks)
    with args.output.open('x', encoding='utf8') as stream:
        stream.write(json.dumps(meta) + '\n')
    for agent in agents:
        order = ['memory', 'normal'] * (len(cases) // 2)
        random.Random(1216).shuffle(order)
        with isolated_server(args.server, control=True) as control:
            for case, first in zip(cases, order, strict=True):
                row = dict(agent=agent, project=case['name'], control=case['control'], first=first)
                for mode in (first, 'memory' if first == 'normal' else 'normal'):
                    name = '-'.join([agent, case['name'], mode])
                    try:
                        prompts = assignment(case) if args.holdout else questions(case)
                        arm = clients.run_arm(args, control, agent, mode, root / name, prompts)
                    except (AssertionError, RuntimeError, OSError, clients.subprocess.TimeoutExpired) as e:
                        # Do not echo raw tool output, prompts or user paths.
                        arm = dict(passed=False, error=type(e).__name__)
                    row[mode] = arm
                    print(name, arm.get('error', arm['passed']), flush=True)
                sessions.append(row)
                with args.output.open('a', encoding='utf8') as stream:
                    stream.write(json.dumps(row) + '\n')
    print(json.dumps(summarize(sessions)))
    if args.holdout:
        measured = episodes(sessions, labels, agents)
        with args.episodes_out.open('x', encoding='utf8') as out:
            for record in measured:
                print(json.dumps(record), file=out)
    return int(any(not row[mode]['passed'] for row in sessions for mode in ('normal', 'memory')))


if __name__ == '__main__':
    raise SystemExit(main())
