"""Compare Clean across two builds on complete dialogues selected by an offline parity report."""
import argparse
import json
from pathlib import Path
import re

import dialogue_agent_cache as trial
from dialogue_cache_report import checked, compare
from dialogue_http import isolated_server, require
from dialogue_workflow import digest


BUILDS = ('before', 'after')


class UncachedProvider(trial.choice.Provider):
    """Request a fresh evaluation on every turn, including setup."""

    def request(self, path, body=None):
        if path != '/v1/chat/completions':
            return super().request(path, body)
        reply = super().request(path, dict(body, cache_prompt=False))
        usage = trial.choice.cost(reply['usage'])
        timings = reply.get('timings', {})
        require(usage['cached'] == 0 and timings.get('cache_n') == 0
                and timings.get('prompt_n') == usage['input'], 'uncached evaluation not confirmed')
        return reply


def selection(parity, servers):
    require(parity['synthetic'] and parity['setup_included'] and parity['servers'] == servers
            and tuple(parity['scenes']) == trial.CONTINUITY
            and not any(parity[b]['overflow'] for b in BUILDS), 'wrong parity report')
    changes = {}
    for row in parity['changes']:
        scene, i = row['scene'], row['turn']
        require(scene in trial.CONTINUITY and 0 < i <= (trial.CASES | trial.FIELD_CASES)[scene][0],
                'unknown turn')
        turns = changes.setdefault(scene, {})
        require(i not in turns, 'duplicate change')
        turns[i] = {b: len(row[b]['sources']) for b in BUILDS}
    require(changes, 'no changed scenes')
    return changes


def summarize(arms, changes):
    plan = [(scene, order, b) for order, builds in enumerate((BUILDS, BUILDS[::-1]))
            for scene in changes for b in builds]
    require([(r['scene'], r['order'], r['build']) for r in arms] == plan, 'incomplete or reordered trial')
    rows = {(a['scene'], a['order'], a['build']): checked(a) for a in arms}
    pairs = []
    for order in range(2):
        for scene, turns in changes.items():
            samples = {b: rows[scene, order, b] for b in BUILDS}
            for i, (left, right) in enumerate(zip(*samples.values(), strict=True)):
                sizes = {b: samples[b][i]['records'] for b in BUILDS}
                if i in turns:
                    require(sizes == turns[i], 'source counts differ from parity')
                else:
                    require(left['records'] == right['records'] and
                            left['usage']['input'] == right['usage']['input'], 'unexpected input change')
            pairs.append(dict(scene=scene, order=order, changed=sorted(turns),
                              totals={b: trial.total(s) for b, s in samples.items()},
                              missed={b: [r['turn'] for r in s if r['probe'] and not r['exact']]
                                      for b, s in samples.items()},
                              unfinished_probes={b: [r['turn'] for r in s if r['probe'] and not r['stopped']]
                                                 for b, s in samples.items()},
                              **compare(samples['before'], samples['after'])))
    totals = {b: trial.total([r for (_, _, build), s in rows.items() if build == b for r in s])
              for b in BUILDS}
    return dict(pairs=pairs, totals=totals)


def program(args):
    require(not args.output.exists(), 'new output path required')
    servers = {b: digest(getattr(args, b)) for b in BUILDS}
    changes = selection(json.loads(args.parity.read_bytes()), servers)
    for scene in changes:
        if scene in trial.FIXTURES:
            trial.checked_fixture(scene)
    provider = UncachedProvider() if args.no_cache else trial.choice.Provider()
    require(re.fullmatch(r'[A-Za-z0-9._-]{1,96}', provider.model), 'invalid model')
    arms = []
    with isolated_server(args.before) as before, isolated_server(args.after) as after:
        send = dict(before=before, after=after)
        for order, builds in enumerate((BUILDS, BUILDS[::-1])):
            for scene in changes:
                for b in builds:
                    rows = trial.run_arm(send[b], provider, scene, 'clean')
                    trial.validate(rows, scene)
                    arms.append(dict(scene=scene, order=order, build=b, mode='clean', rows=rows))
                    print(scene, order, b, trial.total(rows), flush=True)
    result = dict(synthetic=True, teacher_forced=True, setup_excluded=True, mode='clean',
                  no_cache=args.no_cache, model=provider.model, servers=servers, parity=digest(args.parity),
                  driver=digest(__file__), workflow=digest(trial.__file__), **summarize(arms, changes))
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(result, f, indent=2)
        f.write('\n')
    print(result['totals'])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--live', action='store_true', required=True)
    parser.add_argument('--no-cache', action='store_true',
                        help='require zero cache reads on each request for a quality control run')
    for flag in ('before', 'after', 'parity', 'output'):
        parser.add_argument('--' + flag, type=Path, required=True)
    program(parser.parse_args())
