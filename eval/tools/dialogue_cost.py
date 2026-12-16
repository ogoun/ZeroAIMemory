"""Reconcile numeric proxy measurements with provider usage. Never emit log text."""
import argparse
import json
from pathlib import Path
import re

import dialogue_clients as clients
import dialogue_dispatch as scenario
import dialogue_workflow as workflow
from dialogue_clean_report import FIELDS, compare, require
from dialogue_paired import aggregate, delivery, read_case

HANDOVER = ('write', 'write', 'write', 'continuation', 'correction', 'correction',
            'independent', 'return', 'history', 'unknown')
PARTS = ('policy', 'notice', 'user', 'answer', 'auxiliary', 'tools')
PART_PATTERN = r'(\d+(?:,\d+){5})'
DIAGNOSTIC = re.compile(r'context prefix [^\r\n]*? raw_parts=' + PART_PATTERN +
                        r' sent_parts=' + PART_PATTERN + r'(?=\s|$)')


def parts(encoded, size):
    values = list(map(int, encoded.split(',')))
    require(len(values) == len(PARTS) and min(values) >= 0 and sum(values) <= size, 'invalid byte partition')
    return dict(zip(PARTS, values), other=size - sum(values))


def composition(lines, arm):
    # A missing row is not guaranteed to be the last one. Exclude the
    # whole arm from per-turn sizes, keeping all verified token usage.
    prefix = clients.prefix_trace(lines)
    service = clients.service_trace(lines)
    pairs = DIAGNOSTIC.findall(lines)
    require(prefix == arm['message_prefix'] and service == arm['service'] and
            len(pairs) == len(prefix) == len(service), 'mismatched or old proxy log')
    require(0 < len(pairs) < len(arm['turns']), 'unexpected diagnostics count')
    result = dict(recorded=len(pairs), complete=len(pairs) == len(arm['turns']) - 1)
    if not result['complete']:
        return result
    result['sizes'] = [dict(raw=parts(a, p['raw']), sent=parts(b, p['sent']),
                            shared=p['sent_common'], **s)
                       for (a, b), p, s in zip(pairs, prefix, service)]
    return result


def group(rows, labels):
    require(len(labels) == len(rows), 'wrong number of turns')
    result = {}
    for row, name in zip(rows, labels):
        group = result.setdefault(name, dict(turns=0, exact=0, input=0, fresh=0, output=0))
        group['turns'] += 1
        group['exact'] += int(row['exact'])
        usage = row['usage']
        group['input'] += sum(usage[k] for k in FIELDS if k != 'output')
        group['fresh'] += usage['input_fresh']
        group['output'] += usage['output']
    return result


def policy_audit(case):
    """Keep both orders. Equal byte counts do not prove equal instructions."""
    result = []
    for pair in case['pairs']:
        normal, clean = pair['normal'], pair['clean']
        n = normal['turns']
        require(n == clean['turns'] and n > 0, 'unpaired turns')
        arms = (normal, clean)
        for arm in arms:
            require(len(arm['fresh_by_turn']) == n and sum(arm['fresh_by_turn']) == arm['input_fresh'],
                    'fresh counts do not reconcile')
        delta = [b - a for a, b in zip(*(arm['fresh_by_turn'] for arm in arms))]
        item = dict(delta=sum(delta), complete=all(a['composition']['complete'] for a in arms))
        if item['complete']:
            sizes = [a['composition']['sizes'] for a in arms]
            require(all(len(s) == n for s in sizes), 'incomplete sizes')
            different = []
            changed = []
            for i, (a, b) in enumerate(zip(*sizes)):
                if a['raw']['policy'] != b['raw']['policy']:
                    different.append(i + 1)
                if any(s['raw']['policy'] != s['sent']['policy'] for s in (a, b)):
                    changed.append(i + 1)
            item.update(different_raw=different, changed_by_proxy=changed,
                        delta_on_different=sum(delta[i-1] for i in different))
        result.append(item)
    return result


