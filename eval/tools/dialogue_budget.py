"""Cumulative Normal/Clean series. Never substitute bytes or prefix estimates for client usage."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re

import dialogue_clients as clients
from dialogue_http import require
from dialogue_paired import aggregate
from dialogue_series import validate
from dialogue_workflow import digest

HISTORY = Path(__file__).resolve().parents[1] / 'results'
AGENTS = ('codex', 'kimi-code')
SCENES = ('transfer', 'festival', 'migration', 'detour4')
KEYS = ('input', 'input_fresh', 'cache_read', 'cache_write', 'output', 'turns', 'exact', 'probes', 'solved')
PATTERN = re.compile(r'context prefix [^\r\n]*? seq=(\d+) budget=(\d+(?:,\d+){4}|na)$')


def change(before, after):
    return {k: round(100*(after[k]/before[k]-1), 3) if before[k] else None
            for k in ('input', 'input_fresh', 'output')}


def paired_growth(before, after):
    """Difference in percentage points after normalizing each build to its own Normal."""
    def ratio(arm, k):
        require(arm['normal'][k] > 0, 'missing normal denominator')
        return arm['clean'][k] / arm['normal'][k]
    return {k: round(100*(ratio(before, k)-ratio(after, k)), 3) for k in ('input','input_fresh')}


def paired_checks(normal, clean):
    return dict(more_correct=clean['solved'] > normal['solved'],
                fewer_input=clean['input'] < normal['input'],
                fewer_uncached=clean['input_fresh'] < normal['input_fresh'])


def totals(case, arm):
    require(len(case['pairs']) == 2, 'missing crossover')
    actual = aggregate([p[arm] for p in case['pairs']])
    require(all(actual[k] == case['total'][arm][k] for k in actual)
            and actual['input'] == sum(actual[k] for k in ('input_fresh', 'cache_read', 'cache_write')),
            'incorrect usage sums')
    return {k: actual[k] for k in KEYS}


def budget(line, size):
    body, head, fixed, history, current = map(int, line.split(','))
    raw, sent = (sum(size[k].values()) for k in ('raw', 'sent'))
    require(head == size['head'] and head + fixed + history + current == raw, 'invalid message split')
    other = body - raw - size['tools'] - size['instructions']
    kept = history + sent - raw
    require(min(other, kept) >= 0 and current > 0, 'unbalanced request')
    return Counter(body=body, head=head, protected=fixed, current=current, history=history,
                   tools=size['tools'], instructions=size['instructions'], framing_and_options=other,
                   sent=body-raw+sent, remaining=kept, minimum_bytes=body-history)


def distribution(case, raw, agent):
    """Align the provider, client and trace by sequence. Missing layouts disable only this analysis."""
    require(re.fullmatch(r'[0-9a-f]{12}', raw['work_id']), 'invalid work id')
    arms = {}
    for mode, name in [('normal', 'normal'), ('memory', 'clean')]:
        parts = Counter()
        roles = Counter()
        phases = {}
        for j, pair in enumerate(case['pairs'], 1):
            key = f'{agent}-{mode}-{j}'
            arm = pair[name]
            comp = arm['composition']
            trace = raw['runs'][key]
            require(len(trace['turns']) == arm['turns']+1, 'invalid turn count')
            if not comp['complete']:
                return None
            file = clients.ROOT / 'target/client-acceptance' / raw['work_id'] / key / 'home/.zeroaimemory/logs/proxy.log'
            matches = [PATTERN.search(s) for s in file.read_text('utf8', errors='replace').splitlines()
                       if 'context prefix ' in s]
            require(all(matches) and [int(m[1])-1 for m in matches] == comp['turn_ids'] ==
                    list(range(1, arm['turns']+1)), 'sequence gap')
            if any(m[2] == 'na' for m in matches):
                return None
            for i, (m, size, item, prefix) in enumerate(zip(
                    matches, comp['sizes'], trace['turns'][1:], trace['message_prefix'], strict=True), 1):
                b = budget(m[2], size)
                require(sum(size['raw'].values()) == prefix['raw'] and sum(size['sent'].values()) == prefix['sent']
                        and size['shared'] == prefix['sent_common'], 'request mismatch')
                require(name == 'clean' or b['sent'] == b['body'], 'unexpected normal rewrite')
                parts.update(b)
                roles.update(size['sent'])
                usage = item['usage']
                phase = ('independent' if item['independent'] else
                         'return' if trace['turns'][i-1]['independent'] else
                         'probe' if item['probe'] else 'write')
                phases.setdefault(phase, Counter()).update(
                    turns=1, fresh=usage['input_fresh'], shared=size['shared'], raw_shared=prefix['raw_common'],
                    suffix=prefix['sent']-size['shared'], raw_suffix=prefix['raw']-prefix['raw_common'],
                    cache_read=usage['cache_read'], cache_write=usage['cache_write'],
                    history=b['history'], remaining=b['remaining'], changed=int(
                        any(size[k+'_changed'] for k in ('head', 'tools', 'instructions'))))
        total = totals(case, name)
        require(all(sum(p[k] for p in phases.values()) == total[field] for k, field in (
            ('turns','turns'), ('fresh','input_fresh'), ('cache_read','cache_read'), ('cache_write','cache_write'))),
            'usage alignment')
        require(parts['history'] > 0 and parts['body'] > 0, 'no effective history')
        arms[name] = breakdown(parts, roles, phases)
    return arms


def breakdown(parts, roles, phases):
    require(parts['history'] + parts['minimum_bytes'] == parts['body']
            and parts['remaining'] + parts['minimum_bytes'] == parts['sent'], 'inconsistent byte budget')
    return dict(bytes=parts, sent_message_parts=roles, phases=phases,
                byte_ceiling_percent=round(100*parts['history']/parts['body'], 3),
                history_removed_percent=round(100*(1-parts['remaining']/parts['history']), 3),
                body_removed_percent=round(100*(1-parts['sent']/parts['body']), 3))


def pooled_layout(scenes):
    if not scenes or any(s['layout'] is None for s in scenes):
        return None
    result = {}
    for mode in ('normal', 'clean'):
        parts, roles, phases = Counter(), Counter(), {}
        for scene in scenes:
            data = scene['layout'][mode]
            parts.update(data['bytes'])
            roles.update(data['sent_message_parts'])
            for name, usage in data['phases'].items():
                phases.setdefault(name, Counter()).update(usage)
        result[mode] = breakdown(parts, roles, phases)
    return result


def baseline(tag, scene):
    return HISTORY / f'2026-12-16-dialog-{scene}-seq-{tag}.json'


def summary(root, tag, scenes, previous=None):
    require(tag > 37 and scenes and len(set(scenes)) == len(scenes)
            and all(s in SCENES for s in scenes), 'invalid series')
    require(previous is None or 37 < previous < tag, 'invalid predecessor')
    result = dict(series=list(scenes), baseline=33, current=tag, script=digest(__file__),
                  previous={}, hashes={}, agents={a: dict(scenes={}) for a in AGENTS})
    orders = {a: [Counter(), Counter()] for a in AGENTS}
    for scene in scenes:
        before = previous or (37 if scene == 'transfer' else 33)
        result['previous'][scene] = before
        files = [baseline(33,scene), baseline(before,scene) if before <= 37 else root / f'{scene}-measured{before}.json',
                 root / f'{scene}-measured{tag}.json']
        reports = [json.loads(p.read_bytes()) for p in files]
        result['hashes'][scene] = [digest(p) for p in files]
        for t, d in zip((33, before, tag), reports):
            require(d['synthetic'] and d['scene'] == scene and d['setup_excluded'] and set(d['agents']) == set(AGENTS)
                    and d['purposes'] == reports[0]['purposes'] and all(
                        digest(root / f'bin{t}' / f) == d['build'][k] for k, f in
                        [('cli','zam.exe'), ('server','zam-server.exe')]), 'unmatched build or scenario')
            require({k:v for k,v in d.items() if k.endswith('_sha256') and k != 'audit_sha256'} ==
                    {k:v for k,v in reports[0].items() if k.endswith('_sha256') and k != 'audit_sha256'},
                    'scenario or workflow changed')
            require(d['build']['driver'] == reports[0]['build']['driver'], 'client driver changed')
            if t == tag:
                require(result.setdefault('build', d['build']) == d['build'], 'different current builds')
        for a in AGENTS:
            cases = [d['agents'][a] for d in reports]
            data = result['agents'][a]
            require(all(c['client'] == data.setdefault('client', cases[0]['client']) for c in cases),
                    'client version or model changed')
            path = root / f'{a}-{scene}-{tag}.json'
            require(digest(path) == cases[-1]['source_sha256'], 'mismatched raw usage')
            raw = json.loads(path.read_bytes())
            sets = {}
            for key, c in zip(('baseline','previous','current'), cases):
                for p in c['pairs']:
                    for mode in ('normal','clean'):
                        validate(p[mode], scene)
                clean = totals(c, 'clean')
                norm = totals(c, 'normal')
                require(clean['turns'] == norm['turns'] == 2*len(reports[0]['purposes'])
                        and clean['probes'] == norm['probes'], 'denominator mismatch')
                sets[key] = dict(normal=norm, clean=clean, vs_normal_percent=change(norm,clean))
            for order, pair in zip(orders[a], cases[-1]['pairs'], strict=True):
                order.update({k: pair['clean'][k] - pair['normal'][k] for k in ('input','input_fresh','solved')})
            checks = {k: sum(len(p['evidence'][k]) for p in cases[-1]['pairs'])
                      for k in ('unverified', 'missing', 'changed')}
            checks['neighbor_occurrences'] = sum(p['evidence']['neighbors'] for p in cases[-1]['pairs'])
            checks['skipped'] = sum(len(p['clean']['skipped']) for p in cases[-1]['pairs'])
            checks['normal_policy_mismatch'] = [
                [i for i,(l,r) in enumerate(zip(p['normal']['composition']['sizes'],p['clean']['composition']['sizes'],
                                                strict=True),1) if l['raw']['policy'] != r['raw']['policy']]
                if all(p[m]['composition']['complete'] for m in ['normal','clean']) else None
                for p in cases[-1]['pairs']]
            data['scenes'][scene] = dict(sets=sets, checks=checks, layout=distribution(cases[-1], raw, a),
                                         gain_vs_baseline_pp=paired_growth(sets['baseline'], sets['current']),
                                         gain_vs_previous_pp=paired_growth(sets['previous'], sets['current']),
                                         vs_baseline_percent=change(sets['baseline']['clean'], sets['current']['clean']),
                                         vs_previous_percent=change(sets['previous']['clean'], sets['current']['clean']))
            if scene == 'detour4':
                controls = []
                for j, pair in enumerate(cases[-1]['pairs'], 1):
                    for row, t in zip(pair['evidence']['rows'], raw['runs'][f'{a}-memory-{j}']['turns'][1:], strict=True):
                        if t['independent'] and row.get('unchanged') and not row['sources']:
                            controls.append(sum(t['usage'][k] for k in ('input_fresh','cache_read','cache_write')))
                if len(controls) == 8:
                    data['empty_control_tokens'] = [min(controls), max(controls)]
    for a,data in result['agents'].items():
        pooled = {}
        for k in ('baseline', 'previous', 'current'):
            stages = [s['sets'][k] for s in data['scenes'].values()]
            n, c = (dict(sum((Counter(s[m]) for s in stages), Counter())) for m in ('normal', 'clean'))
            pooled[k] = dict(normal={x:n.get(x,0) for x in KEYS}, clean={x:c.get(x,0) for x in KEYS},
                             vs_normal_percent=change(n,c))
        if 'empty_control_tokens' in data:
            normal = pooled['current']['normal']
            data['empty_control_sensitivity_percent'] = [
                round(100*(1-t*normal['turns']/normal['input']), 3) for t in reversed(data['empty_control_tokens'])]
        data['pooled'] = pooled
        data['layout'] = pooled_layout(data['scenes'].values())
        data['gain_vs_baseline_pp'] = paired_growth(pooled['baseline'], pooled['current'])
        data['gain_vs_previous_pp'] = paired_growth(pooled['previous'], pooled['current'])
        data['target_checks'] = paired_checks(pooled['current']['normal'], pooled['current']['clean'])
        data['order_delta'] = orders[a]
        data['vs_baseline_percent'] = change(pooled['baseline']['clean'], pooled['current']['clean'])
        data['vs_previous_percent'] = change(pooled['previous']['clean'], pooled['current']['clean'])
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('root', type=Path)
    parser.add_argument('--tag', type=int, required=True)
    parser.add_argument('--previous', type=int)
    parser.add_argument('--scenes', choices=SCENES, nargs='+', default=SCENES)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    data = summary(args.root, args.tag, args.scenes, args.previous)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(data, f, indent=2)
        f.write('\n')
    for key, result in data['agents'].items():
        print(key, result['pooled']['current'], result['vs_baseline_percent'])
