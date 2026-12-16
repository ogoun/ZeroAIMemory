"""Rebuild paired Normal / Clean metrics. No prompts, profiles or server addresses."""
import argparse
import json
from hashlib import sha256
from pathlib import Path
from statistics import median

# Number of scored turns and position of the independent question after setup.
SCENES = {'short': (3, 2), 'long': (8, 7), 'switch': (7, 4), 'protected': (8, 7)}
UPDATE = (5, 3)
FIELDS = ('input_fresh', 'cache_read', 'cache_write', 'output')


def require(ok, message):
    if not ok:
        raise ValueError(message)


def summarize_arm(arm, scene, clean):
    count, independent = UPDATE if scene == 'update' else SCENES[scene]
    turns = arm['turns']
    require(len(turns) == count + 1 and turns[0]['setup'] and turns[0]['exact'], 'setup or turn count')
    scored = turns[1:]
    require(all(t['matched'] and t['status'] == 200 and not t['calls'] for t in scored),
            'client/provider discrepancy, HTTP error or unexpected tool call')
    skipped = arm.get('skipped', [])
    require(arm['receipts'] == (count - len(skipped) if clean else 0) and not arm['fallback']
            and not arm['v2'] and not arm['overflow'], 'unexpected path or missing receipt')
    require(all(type(t['usage'][k]) is int and t['usage'][k] >= 0 for t in scored for k in FIELDS),
            'invalid usage')
    totals = {k: sum(t['usage'][k] for t in scored) for k in FIELDS}
    totals['input'] = totals['input_fresh'] + totals['cache_read'] + totals['cache_write']
    totals['total'] = totals['input'] + totals['output']
    totals['independent_fresh'] = scored[independent]['usage']['input_fresh']
    totals['exact'] = sum(t['exact'] for t in scored)
    totals['turns'] = count
    totals['passed'] = arm['passed']
    if scene == 'update':
        probes = [scored[2], scored[4]]
        require(all(t['recovered'] == t['exact'] and not (t['recovered'] and t['abstained'])
                    for t in probes), 'invalid task response')
        totals['recovered'] = [t['recovered'] for t in probes]
        totals['abstained'] = [t['abstained'] for t in probes]
    if clean:
        require(arm['clean'] == arm['receipts'] == len(arm['retained']), 'wrong clean count')
        if skipped:
            require(not arm['passed'], 'unexpected pass despite skipped turns')
            # The epoch file may describe a previous turn. Count provider usage
            # but withhold all packet conclusions for this arm, even if exact.
            totals.update(receipts=arm['receipts'], skipped=skipped)
            return totals
        packets = [t['packet'] for t in scored]
        require(all(packets), 'missing clean epoch')
        totals.update(receipts=arm['receipts'], packet_bytes=[p['size'] for p in packets],
                      retained=arm['retained'], injected_rows=sum(p['rows'] for p in packets),
                      max_corrections=max(p['corrections'] for p in packets),
                      independent_empty=(packets[independent]['size'] == 0 and
                                         arm['retained'][independent] == 0))
    return totals


def compare(normal, clean):
    delta = {k: round(100 * (clean[k] / normal[k] - 1), 2) if normal[k] else None
             for k in ('input', 'input_fresh', 'total')}
    return dict(normal=normal, clean=clean, change_percent=delta)


def selector(path, structured):
    report = json.loads(path.read_text('utf8'))
    trials = report['trials']
    require(report['synthetic'] and report.get('structured', False) == structured and len(trials) == 8,
            'unexpected selector experiment')
    usage = [trial['usage'] for trial in trials]
    require(not any(u.get('error') for u in usage), 'incomplete selector run')
    return dict(model=report['model'], valid=sum(t['selected'] is not None for t in trials),
                exact=sum(t['exact'] for t in trials), trials=len(trials),
                median_ms=median(u['elapsed_ms'] for u in usage),
                within_1500ms=sum(u['elapsed_ms'] <= 1500 for u in usage),
                input=sum(u['prompt'] for u in usage), output=sum(u['output'] for u in usage))