def report(samples, scene):
    labels = HANDOVER if scene == 'handover' else scenario.PURPOSES
    if scene == 'migration':
        import dialogue_migration
        import dialogue_trial
        labels = dialogue_migration.PURPOSES
    elif scene == 'transfer':
        import dialogue_guard
        import dialogue_transfer
        labels = ('write', 'write', 'independent', 'write', 'numbers', 'choice', 'correction',
                  'after_correction', 'unknown', 'owner', 'grant', 'permission', 'revoke',
                  'changed_owner', 'restriction', 'reverse_numbers')
    elif scene in ('festival', 'detour4'):
        import dialogue_festival
        import dialogue_followup
        labels = (dialogue_festival.PURPOSES if scene == 'festival' else
                  ('write', 'independent', 'independent', 'independent', 'independent', 'return'))
    result = dict(synthetic=True, setup_excluded=True, scene=scene, purposes=labels, agents={})
    for agent, filename, work_id in samples:
        require(agent in ('codex', 'kimi-code') and agent not in result['agents'], 'invalid client')
        path = Path(filename)
        raw = json.loads(path.read_bytes())
        case, build, version = read_case(path, agent, scene)
        require(build['driver'] == workflow.digest(clients.__file__) and
                result.setdefault('build', build) == build, 'different builds')
        if scene == 'migration':
            require(raw['migration_sha256'] == workflow.digest(dialogue_migration.__file__) and
                    raw['workflow_sha256'] == workflow.digest(dialogue_trial.__file__), 'different migration')
            work_id = raw['work_id']
            result.update(migration_sha256=raw['migration_sha256'], workflow_sha256=raw['workflow_sha256'])
        elif scene == 'transfer':
            require(raw['transfer_sha256'] == workflow.digest(dialogue_transfer.__file__) and
                    raw['workflow_sha256'] == workflow.digest(dialogue_guard.__file__), 'different transfer')
            work_id = raw['work_id']
            result.update(transfer_sha256=raw['transfer_sha256'], workflow_sha256=raw['workflow_sha256'])
        elif scene in ('festival', 'detour4'):
            require(raw['festival_sha256'] == workflow.digest(dialogue_festival.__file__) and
                    raw['workflow_sha256'] == workflow.digest(dialogue_followup.__file__), 'different trial')
            work_id = raw['work_id']
            result.update(festival_sha256=raw['festival_sha256'], workflow_sha256=raw['workflow_sha256'])
        elif scene == 'dispatch':
            require(raw['dispatch_sha256'] == workflow.digest(scenario.__file__) and
                    raw['workflow_sha256'] == workflow.digest(workflow.__file__), 'different dispatch')
            work_id = raw['work_id']
            result.update(dispatch_sha256=raw['dispatch_sha256'], workflow_sha256=raw['workflow_sha256'])
        else:
            require(raw['provenance_sha256'] == workflow.digest(Path(__file__).with_name('dialogue_provenance.py')),
                    'different handover')
            result['provenance_sha256'] = raw['provenance_sha256']
        require(re.fullmatch(r'[0-9a-f]{12}', work_id), 'invalid work id')
        require(set(version) == {'version', 'model'} and all(
            re.fullmatch(r'[\w. -]{1,60}', s) for s in version.values()), 'invalid version')
        root = clients.ROOT / 'target' / 'client-acceptance' / work_id
        case['client'] = version
        case['total'] = compare(*(aggregate([pair[k] for pair in case['pairs']]) for k in ('normal', 'clean')))
        case['delivery'] = delivery([pair['clean'] for pair in case['pairs']])
        for k in ('normal', 'clean'):
            pooled = []
            for index, pair in enumerate(case['pairs'], 1):
                key = f'{agent}-{"normal" if k == "normal" else "memory"}-{index}'
                arm = raw['runs'][key]
                lines = (root / key / 'home/.zeroaimemory/logs/proxy.log').read_text('utf8', errors='replace')
                pair[k]['composition'] = composition(lines, arm)
                pooled.extend(arm['turns'][1:])
            case['total'][k]['by_purpose'] = group(pooled, labels * 2)
        result['agents'][agent] = case
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--scene', choices=['handover', 'dispatch', 'migration', 'transfer',
                                           'festival', 'detour4'], required=True)
    parser.add_argument('--sample', nargs=3, action='append', required=True, metavar=('AGENT', 'RAW', 'WORK_ID'))
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--audit-policy', action='store_true',
                        help='show paired fresh deltas when system/developer byte counts differ')
    args = parser.parse_args()
    summary = report(args.sample, args.scene)
    with args.output.open('x', encoding='utf8', newline='\n') as f:
        json.dump(summary, f, ensure_ascii=False, indent=2)
        f.write('\n')
    for agent, case in summary['agents'].items():
        print(agent, case['total']['change_percent'], case['delivery'])
        if args.audit_policy:
            print(agent, policy_audit(case))