def build(directory, tag, update_tag=None, retry_tag=None, update_retry_tag=None):
    report = dict(synthetic=True, repeats=1, setup_excluded=True, agents={})
    scripts = set()
    for agent in ('codex', 'kimi-code'):
        pairs = {}
        versions = []
        scenes = [(scene, tag, False) for scene in SCENES]
        if update_tag:
            scenes.append(('update', update_tag, False))
        if update_retry_tag and (directory / f'{agent}-update-{update_retry_tag}.json').exists():
            require(update_tag and update_retry_tag != update_tag, 'invalid update retry')
            scenes.append(('update', update_retry_tag, True))
        if retry_tag:
            require(tag != retry_tag, 'retry tag must differ')
            scenes.extend((scene, retry_tag, True) for scene in SCENES
                          if (directory / f'{agent}-{scene}-{retry_tag}.json').exists())
        for scene, run_tag, retry in scenes:
            path = directory / f'{agent}-{scene}-{run_tag}.json'
            data = path.read_bytes()
            raw = json.loads(data)
            acl = raw['acl'][agent]
            require(acl['restored'] and acl['stale_packet_rejected'] and len(acl['revoked']) == 4 and
                    all(code in (401, 403, 404) for code in acl['revoked']), 'access checks failed')
            large = scene in ('long', 'protected')
            require(raw['clean'] and raw['simulation'] and raw.get('task_update', False) == (scene == 'update')
                    and raw['long_history'] == large and
                    raw['switching'] == (scene == 'switch') and raw['constrained'] == (scene == 'protected')
                    and (not large or raw['batch_rows'] == 160), 'wrong scenario')
            versions.append(raw['versions'][agent])
            runs = raw['runs']
            require(len(runs) == 2, 'expected one pair')
            pair = compare(*(summarize_arm(runs[f'{agent}-{mode}-1'], scene, mode == 'memory')
                             for mode in ('normal', 'memory')))
            pair.update(source_sha256=sha256(data).hexdigest(),
                        order=[k.removeprefix(agent + '-').removesuffix('-1') for k in runs])
            if retry:
                pair['script_sha256'] = raw['script_sha256']
                report.setdefault('retries', {})[f'{agent}-{scene}'] = pair
            elif scene == 'update':
                pair['script_sha256'] = raw['script_sha256']
                report.setdefault('task_update', {})[agent] = pair
            else:
                scripts.add(raw['script_sha256'])
                pairs[scene] = pair
        require(all(v == versions[0] for v in versions), 'client version changed')
        def total(mode):
            return {k: sum(p[mode][k] for p in pairs.values()) for k in (*FIELDS, 'input', 'total', 'exact', 'turns')}
        report['agents'][agent] = dict(client=versions[0], cases=pairs,
                                       aggregate=compare(total('normal'), total('clean')))
    require(len(scripts) == 1, 'mixed client driver revisions')
    retries = report.get('retries', {})
    require(not retry_tag or any(not k.endswith('-update') for k in retries), 'no retry files')
    require(not update_retry_tag or any(k.endswith('-update') for k in retries), 'no update retries')
    report['script_sha256'] = scripts.pop()
    return report


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--directory', type=Path, required=True)
    parser.add_argument('--tag', required=True)
    parser.add_argument('--update-tag')
    parser.add_argument('--update-retry-tag')
    parser.add_argument('--retry-tag')
    parser.add_argument('--plain', type=Path)
    parser.add_argument('--structured', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if bool(args.plain) != bool(args.structured):
        parser.error('supply both selector runs')
    report = build(args.directory, args.tag, args.update_tag, args.retry_tag, args.update_retry_tag)
    if args.plain:
        report['selector'] = dict(plain=selector(args.plain, False), structured=selector(args.structured, True))
    with args.output.open('x', encoding='utf8') as out:
        json.dump(report, out, ensure_ascii=False, indent=2)
        out.write('\n')
    for agent, group in report['agents'].items():
        print(agent, group['aggregate'])
    pairs = [p for group in report['agents'].values() for p in group['cases'].values()]
    pairs.extend(report.get('task_update', {}).values())
    pairs.extend(report.get('retries', {}).values())
    return int(any(not row[mode]['passed'] for row in pairs for mode in ('normal', 'clean')))


if __name__ == '__main__':
    raise SystemExit(main())
